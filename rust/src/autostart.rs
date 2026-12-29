use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
use winreg::RegKey;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Reminder";

pub fn has_arg(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    std::env::args().any(|a| a.to_ascii_lowercase() == lower)
}

pub fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn build_command(start_minimized: bool) -> String {
    let exe = exe_path();
    if start_minimized {
        format!("\"{exe}\" --autostart --minimized")
    } else {
        format!("\"{exe}\" --autostart")
    }
}

pub fn set_autostart_enabled(enabled: bool, start_minimized: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
        .map_err(|e| format!("open Run key: {e}"))?;
    if enabled {
        key.set_value(VALUE_NAME, &build_command(start_minimized))
            .map_err(|e| format!("set Run value: {e}"))
    } else {
        match key.delete_value(VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("delete Run value: {e}")),
        }
    }
}

/// Windows uptime in seconds (used to detect login launches without preserved args).
pub fn os_uptime_secs() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}
