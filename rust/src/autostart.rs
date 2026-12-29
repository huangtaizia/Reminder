pub fn has_arg(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    std::env::args().any(|a| a.to_ascii_lowercase() == lower)
}

#[cfg(any(windows, target_os = "linux"))]
pub fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

#[cfg(windows)]
fn build_command(start_minimized: bool) -> String {
    let exe = exe_path();
    if start_minimized {
        format!("\"{exe}\" --autostart --minimized")
    } else {
        format!("\"{exe}\" --autostart")
    }
}

#[cfg(windows)]
mod platform {
    use super::build_command;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    use winreg::RegKey;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "Reminder";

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
}

#[cfg(target_os = "linux")]
mod platform {
    use super::exe_path;
    use std::fs;
    use std::path::PathBuf;

    const DESKTOP_FILE: &str = "com.hhv.reminder.desktop";

    fn config_home() -> Result<PathBuf, String> {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            let p = PathBuf::from(xdg);
            if p.is_absolute() {
                return Ok(p);
            }
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set".to_string())?;
        Ok(home.join(".config"))
    }

    /// Quote one argument according to the Desktop Entry `Exec` rules.
    fn quote_exec_arg(arg: &str) -> String {
        let mut out = String::from("\"");
        for c in arg.chars() {
            match c {
                '"' | '\\' | '`' | '$' => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        out.push('"');
        out
    }

    pub fn set_autostart_enabled(enabled: bool, start_minimized: bool) -> Result<(), String> {
        let dir = config_home()?.join("autostart");
        fs::create_dir_all(&dir).map_err(|e| format!("create autostart dir: {e}"))?;
        let path = dir.join(DESKTOP_FILE);

        if !enabled {
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("delete autostart entry: {e}")),
            };
        }

        let mut exec = quote_exec_arg(&exe_path());
        exec.push_str(" --autostart");
        if start_minimized {
            exec.push_str(" --minimized");
        }
        let content = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Reminder\n\
             Comment=Reminder scheduler\n\
             Icon=com.hhv.reminder\n\
             Exec={exec}\n\
             StartupNotify=false\n\
             X-GNOME-Autostart-enabled=true\n"
        );
        let tmp = path.with_extension("desktop.tmp");
        fs::write(&tmp, content).map_err(|e| format!("write autostart entry: {e}"))?;
        fs::rename(&tmp, &path).map_err(|e| format!("replace autostart entry: {e}"))?;
        Ok(())
    }

    /// Linux uptime in seconds, used to detect login launches without args.
    pub fn os_uptime_secs() -> u64 {
        fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| {
                s.split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
            })
            .map(|secs| secs as u64)
            .unwrap_or(0)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub fn set_autostart_enabled(_enabled: bool, _start_minimized: bool) -> Result<(), String> {
        Err("autostart is not supported on this platform".to_string())
    }

    pub fn os_uptime_secs() -> u64 {
        0
    }
}

pub use platform::{os_uptime_secs, set_autostart_enabled};
