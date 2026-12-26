//! Panic logging and per-document unwind isolation helpers.

use std::any::Any;
use std::cell::Cell;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock};
use std::thread::{self, ThreadId};

use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

const MAX_CRASH_LOG_BYTES: usize = 200 * 1024;

static HOOK_ONCE: Once = Once::new();
static UI_THREAD_ID: OnceLock<ThreadId> = OnceLock::new();
static SUPPRESS_CRASH_DIALOG: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ISOLATED_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct IsolatedGuard;

impl Drop for IsolatedGuard {
    fn drop(&mut self) {
        ISOLATED_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Record the current thread as the UI thread so uncaught UI panics show a dialog.
pub fn register_ui_thread() {
    let _ = UI_THREAD_ID.set(thread::current().id());
}

/// Suppress UI crash MessageBoxW popups (used in headless/shot runs or tests).
#[allow(dead_code)]
pub fn set_suppress_dialog(suppress: bool) {
    SUPPRESS_CRASH_DIALOG.store(suppress, Ordering::Release);
}

/// Install the global panic hook writing `%APPDATA%\pdf_spike\crash.log` (capped under 200 KB).
pub fn install_panic_hook() {
    let _ = UI_THREAD_ID.set(thread::current().id());
    HOOK_ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let msg = payload_to_string(info.payload());
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".to_string());
            let tname = thread::current().name().unwrap_or("unnamed").to_string();
            let entry = format!(
                "[{}] v{} thread={} {} at {}\r\n",
                local_timestamp(),
                env!("CARGO_PKG_VERSION"),
                tname,
                msg.replace(['\r', '\n'], " "),
                loc,
            );
            let isolated = ISOLATED_DEPTH.with(|c| c.get() > 0);
            if !isolated || !cfg!(test) {
                let _ = append_crash_log(&entry);
            }
            let is_ui = UI_THREAD_ID.get().is_some_and(|&id| id == thread::current().id());
            if is_ui && !isolated && !SUPPRESS_CRASH_DIALOG.load(Ordering::Acquire) {
                show_crash_box();
            }
        }));
    });
}

/// Execute `f` inside `catch_unwind`, isolating any panic to the caller instead of crashing the app.
pub fn guard_call<T, F: FnOnce() -> T>(f: F) -> Result<T, String> {
    ISOLATED_DEPTH.with(|c| c.set(c.get().saturating_add(1)));
    let _guard = IsolatedGuard;
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(val) => Ok(val),
        Err(payload) => Err(box_payload_to_string(payload)),
    }
}

pub fn payload_to_string(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "Unknown panic payload".to_string()
    }
}

pub fn box_payload_to_string(payload: Box<dyn Any + Send>) -> String {
    payload_to_string(&*payload)
}

fn crash_log_path() -> Option<PathBuf> {
    let base = env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("OharaPDF").join("crash.log"))
}

fn append_crash_log(entry: &str) -> Result<(), String> {
    let Some(path) = crash_log_path() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let existing = fs::read(&path).unwrap_or_default();
    let new_bytes = entry.as_bytes();
    if existing.len().saturating_add(new_bytes.len()) <= MAX_CRASH_LOG_BYTES {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| e.to_string())?;
        f.write_all(new_bytes).map_err(|e| e.to_string())?;
        return Ok(());
    }
    // Keep the newest tail within MAX_CRASH_LOG_BYTES, aligned to a line boundary when possible.
    let keep = MAX_CRASH_LOG_BYTES.saturating_sub(new_bytes.len());
    let mut trimmed = if keep > 0 && existing.len() > keep {
        let start = existing.len() - keep;
        let slice = &existing[start..];
        let nl = slice.iter().position(|&b| b == b'\n').map_or(0, |p| p + 1);
        slice[nl..].to_vec()
    } else {
        Vec::new()
    };
    trimmed.extend_from_slice(new_bytes);
    fs::write(&path, &trimmed).map_err(|e| e.to_string())
}

fn show_crash_box() {
    let text: Vec<u16> = "Something went wrong. Details were saved in crash.log.\0"
        .encode_utf16()
        .collect();
    let cap: Vec<u16> = "OharaPDF\0".encode_utf16().collect();
    // SAFETY: Null-terminated UTF-16 literals passed on fatal panic path.
    unsafe {
        let _ = MessageBoxW(null_mut(), text.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

#[repr(C)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

unsafe extern "system" {
    fn GetLocalTime(st: *mut SystemTime);
}

fn local_timestamp() -> String {
    let mut st = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        ms: 0,
    };
    // SAFETY: `st` is valid stack storage populated by Win32 GetLocalTime.
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.year, st.month, st.day, st.hour, st.minute, st.second
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_call_isolates_panic_without_crashing() {
        let err = guard_call(|| -> i32 { panic!("simulated tab bug") }).unwrap_err();
        assert!(err.contains("simulated tab bug"));
        assert_eq!(guard_call(|| 42).unwrap(), 42);
    }
}
