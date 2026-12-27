use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(out) = Command::new("rc.exe").arg("/?").output() {
        if out.status.success() || !out.stdout.is_empty() || !out.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<PathBuf> = None;
    for entry in fs::read_dir(kits).ok()?.flatten() {
        let cand = entry.path().join("x64").join("rc.exe");
        if cand.is_file() {
            best = Some(cand);
        }
    }
    best
}

fn main() {
    println!("cargo:rerun-if-changed=oharapdf.rc");
    println!("cargo:rerun-if-changed=oharapdf_icon.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping executable icon resource");
        return;
    };
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("oharapdf.res");
    let status = Command::new(rc)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg("oharapdf.rc")
        .status()
        .expect("run rc.exe");
    assert!(status.success(), "rc.exe failed to compile oharapdf.rc");
    println!("cargo:rustc-link-arg-bins={}", res_path.display());

    // Link libheif from vcpkg if installed (VCPKG_ROOT, sibling ..\vcpkg, or D:\Experiments\vcpkg).
    let vcpkg_root = env::var_os("VCPKG_ROOT")
        .map(PathBuf::from)
        .filter(|p| p.join(r"installed\x64-windows\lib\heif.lib").is_file())
        .or_else(|| {
            let sibling = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR")?)
                .join("..")
                .join("vcpkg");
            sibling
                .join(r"installed\x64-windows\lib\heif.lib")
                .is_file()
                .then_some(sibling)
        })
        .unwrap_or_else(|| PathBuf::from(r"D:\Experiments\vcpkg"));
    let vcpkg_lib = vcpkg_root.join(r"installed\x64-windows\lib");
    let vcpkg_bin = vcpkg_root.join(r"installed\x64-windows\bin");
    if vcpkg_lib.join("heif.lib").is_file() {
        println!("cargo:rustc-link-search=native={}", vcpkg_lib.display());
        println!("cargo:rustc-link-lib=heif");
        if let Some(target_dir) = out_dir.ancestors().nth(3) {
            for dll in ["heif.dll", "libde265.dll", "libx265.dll"] {
                let src = vcpkg_bin.join(dll);
                let dst = target_dir.join(dll);
                if src.is_file() && !dst.is_file() {
                    let _ = fs::copy(&src, &dst);
                }
            }
        }
    }
}
