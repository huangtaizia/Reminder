//! Background tray service and window link (Wayland, Linux).
//!
//! A Wayland window cannot be hidden or withdrawn from the compositor: the
//! only way to take the app out of the dock/task switcher is to close its
//! window. On Wayland the app therefore runs as two processes:
//!
//! * a windowless *service* that owns the tray icon, the scheduler and the
//!   popup helpers, and survives while the window is closed;
//! * a *window* process with the eframe UI. "Keep running in the tray" closes
//!   its window (and ends that process); the service starts a new window
//!   process when the tray icon or "Open Reminder" asks for it.
//!
//! Both processes share the Electron-compatible state file through
//! `store.rs` (advisory lock, unique scratch files) and talk over a Unix
//! socket in `$XDG_RUNTIME_DIR` (or the temp directory). The socket name is
//! scoped to the profile's data directory, so two profiles (or test
//! sandboxes) can run side by side.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::autostart;
use crate::model::{PersistedState, ReminderConfig, SettingsPatch};
use crate::popup::{self, SharedPopup};
use crate::popup_host::PopupHost;
use crate::scheduler::{now_ms, Scheduler};
use crate::store;
use crate::tray_support;

/// Command-line flag that starts this executable as the background service.
pub const SERVICE_FLAG: &str = "--service";
/// Command-line flag that starts a window process for a running service.
pub const UI_FLAG: &str = "--ui";

/// Events of the window process that the service listens to.
#[derive(Clone, Copy, Debug)]
pub enum UiEvent {
    /// Show/focus the window (tray click, "Open Reminder", second launch).
    Show,
    /// The service changed the state (fired one-shot reminder): reload it.
    State,
    /// Quit the whole app (tray "Quit").
    Quit,
}

pub fn is_service_arg() -> bool {
    std::env::args().skip(1).any(|arg| arg == SERVICE_FLAG)
}

pub fn is_ui_arg() -> bool {
    std::env::args().skip(1).any(|arg| arg == UI_FLAG)
}

fn profile_hash() -> u64 {
    let path = store::user_data_dir();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn base_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(dir);
        if p.is_absolute() && p.is_dir() {
            return p;
        }
    }
    std::env::temp_dir()
}

fn socket_path() -> PathBuf {
    let path = base_dir().join(format!("reminder-{:016x}.sock", profile_hash()));
    if path.as_os_str().len() < 100 {
        return path;
    }
    std::env::temp_dir().join(format!("reminder-{:016x}.sock", profile_hash()))
}

fn lock_path() -> PathBuf {
    base_dir().join(format!("reminder-{:016x}.lock", profile_hash()))
}

struct ServiceLock {
    _file: File,
}

impl ServiceLock {
    fn acquire() -> Option<Self> {
        let path = lock_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .ok()?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            Some(Self { _file: file })
        } else {
            None
        }
    }
}

/// Path of this program, for starting its service, window and popup helper
/// processes.
///
/// A running process keeps its old program when the package is upgraded
/// (the file is replaced), and `/proc/self/exe` then names it with a
/// " (deleted)" suffix that no longer opens; the suffix is dropped, so the
/// new program at the same path is started.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn executable() -> Option<PathBuf> {
    strip_deleted(std::env::current_exe().ok()?)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn strip_deleted(path: PathBuf) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    const DELETED: &str = " (deleted)";
    if !name.ends_with(DELETED) {
        return Some(path);
    }
    Some(path.with_file_name(&name[..name.len() - DELETED.len()]))
}

/// Starts the background service if it is not running yet. Returns true when
/// a service answers on the socket.
pub fn ensure_running() -> bool {
    let sock = socket_path();
    if UnixStream::connect(&sock).is_ok() {
        return true;
    }
    let Some(exe) = executable() else {
        return false;
    };
    let spawned = Command::new(exe)
        .arg(SERVICE_FLAG)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn();
    if spawned.is_err() {
        return false;
    }
    for _ in 0..120 {
        if UnixStream::connect(&sock).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Registers a new window with the service. `Ok(Some(stream))` is the
/// connected socket, `Ok(None)` means another window is already open (the
/// service has asked it to show itself).
pub fn register_ui() -> io::Result<Option<UnixStream>> {
    let stream = UnixStream::connect(socket_path())?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut writer = stream.try_clone()?;
    writer.write_all(format!("UI {}\n", std::process::id()).as_bytes())?;
    writer.flush()?;
    let line = read_line_raw(&stream, 64)?;
    match line.as_deref().map(str::trim) {
        Some("ok") => {
            stream.set_read_timeout(None)?;
            Ok(Some(stream))
        }
        Some("busy") => Ok(None),
        _ => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "no answer from the Reminder service",
        )),
    }
}

/// Reads one newline-terminated line without buffering past the newline.
fn read_line_raw(mut stream: &UnixStream, max: usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while buf.len() < max {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
                }
                buf.push(byte[0]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut =>
            {
                return Ok(None)
            }
            Err(err) => return Err(err),
        }
    }
    if buf.is_empty() {
        Ok(None)
    } else {
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }
}

/// Socket of a window process: sends commands to the service and receives
/// show/quit requests from it.
pub struct LinkHandle {
    writer: UnixStream,
    rx: Receiver<UiEvent>,
}

impl LinkHandle {
    pub fn attach(stream: UnixStream, ctx: egui::Context) -> io::Result<Self> {
        let writer = stream.try_clone()?;
        let (tx, rx) = mpsc::channel::<UiEvent>();
        std::thread::Builder::new()
            .name("service-link".into())
            .spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let event = match line.trim() {
                                "SHOW" => UiEvent::Show,
                                "STATE" => UiEvent::State,
                                "QUIT" => UiEvent::Quit,
                                _ => continue,
                            };
                            if tx.send(event).is_err() {
                                break;
                            }
                            ctx.request_repaint_of(egui::ViewportId::ROOT);
                        }
                    }
                }
            })
            .ok();
        Ok(Self { writer, rx })
    }

    pub fn poll(&self) -> Option<UiEvent> {
        self.rx.try_recv().ok()
    }

    fn send_line(&self, line: &str) -> io::Result<()> {
        (&self.writer).write_all(line.as_bytes())?;
        (&self.writer).flush()
    }

    pub fn send_preview(&self, config: &ReminderConfig) -> io::Result<()> {
        let json = serde_json::to_string(config).map_err(io::Error::other)?;
        self.send_line(&format!("PREVIEW {json}\n"))
    }

    pub fn notify_state(&self) {
        let _ = self.send_line("STATE\n");
    }

    pub fn quit(&self) {
        let _ = self.send_line("QUIT\n");
    }
}

// ── Service process ────────────────────────────────────────────────────────

enum Event {
    Menu(MenuEvent),
    Icon(TrayIconEvent),
    Stream(UnixStream),
    UiLine(u64, String),
    UiClosed(u64),
}

struct UiConn {
    id: u64,
    writer: UnixStream,
}

struct TrayState {
    tray: Option<TrayIcon>,
}

struct Service {
    sock: PathBuf,
    _lock: ServiceLock,
    _tray: TrayState,
    tx: Sender<Event>,
    ui: Option<UiConn>,
    ui_child: Option<Child>,
    ui_starting: Option<Instant>,
    next_ui_id: u64,
    popup: SharedPopup,
    host: PopupHost,
    state: PersistedState,
    scheduler: Scheduler,
    stamp: Option<(u64, u64, u64)>,
    started: Instant,
    version_saved: bool,
    autostart_synced: bool,
    running: bool,
}

pub fn run_service() -> eframe::Result {
    let Some(lock) = ServiceLock::acquire() else {
        crate::dlog!("Reminder: service is already running");
        return Ok(());
    };
    let (tx, rx) = mpsc::channel::<Event>();
    let tray = create_tray(&tx);
    if tray.is_none() {
        crate::dlog!("Reminder: failed to create tray icon in the service");
        return Ok(());
    }
    let sock = socket_path();
    let _ = fs::remove_file(&sock);
    let listener = match UnixListener::bind(&sock) {
        Ok(listener) => listener,
        Err(err) => {
            crate::dlog!("Reminder: cannot start the tray service: {err}");
            return Ok(());
        }
    };
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&sock, fs::Permissions::from_mode(0o600));
    }
    {
        let tx = tx.clone();
        let _ = std::thread::Builder::new()
            .name("service-accept".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => {
                            if tx.send(Event::Stream(stream)).is_err() {
                                break;
                            }
                        }
                        Err(_) => continue,
                    }
                }
            });
    }

    let mut state = store::read_state();
    let mut scheduler = Scheduler::new();
    scheduler.reschedule_all(&mut state);
    let stamp = store::state_stamp();
    let mut service = Service {
        sock,
        _lock: lock,
        _tray: TrayState { tray },
        tx,
        ui: None,
        ui_child: None,
        ui_starting: None,
        next_ui_id: 1,
        popup: SharedPopup::default(),
        host: PopupHost::new(),
        state,
        scheduler,
        stamp,
        started: Instant::now(),
        version_saved: false,
        autostart_synced: false,
        running: true,
    };
    crate::dlog!(
        "Reminder: [build {}] service started (pid {})",
        crate::diag::BUILD,
        std::process::id()
    );
    service.run(rx);
    Ok(())
}

fn create_tray(tx: &Sender<Event>) -> Option<TrayIcon> {
    if !tray_support::host_available() {
        return None;
    }
    {
        let tx = tx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            let _ = tx.send(Event::Menu(event));
        })));
    }
    {
        let tx = tx.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            let _ = tx.send(Event::Icon(event));
        }));
    }
    let menu = Menu::new();
    let open = MenuItem::with_id(
        "tray-open",
        "Mở Reminder",
        true,
        None::<tray_icon::menu::accelerator::Accelerator>,
    );
    let sep = PredefinedMenuItem::separator();
    let quit = MenuItem::with_id(
        "tray-quit",
        "Thoát",
        true,
        None::<tray_icon::menu::accelerator::Accelerator>,
    );
    let _ = menu.append_items(&[&open, &sep, &quit]);

    let icon_bytes: &[u8] = include_bytes!("../../public/tray.png");
    let icon = image::load_from_memory(icon_bytes)
        .map(|img| {
            img.resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
                .to_rgba8()
        })
        .ok()
        .and_then(|rgba| Icon::from_rgba(rgba.into_raw(), 32, 32).ok());

    let mut builder = TrayIconBuilder::new()
        .with_id("reminder-tray")
        .with_menu(Box::new(menu))
        .with_tooltip("Reminder")
        .with_menu_on_left_click(false);
    if let Some(icon) = icon {
        builder = builder.with_icon(icon);
    }
    builder.build().ok()
}

impl Service {
    fn run(&mut self, rx: Receiver<Event>) {
        while self.running {
            let timeout = self.delay_ms(now_ms());
            match rx.recv_timeout(Duration::from_millis(timeout)) {
                Ok(event) => {
                    self.handle_event(event);
                    while self.running {
                        match rx.try_recv() {
                            Ok(event) => self.handle_event(event),
                            Err(_) => break,
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if self.running {
                self.tick();
            }
        }
        self.stop_children();
    }

    fn tick(&mut self) {
        let now = now_ms();
        let elapsed = self.started.elapsed().as_millis();
        if !self.version_saved && elapsed >= 500 {
            self.version_saved = true;
            let current = crate::updater::app_version();
            if self.state.settings.last_version.as_deref() != Some(current.as_str()) {
                self.state = store::set_settings(&SettingsPatch {
                    last_version: Some(current),
                    ..Default::default()
                });
                self.scheduler.reschedule_all(&mut self.state);
                self.stamp = store::state_stamp();
                self.notify_ui_state();
            }
        }
        if !self.autostart_synced && elapsed >= 900 {
            self.autostart_synced = true;
            let s = &self.state.settings;
            let _ = autostart::set_autostart_enabled(s.run_on_startup, s.start_minimized);
        }

        let stamp = store::state_stamp();
        if stamp != self.stamp {
            self.reload_state();
        }
        self.reap_ui_child();
        if self
            .ui_starting
            .is_some_and(|at| at.elapsed() > Duration::from_secs(8))
        {
            self.ui_starting = None;
        }

        let due = self.scheduler.tick(&mut self.state, now);
        if !due.is_empty() {
            self.stamp = store::state_stamp();
            self.notify_ui_state();
            for reminder in due {
                self.popup
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .show(reminder, now);
            }
        }
        let helper_shows = self.host.is_showing(&self.popup);
        self.popup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tick_with_grace(now, if helper_shows { popup::HELPER_GRACE_MS } else { 0 });
        self.host.sync(&self.popup);
    }

    fn reload_state(&mut self) {
        self.state = store::read_state();
        self.scheduler.reschedule_all(&mut self.state);
        self.stamp = store::state_stamp();
    }

    fn notify_ui_state(&self) {
        if let Some(ui) = &self.ui {
            let _ = (&ui.writer).write_all(b"STATE\n");
            let _ = (&ui.writer).flush();
        }
    }

    fn reap_ui_child(&mut self) {
        let mut exited = false;
        if let Some(child) = &mut self.ui_child {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => exited = true,
                Ok(None) => {}
            }
        }
        if exited {
            self.ui_child = None;
        }
    }

    fn delay_ms(&self, now: i64) -> u64 {
        let mut next = now + 500;
        if let Some(due) = self.scheduler.next_due_ms() {
            next = next.min(due);
        }
        if self.host.is_showing(&self.popup) {
            next = next.min(now + popup::HELPER_POLL_MS);
        }
        if let Some(deadline) = self
            .popup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_deadline_ms()
        {
            next = next.min(deadline + popup::HELPER_GRACE_MS);
        }
        (next - now).clamp(25, 500) as u64
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Menu(event) => match event.id().as_ref() {
                "tray-open" => self.open_ui(),
                "tray-quit" => self.shutdown(),
                _ => {}
            },
            Event::Icon(TrayIconEvent::DoubleClick { .. }) => self.open_ui(),
            Event::Icon(TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                ..
            }) => self.open_ui(),
            Event::Icon(_) => {}
            Event::Stream(stream) => self.handle_stream(stream),
            Event::UiLine(id, line) => {
                if self.ui.as_ref().map(|ui| ui.id) != Some(id) {
                    return;
                }
                if line == "QUIT" {
                    self.shutdown();
                } else if let Some(json) = line.strip_prefix("PREVIEW ") {
                    if let Ok(config) = serde_json::from_str::<ReminderConfig>(json) {
                        self.popup
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .preview(config, now_ms());
                        self.host.sync(&self.popup);
                    }
                } else if line == "STATE" {
                    self.reload_state();
                }
            }
            Event::UiClosed(id) => {
                if self.ui.as_ref().map(|ui| ui.id) == Some(id) {
                    self.ui = None;
                    self.reap_ui_child();
                    crate::dlog!("Reminder: window closed (stays in the tray)");
                }
            }
        }
    }

    fn handle_stream(&mut self, mut stream: UnixStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let line = match read_line_raw(&stream, 256) {
            Ok(Some(line)) => line,
            _ => return,
        };
        if !line.starts_with("UI ") {
            return;
        }
        if self.ui.is_some() {
            let _ = stream.write_all(b"busy\n");
            let _ = stream.flush();
            self.send_show();
            return;
        }
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        if stream.write_all(b"ok\n").is_err() || stream.flush().is_err() {
            return;
        }
        let _ = stream.set_read_timeout(None);
        let id = self.next_ui_id;
        self.next_ui_id += 1;
        let tx = self.tx.clone();
        let reader_stream = match stream.try_clone() {
            Ok(clone) => clone,
            Err(_) => return,
        };
        let _ = std::thread::Builder::new()
            .name("ui-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(reader_stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if tx.send(Event::UiLine(id, line.trim().to_string())).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = tx.send(Event::UiClosed(id));
            });
        let pid = line.trim().strip_prefix("UI ").unwrap_or("?");
        crate::dlog!("Reminder: window shown (pid {pid})");
        self.ui = Some(UiConn { id, writer });
        self.ui_starting = None;
    }

    fn send_show(&self) {
        if let Some(ui) = &self.ui {
            let _ = (&ui.writer).write_all(b"SHOW\n");
            let _ = (&ui.writer).flush();
        }
    }

    fn open_ui(&mut self) {
        if self.ui.is_some() {
            self.send_show();
            return;
        }
        if self.ui_starting.is_some() {
            return;
        }
        self.reap_ui_child();
        if self.ui_child.is_some() {
            return;
        }
        let Some(exe) = executable() else {
            return;
        };
        match Command::new(exe)
            .arg(UI_FLAG)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
        {
            Ok(child) => {
                crate::dlog!("Reminder: opening window (pid {})", child.id());
                self.ui_child = Some(child);
                self.ui_starting = Some(Instant::now());
            }
            Err(err) => crate::dlog!("Reminder: cannot open the window: {err}"),
        }
    }

    fn shutdown(&mut self) {
        if !self.running {
            return;
        }
        self.running = false;
        if let Some(ui) = &self.ui {
            let _ = (&ui.writer).write_all(b"QUIT\n");
            let _ = (&ui.writer).flush();
        }
        self.ui = None;
        self.host.stop();
        self._tray.tray.take();
        let _ = fs::remove_file(&self.sock);
    }

    fn stop_children(&mut self) {
        self.host.stop();
        if let Some(mut child) = self.ui_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::strip_deleted;
    use std::path::PathBuf;

    #[test]
    fn a_replaced_program_is_started_by_its_path() {
        assert_eq!(
            strip_deleted(PathBuf::from("/usr/bin/reminder (deleted)")),
            Some(PathBuf::from("/usr/bin/reminder"))
        );
        assert_eq!(
            strip_deleted(PathBuf::from("/opt/app/reminder")),
            Some(PathBuf::from("/opt/app/reminder"))
        );
        assert_eq!(
            strip_deleted(PathBuf::from("/usr/bin")),
            Some(PathBuf::from("/usr/bin"))
        );
        assert_eq!(strip_deleted(PathBuf::from("/")), None);
        assert_eq!(
            strip_deleted(PathBuf::from("/tmp/x (deleted)/reminder")),
            Some(PathBuf::from("/tmp/x (deleted)/reminder"))
        );
    }
}
