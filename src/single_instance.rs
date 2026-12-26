//! Single-instance guard (named mutex) + checked UTF-16 WM_COPYDATA forwarding.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, FLASHW_TIMERNOFG, FLASHW_TRAY,
    FLASHWINFO, FindWindowW, FlashWindowEx, GWLP_USERDATA, GetWindowLongPtrW, GetWindowThreadProcessId,
    IsIconic, RegisterClassExW, SMTO_ABORTIFHUNG, SMTO_NORMAL, SW_RESTORE, SendMessageTimeoutW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, WM_COPYDATA, WM_NCDESTROY, WNDCLASSEXW, WS_POPUP,
};
use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::{image_doc, markdown, text_file, zip_read};

const MUTEX_NAME: &str = "Local\\OharaPDF_single_instance_v1";
const IPC_CLASS_NAME: &str = "PdfSpikeSingleInstanceWin_v1";
pub const COPYDATA_MAGIC: usize = 0x5053_4931; // "PSI1"
const COPYDATA_ACK: usize = 1;
pub const MAX_COPYDATA_BYTES: usize = 128 * 1024;
pub const MAX_COPYDATA_PATHS: usize = 256;
pub const MAX_PATH_U16: usize = 4096;
const FORWARD_TIMEOUT_MS: u64 = 3000;

unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut core::ffi::c_void;
    fn CreateMutexW(lp_mutex_attributes: *const core::ffi::c_void, b_initial_owner: i32, lp_name: *const u16) -> HANDLE;
}

pub struct MutexGuard(HANDLE);

impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // Release our named single-instance mutex handle cleanly on exit.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub enum InstanceRole {
    Primary(Option<MutexGuard>),
    ForwardedAndExit,
}

/// Hidden top-level Win32 message window created on the UI thread to receive `WM_COPYDATA`.
pub struct IpcWindow {
    hwnd: HWND,
}

impl Drop for IpcWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            // Destroy our hidden IPC window on clean UI shutdown.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

struct IpcState {
    on_paths: Box<dyn Fn(Vec<PathBuf>)>,
}

/// Acquire single-instance ownership or forward CLI paths to an already-running instance within 3s.
pub fn try_acquire_or_forward(args: &[String]) -> InstanceRole {
    let mutex_z = wide_z(MUTEX_NAME);
    // Create or open the named per-session single-instance mutex.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_z.as_ptr()) };
    if handle.is_null() {
        return InstanceRole::Primary(None);
    }
    // Check whether another instance already created the mutex before us.
    let already_exists = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
    if !already_exists {
        return InstanceRole::Primary(Some(MutexGuard(handle)));
    }
    // Drop secondary handle before forwarding so it cannot linger as the owner.
    unsafe {
        let _ = CloseHandle(handle);
    }

    let abs_paths: Vec<PathBuf> = args.iter().map(|s| absolutize_path(Path::new(s))).collect();
    if forward_to_running_instance(&abs_paths) {
        InstanceRole::ForwardedAndExit
    } else {
        InstanceRole::Primary(None)
    }
}

fn absolutize_path(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| p.to_path_buf(), |cwd| cwd.join(p))
    }
}

fn forward_to_running_instance(paths: &[PathBuf]) -> bool {
    let Ok(payload) = encode_copydata_paths(paths) else {
        return false;
    };
    let class_z = wide_z(IPC_CLASS_NAME);
    let start = Instant::now();
    let deadline = Duration::from_millis(FORWARD_TIMEOUT_MS);

    while start.elapsed() < deadline {
        // Look up the primary instance's hidden top-level IPC window by its unique class name.
        let hwnd = unsafe { FindWindowW(class_z.as_ptr(), std::ptr::null()) };
        if !hwnd.is_null() {
            return send_copydata_timeout(hwnd, &payload, deadline.saturating_sub(start.elapsed()));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn send_copydata_timeout(hwnd: HWND, payload: &[u8], remaining: Duration) -> bool {
    let ms = (remaining.as_millis() as u32).clamp(1, FORWARD_TIMEOUT_MS as u32);
    let mut pid: u32 = 0;
    // Allow the running instance to take foreground focus on our behalf.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_MAGIC,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut core::ffi::c_void,
    };
    let mut result: usize = 0;
    // Deliver path payload synchronously with a bounded timeout so hung instances don't block startup.
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            0,
            &cds as *const COPYDATASTRUCT as LPARAM,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            ms,
            &mut result,
        )
    };
    ok != 0 && result == COPYDATA_ACK
}

/// Create the hidden top-level IPC window on the active UI thread (`winit` pumps its messages).
pub fn create_ipc_window<E: 'static>(
    proxy: EventLoopProxy<E>,
    build_event: fn(Vec<PathBuf>) -> E,
) -> Option<IpcWindow> {
    let class_z = wide_z(IPC_CLASS_NAME);
    // Fetch current EXE instance handle for class registration.
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(ipc_wnd_proc),
        hInstance: hinst,
        lpszClassName: class_z.as_ptr(),
        ..unsafe { std::mem::zeroed() }
    };
    // Register class (ignoring ERROR_CLASS_ALREADY_EXISTS if another attempt registered it).
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
    let state = Box::new(IpcState {
        on_paths: Box::new(move |paths| {
            let _ = proxy.send_event(build_event(paths));
        }),
    });
    let state_ptr = Box::into_raw(state);
    // Hidden top-level window (without WS_VISIBLE) so FindWindowW locates it cleanly.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_z.as_ptr(),
            class_z.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        // Reclaim leaked state box when CreateWindowExW fails.
        unsafe {
            drop(Box::from_raw(state_ptr));
        }
        return None;
    }
    // Attach boxed callback state cleanly onto GWLP_USERDATA.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }
    Some(IpcWindow { hwnd })
}

unsafe extern "system" fn ipc_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let res = std::panic::catch_unwind(|| match msg {
        WM_COPYDATA => handle_wm_copydata(hwnd, lparam),
        WM_NCDESTROY => {
            // Free attached IpcState box exactly once during window destruction.
            let ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut IpcState;
            if !ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(ptr));
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    });
    res.unwrap_or(0)
}

fn handle_wm_copydata(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    if lparam == 0 {
        return 0;
    }
    // Read caller-provided COPYDATASTRUCT for WM_COPYDATA synchronously on the message thread.
    let cds = unsafe { &*(lparam as *const COPYDATASTRUCT) };
    let len = cds.cbData as usize;
    if len == 0 || len > MAX_COPYDATA_BYTES || cds.lpData.is_null() {
        return 0;
    }
    // View the Win32-marshaled WM_COPYDATA byte buffer without allocation before decoding.
    let slice = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, len) };
    let Ok(paths) = decode_copydata_paths(cds.dwData, slice) else {
        return 0;
    };
    // Retrieve attached IpcState to dispatch decoded paths onto the UI event loop.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const IpcState;
    if !ptr.is_null() {
        unsafe {
            ((*ptr).on_paths)(paths);
        }
    }
    COPYDATA_ACK as LRESULT
}

/// Encode UTF-16LE paths (`magic + count + (len_u16 + utf16_units)...`) with strict bounds.
pub fn encode_copydata_paths(paths: &[PathBuf]) -> Result<Vec<u8>, String> {
    if paths.len() > MAX_COPYDATA_PATHS {
        return Err(format!("Too many paths ({}) to forward.", paths.len()));
    }
    let mut total_bytes = 8usize;
    let mut encoded: Vec<Vec<u16>> = Vec::with_capacity(paths.len());
    for p in paths {
        let units: Vec<u16> = p.as_os_str().encode_wide().collect();
        if units.is_empty() || units.len() > MAX_PATH_U16 || units.contains(&0) {
            return Err("Invalid or oversized path for single-instance forwarding.".to_string());
        }
        let item_bytes = 4usize.checked_add(units.len() * 2).ok_or_else(|| "Size overflow".to_string())?;
        total_bytes = total_bytes.checked_add(item_bytes).ok_or_else(|| "Size overflow".to_string())?;
        if total_bytes > MAX_COPYDATA_BYTES {
            return Err("Path payload exceeds WM_COPYDATA limit.".to_string());
        }
        encoded.push(units);
    }

    let mut out = Vec::with_capacity(total_bytes);
    out.extend_from_slice(&(COPYDATA_MAGIC as u32).to_le_bytes());
    out.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
    for units in encoded {
        out.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }
    Ok(out)
}

/// Validate and decode UTF-16LE path payload received via `WM_COPYDATA`.
pub fn decode_copydata_paths(dw_data: usize, bytes: &[u8]) -> Result<Vec<PathBuf>, String> {
    if dw_data != COPYDATA_MAGIC || bytes.len() < 8 || bytes.len() > MAX_COPYDATA_BYTES {
        return Err("Invalid WM_COPYDATA header.".to_string());
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if magic != COPYDATA_MAGIC {
        return Err("WM_COPYDATA magic mismatch.".to_string());
    }
    let count = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if count > MAX_COPYDATA_PATHS {
        return Err("Too many forwarded paths.".to_string());
    }

    let mut off = 8usize;
    let mut paths = Vec::with_capacity(count);
    for _ in 0..count {
        if off + 4 > bytes.len() {
            return Err("Truncated path length.".to_string());
        }
        let u16_len = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as usize;
        off += 4;
        if u16_len == 0 || u16_len > MAX_PATH_U16 {
            return Err("Invalid path UTF-16 length.".to_string());
        }
        let byte_len = u16_len * 2;
        if off.checked_add(byte_len).is_none_or(|end| end > bytes.len()) {
            return Err("Truncated UTF-16 path data.".to_string());
        }
        let mut units = Vec::with_capacity(u16_len);
        for chunk in bytes[off..off + byte_len].chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                return Err("Embedded NUL inside forwarded path.".to_string());
            }
            units.push(u);
        }
        off += byte_len;
        let os = OsString::from_wide(&units);
        if os.to_str().is_none() {
            return Err("Invalid UTF-16 surrogate in forwarded path.".to_string());
        }
        paths.push(PathBuf::from(os));
    }
    if off != bytes.len() {
        return Err("Trailing bytes in WM_COPYDATA payload.".to_string());
    }
    Ok(paths)
}

/// Accept only existing regular files matching a viewer-supported type (never executables/scripts).
pub fn is_supported_external_path(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "exe" | "dll" | "bat" | "cmd" | "ps1" | "vbs" | "js" | "lnk" | "com" | "scr" | "msi"
    ) {
        return false;
    }
    if matches!(
        ext.as_str(),
        "pdf" | "epub" | "mobi" | "prc" | "azw" | "cbz" | "xps" | "oxps" | "jxl" | "heic" | "heif"
    ) || markdown::is_markdown_path(path)
        || text_file::is_text_path(path)
        || image_doc::is_picture_path(path)
    {
        return true;
    }
    if let Ok((head, _)) = text_file::read_file_head(path) {
        return text_file::has_pdf_header(&head)
            || image_doc::detect_image_format(&head, None).is_some()
            || zip_read::is_epub_file(&head, path);
    }
    false
}

/// Restore minimized window and bring it to foreground; flash taskbar button if Windows blocks focus.
pub fn bring_window_to_front(window: &Window) {
    window.set_minimized(false);
    let Ok(raw) = window.window_handle() else { return };
    let RawWindowHandle::Win32(h) = raw.as_raw() else { return };
    let hwnd = h.hwnd.get() as HWND;
    // Restore iconic window, attempt foreground focus, or flash taskbar icon on focus denial.
    unsafe {
        if IsIconic(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd) == 0 {
            let info = FLASHWINFO {
                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                hwnd,
                dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                uCount: 4,
                dwTimeout: 0,
            };
            let _ = FlashWindowEx(&info);
        }
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_utf16_paths_and_rejects_bad_payloads() {
        let input = vec![
            PathBuf::from(r"C:\Docs\Main Final Report.pdf"),
            PathBuf::from(r"D:\पुस्तक\દસ્તાવેજ.epub"),
        ];
        let payload = encode_copydata_paths(&input).unwrap();
        let decoded = decode_copydata_paths(COPYDATA_MAGIC, &payload).unwrap();
        assert_eq!(decoded, input);

        // Empty list is valid (brings existing instance to front cleanly).
        let empty = encode_copydata_paths(&[]).unwrap();
        assert!(decode_copydata_paths(COPYDATA_MAGIC, &empty).unwrap().is_empty());

        // Reject wrong dwData, truncated data, unpaired UTF-16 surrogate, and embedded NUL.
        assert!(decode_copydata_paths(0x1234, &payload).is_err());
        assert!(decode_copydata_paths(COPYDATA_MAGIC, &payload[..payload.len() - 2]).is_err());

        let mut bad_surrogate = encode_copydata_paths(&[PathBuf::from("a")]).unwrap();
        let last = bad_surrogate.len() - 2;
        bad_surrogate[last..last + 2].copy_from_slice(&0xD800u16.to_le_bytes());
        assert!(decode_copydata_paths(COPYDATA_MAGIC, &bad_surrogate).is_err());

        let mut embedded_nul = encode_copydata_paths(&[PathBuf::from("ab")]).unwrap();
        let n = embedded_nul.len();
        embedded_nul[n - 2..n].copy_from_slice(&0u16.to_le_bytes());
        assert!(decode_copydata_paths(COPYDATA_MAGIC, &embedded_nul).is_err());
    }

    #[test]
    fn external_path_filter_blocks_executables_and_missing_files() {
        let dir = std::env::temp_dir().join(format!("pdf_spike_si_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exe = dir.join("evil.exe");
        let pdf = dir.join("ok.pdf");
        std::fs::write(&exe, b"MZ").unwrap();
        std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
        assert!(!is_supported_external_path(&exe));
        assert!(!is_supported_external_path(&dir.join("missing.pdf")));
        assert!(is_supported_external_path(&pdf));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
