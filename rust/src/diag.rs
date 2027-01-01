//! Diagnostics log. On Linux the tray service and the popup helpers are
//! started by other processes (the autostart entry, the tray service), so
//! their stderr usually goes nowhere. The few lines the app prints about
//! popups, monitors and the tray service are appended to
//! `<data dir>/diagnostic.log` as well, so a problem on a user's desktop can
//! be looked into from that file.

#[macro_export]
/// Like `eprintln!`, and on Linux also appends the line to the diagnostic
/// log (see `diag`).
macro_rules! dlog {
    ($($arg:tt)*) => {
        $crate::diag::write(&format!($($arg)*))
    };
}

/// Marks the build in the diagnostic log: the service and the popup helpers
/// are started by other processes, and a log has to show whether they run
/// the program that was last installed.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const BUILD: &str = "2027-01-02.6";

/// Prints `message` on stderr and appends it to the diagnostic log.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn write(message: &str) {
    eprintln!("{message}");
    #[cfg(all(target_os = "linux", not(test)))]
    append(message);
}

#[cfg(all(target_os = "linux", not(test)))]
mod file {
    use std::io::Write;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());

    /// Limit of the log: it is started again from the top when it is reached.
    const MAX_BYTES: u64 = 256 * 1024;

    pub fn append(message: &str) {
        let Ok(_guard) = LOCK.lock() else {
            return;
        };
        let mut path = crate::store::user_data_dir();
        path.push("diagnostic.log");
        if std::fs::metadata(&path)
            .map(|meta| meta.len() >= MAX_BYTES)
            .unwrap_or(false)
        {
            let _ = std::fs::write(&path, b"");
        }
        let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        else {
            return;
        };
        let _ = writeln!(
            file,
            "{} [pid {}] {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            std::process::id(),
            message
        );
    }
}

#[cfg(all(target_os = "linux", not(test)))]
use file::append;
