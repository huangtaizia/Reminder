use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    let roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];
    let mut candidates = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let rc = entry.path().join("x64").join("rc.exe");
            if rc.is_file() {
                candidates.push(rc);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        // The .ico resource only applies to Windows executables; Linux uses a
        // .desktop file and PNG icons instead (see PLAN_LINUX.md).
        return;
    }

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = manifest.join("assets").join("icon.ico");
    if !icon.is_file() {
        println!("cargo:warning=assets/icon.ico not found; executable icon was not embedded");
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found; executable icon was not embedded");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res = out_dir.join("reminder_icon.res");
    let rc_file = out_dir.join("reminder_icon.rc");
    let local_icon = out_dir.join("reminder_icon.ico");
    if fs::copy(&icon, &local_icon).is_err() {
        return;
    }
    // Resource id 1 is the default application icon that Explorer, the
    // taskbar and shortcuts pick up from the executable.
    if fs::write(&rc_file, "1 ICON \"reminder_icon.ico\"\n").is_err() {
        return;
    }
    match Command::new(&rc)
        .current_dir(&out_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&rc_file)
        .status()
    {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res.display());
        }
        Ok(status) => println!("cargo:warning=rc.exe failed with status {status}"),
        Err(err) => println!("cargo:warning=failed to run rc.exe: {err}"),
    }
}
