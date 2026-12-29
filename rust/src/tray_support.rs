//! Runtime detection of a system tray host.
//!
//! Windows always has the notification area. On Linux the tray uses the
//! StatusNotifierItem (SNI) protocol, which needs a host registered on the
//! D-Bus session bus (`org.kde.StatusNotifierWatcher`); plain GNOME, for
//! example, does not ship one. Hiding the main window in a tray that nobody
//! can click would make the app unreachable, so callers use this probe to
//! decide whether "close to tray" and a minimized start are allowed.

/// Whether a tray icon can be shown and clicked on this session.
#[cfg(windows)]
pub fn host_available() -> bool {
    true
}

#[cfg(target_os = "linux")]
pub fn host_available() -> bool {
    use std::sync::mpsc;
    use std::time::Duration;

    // Run the D-Bus round-trips off the main thread and bound the wait so a
    // wedged session bus can not delay startup.
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("tray-host-probe".into())
        .spawn(move || {
            let _ = tx.send(status_notifier_host_registered());
        });
    if spawned.is_err() {
        return false;
    }
    matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(true))
}

#[cfg(target_os = "linux")]
fn status_notifier_host_registered() -> bool {
    use zbus::blocking::Connection;

    let Ok(conn) = Connection::session() else {
        return false;
    };
    let Ok(reply) = conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &"org.kde.StatusNotifierWatcher",
    ) else {
        return false;
    };
    let Ok(owned) = reply.body().deserialize::<bool>() else {
        return false;
    };
    if !owned {
        return false;
    }
    // The watcher only exists for hosts; `IsStatusNotifierHostRegistered`
    // tells whether one is already registered. Older watchers without the
    // property are treated as available.
    let Ok(watcher) = zbus::blocking::Proxy::new(
        &conn,
        "org.kde.StatusNotifierWatcher",
        "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher",
    ) else {
        return true;
    };
    match watcher.get_property::<bool>("IsStatusNotifierHostRegistered") {
        Ok(registered) => registered,
        Err(_) => true,
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn host_available() -> bool {
    false
}
