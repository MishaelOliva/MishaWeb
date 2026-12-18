//! Embeds ONLY the application ICON resource (`mishaweb-bunny-logo-v2.ico`).
//!
//! IMPORTANT: Do NOT embed a `MANIFEST` resource here! `gpui_platform 0.3.0`
//! already embeds a `PerMonitorV2` + `SegmentHeap` + `Common-Controls 6` manifest
//! via `gpui/windows-manifest`; adding a second manifest fails linking with `CVTRES CVT1100`.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon_path = manifest_dir
        .join("..")
        .join("..")
        .join("..")
        .join("shared")
        .join("assets")
        .join("mishaweb-bunny-logo-v2.ico");

    println!("cargo:rerun-if-changed={}", icon_path.display());

    if !icon_path.exists() {
        panic!("Brand icon not found at {}", icon_path.display());
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("misha-icon.rc");
    let res_path = out_dir.join("misha-icon.res");

    let escaped_icon = icon_path.to_string_lossy().replace('\\', "\\\\");
    let rc_source = format!("1 ICON \"{escaped_icon}\"\n");
    fs::write(&rc_path, rc_source).expect("failed to write misha-icon.rc");

    let rc_exe = find_rc_exe().expect("failed to locate rc.exe in PATH or Windows Kits SDK");
    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .unwrap_or_else(|err| panic!("failed to invoke {}: {err}", rc_exe.display()));

    if !status.success() {
        panic!("rc.exe failed with exit status {status}");
    }

    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let kits_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(&kits_bin) {
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}
