use crate::autostart;
use crate::editor::{EditorForm, RepeatMode};
use crate::icons::{self, IconSet, ICONS};
use crate::model::{
    AppSettings, PersistedState, Reminder, ReminderConfig, SettingsPatch, UpdateCheckResult,
    UpdateManifest,
};
use crate::popup::{self, PopupState, SharedPopup};
use crate::scheduler::{now_ms, Scheduler};
use crate::store;
use crate::theme::{self, ACCENT, ACCENT_BLUE, BG, DANGER_SOFT, DIVIDER, GREEN, NAV_ACTIVE, NEXT_BLUE, TEXT, TEXT_MUTED, TEXT_SUB, TEXT_SUB2, TOGGLE_OFF};
use crate::updater;
use eframe::Frame;
use egui::epaint::{FontFamily, Margin};
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, Context, CursorIcon, FontId, Galley, Id, Key, LayerId, Layout, Order,
    Painter, Pos2, Rect, Response, ScrollArea, Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2,
    ViewportCommand,
};
use std::hash::Hash;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

const SIDEBAR_W: f32 = 256.0;
const TITLEBAR_H: f32 = 36.0;
const CONTENT_HEADER_H: f32 = 98.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    List,
    Editor,
    Settings,
}

#[derive(Clone, Debug)]
enum Action {
    Minimize,
    TitleClose,
    Nav(Tab),
    NewReminder,
    EditReminder(Reminder),
    ToggleReminder(String),
    DeleteReminder(String),
    ToggleMaster,
    VersionClick,
    PreviewPopup(ReminderConfig),
    SaveReminder,
    SettingRunOnStartup(bool),
    SettingStartMinimized(bool),
    CheckUpdates,
    ClearCache,
    /// Opens the confirmation dialog; the reset itself is `ResetConfirm`.
    ResetAsk,
    ResetCancel,
    ResetConfirm,
    UpdateClose,
    UpdateRecheck,
    UpdateOpenUrl(String),
    CloseCancel,
    CloseToTray,
    CloseQuit,
}

pub struct ReminderApp {
    state: PersistedState,
    scheduler: Scheduler,
    tab: Tab,
    editing: Option<Reminder>,
    form: EditorForm,
    close_dialog: bool,
    reset_confirm: bool,
    update_open: bool,
    update_checking: bool,
    update_result: Option<UpdateCheckResult>,
    update_rx: Option<Receiver<(UpdateCheckResult, bool)>>,
    auto_update_rx: Option<Receiver<(UpdateCheckResult, bool)>>,
    update_badge: bool,
    icons: Arc<IconSet>,
    started_at: Instant,
    version_saved: bool,
    autostart_synced: bool,
    tray_created: bool,
    auto_update_started: bool,
    tray: Option<TrayIcon>,
    /// Whether a tray icon can be shown and clicked this session (see
    /// `crate::tray_support`). When false the window is never hidden to tray.
    tray_available: bool,
    /// Shared with the popup window (see `popup::render_popup`) or the
    /// popup helper process (`popup_host`, Wayland).
    popup: SharedPopup,
    /// Wayland only: shows the popup in a helper process, because the main
    /// window may get no frame while the popup is up.
    #[cfg(target_os = "linux")]
    popup_host: Option<crate::popup_host::PopupHost>,
    root_visible: bool,
    /// Wayland only: the window could not be hidden at start (it cannot be
    /// hidden there), so it is minimized once it has been mapped.
    minimize_when_mapped: bool,
    quitting: bool,
    popup_viewport_alive: bool,
    cache_message: String,
    icon_data: Arc<egui::IconData>,
    tray_events: Receiver<TrayEvent>,
    /// Wayland: connection to the tray service (tray icon, scheduler and
    /// popups live there, the window process only shows the UI).
    #[cfg(target_os = "linux")]
    link: Option<crate::service::LinkHandle>,
    /// Last seen state file modification stamp (Wayland window process).
    #[cfg(target_os = "linux")]
    state_stamp: Option<(u64, u64, u64)>,
}

enum TrayEvent {
    Menu(MenuEvent),
    Icon(TrayIconEvent),
}


fn load_window_icon_impl() -> Arc<egui::IconData> {
    let bytes: &[u8] = include_bytes!("../../public/icon.png");
    if let Ok(img) = image::load_from_memory(bytes) {
        let resized = img.resize_exact(128, 128, image::imageops::FilterType::Lanczos3).to_rgba8();
        return Arc::new(egui::IconData {
            rgba: resized.into_raw(),
            width: 128,
            height: 128,
        });
    }
    Arc::new(egui::IconData::default())
}

pub fn load_window_icon() -> Arc<egui::IconData> {
    load_window_icon_impl()
}

/// Background of every window of the app, the popup helper's included.
pub(crate) fn clear_color() -> [f32; 4] {
    [
        BG.r() as f32 / 255.0,
        BG.g() as f32 / 255.0,
        BG.b() as f32 / 255.0,
        1.0,
    ]
}

impl ReminderApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        start_hidden: bool,
        tray_available: bool,
        #[cfg(target_os = "linux")] ui_stream: Option<std::os::unix::net::UnixStream>,
    ) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let wayland = popup::is_wayland();
        #[cfg(target_os = "linux")]
        {
            let session = if wayland { "Wayland" } else { "X11" };
            crate::dlog!("Reminder: {session} session, pid {}", std::process::id());
        }
        // Wayland with a tray: the window process talks to the tray service
        // and leaves scheduling, popups and the tray icon to it.
        #[cfg(target_os = "linux")]
        let link = ui_stream.and_then(|stream| {
            crate::service::LinkHandle::attach(stream, cc.egui_ctx.clone()).ok()
        });
        #[cfg(target_os = "linux")]
        let linked = link.is_some();
        #[cfg(not(target_os = "linux"))]
        let linked = false;
        if start_hidden && !wayland {
            // eframe force-shows the root window after the first painted frame, so
            // explicitly hide it once more for --minimized / minimized autostart.
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        let icons = Arc::new(IconSet::new(&cc.egui_ctx));
        let mut state = store::read_state();
        let mut scheduler = Scheduler::new();
        if !linked {
            scheduler.reschedule_all(&mut state);
        }
        // `tray-icon` does not wake the winit event loop by itself. Forward its
        // events through our own channel and request an egui repaint from the
        // handler thread, which wakes the event loop even while the window is
        // hidden in the tray.
        let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();
        if !linked {
            let tx = tray_tx.clone();
            let ctx = cc.egui_ctx.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event| {
                let _ = tx.send(TrayEvent::Menu(event));
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            })));
            let ctx = cc.egui_ctx.clone();
            let tray_tx = tray_tx.clone();
            TrayIconEvent::set_event_handler(Some(move |event| {
                let _ = tray_tx.send(TrayEvent::Icon(event));
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }));
        }
        drop(tray_tx);
        #[cfg(target_os = "linux")]
        let state_stamp = if linked { store::state_stamp() } else { None };
        Self {
            state,
            scheduler,
            tab: Tab::List,
            editing: None,
            form: EditorForm::new(),
            close_dialog: false,
            reset_confirm: false,
            update_open: false,
            update_checking: false,
            update_result: None,
            update_rx: None,
            auto_update_rx: None,
            update_badge: false,
            icons,
            started_at: Instant::now(),
            version_saved: linked,
            autostart_synced: linked,
            tray_created: linked,
            auto_update_started: false,
            tray: None,
            tray_available,
            popup: SharedPopup::default(),
            #[cfg(target_os = "linux")]
            popup_host: (popup::runs_in_helper() && !linked)
                .then(crate::popup_host::PopupHost::new),
            // On Wayland without a tray host the window is only ever
            // minimized, so it keeps painting its content (see
            // `hide_main_window`). The linked window process exits instead.
            root_visible: !start_hidden || (wayland && !linked),
            minimize_when_mapped: start_hidden && wayland && !linked,
            quitting: false,
            popup_viewport_alive: false,
            cache_message: String::new(),
            icon_data: load_window_icon(),
            tray_events: tray_rx,
            #[cfg(target_os = "linux")]
            link,
            #[cfg(target_os = "linux")]
            state_stamp,
        }
    }

    fn linked(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.link.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// Reschedules after a state change. In the linked window process the
    /// tray service does that; it is only told to reload the state now.
    fn reschedule(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(link) = &self.link {
            link.notify_state();
            self.state_stamp = store::state_stamp();
            return;
        }
        self.scheduler.reschedule_all(&mut self.state);
    }

    /// Handles requests from the tray service (Wayland window process only).
    fn handle_link_events(&mut self, ctx: &Context) {
        #[cfg(not(target_os = "linux"))]
        let _ = ctx;
        #[cfg(target_os = "linux")]
        if let Some(link) = &self.link {
            let mut events = Vec::new();
            while let Some(ev) = link.poll() {
                events.push(ev);
            }
            for ev in events {
                match ev {
                    crate::service::UiEvent::Show => self.show_main_window(ctx),
                    crate::service::UiEvent::State => {
                        self.state = store::read_state();
                        self.state_stamp = store::state_stamp();
                        ctx.request_repaint();
                    }
                    crate::service::UiEvent::Quit => {
                        self.quitting = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
            }
        }
    }

    /// Mirrors the Electron `settings:set` handler: persist, reschedule, and
    /// re-sync the autostart entry (Windows Run key / XDG autostart file)
    /// with the current autostart settings.
    fn apply_settings_patch(&mut self, patch: SettingsPatch) {
        self.state = store::set_settings(&patch);
        self.reschedule();
        let s = &self.state.settings;
        let _ = autostart::set_autostart_enabled(s.run_on_startup, s.start_minimized);
    }

    fn run_update_check_flow(&mut self) {
        self.update_open = true;
        self.update_checking = true;
        self.update_result = None;
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let r = updater::check_for_updates();
            let _ = tx.send((r, false));
        });
    }

    fn start_auto_update_check(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.auto_update_rx = Some(rx);
        std::thread::spawn(move || {
            let r = updater::check_for_updates();
            let _ = tx.send((r, true));
        });
    }

    fn poll_update_channels(&mut self, ctx: &Context) {
        let mut pending = false;
        if let Some(rx) = &self.update_rx {
            match rx.try_recv() {
                Ok((r, _)) => {
                    if matches!(r, UpdateCheckResult::Available { .. }) {
                        self.update_badge = true;
                    } else if matches!(r, UpdateCheckResult::Latest { .. }) {
                        self.update_badge = false;
                    }
                    self.update_result = Some(r);
                    self.update_checking = false;
                    self.update_rx = None;
                }
                Err(TryRecvError::Empty) => pending = true,
                Err(TryRecvError::Disconnected) => {
                    self.update_checking = false;
                    self.update_rx = None;
                }
            }
        }
        if let Some(rx) = &self.auto_update_rx {
            match rx.try_recv() {
                Ok((r, _)) => {
                    if matches!(r, UpdateCheckResult::Available { .. }) {
                        self.update_badge = true;
                    }
                    self.auto_update_rx = None;
                }
                Err(TryRecvError::Empty) => pending = true,
                Err(TryRecvError::Disconnected) => self.auto_update_rx = None,
            }
        }
        if pending {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }

    /// Lock the popup state. The lock is only held for single calls: the popup
    /// window (Linux) holds the other side while painting one of its frames.
    fn popup_lock(&self) -> std::sync::MutexGuard<'_, PopupState> {
        self.popup.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn show_main_window(&mut self, ctx: &Context) {
        if self.popup_lock().is_active() {
            return;
        }
        self.root_visible = true;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        if !popup::is_wayland() {
            // winit ignores it on Wayland (with a warning).
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        }
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Takes the window off the screen while the app stays in the tray.
    fn hide_main_window(&mut self, ctx: &Context) {
        if self.linked() {
            // Wayland keeps every window in the dock/task switcher. Close the
            // window (which ends this process) while the tray service keeps
            // running; a new window is opened from the tray when needed.
            self.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if popup::is_wayland() {
            // A Wayland window cannot be hidden, and the app cannot bring a
            // minimized one back (winit), so the window is only minimized and
            // keeps its content: the compositor's own task switcher is the way
            // back to it.
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            return;
        }
        self.root_visible = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn create_tray(&mut self) {
        if !self.tray_available {
            // No tray host (e.g. plain GNOME): keep the window reachable instead.
            eprintln!("[Reminder] no system tray host; running without a tray icon");
            return;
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
        // Windows draws tray icons at 16-24 px; StatusNotifierItem hosts
        // (Linux) scale the pixmap to their panel, so give them a sharper source.
        let icon_size = if cfg!(target_os = "linux") { 32 } else { 20 };
        let icon = image::load_from_memory(icon_bytes)
            .map(|img| {
                img.resize_exact(icon_size, icon_size, image::imageops::FilterType::Lanczos3)
                    .to_rgba8()
            })
            .ok()
            .and_then(|rgba| Icon::from_rgba(rgba.into_raw(), icon_size, icon_size).ok());

        let mut builder = TrayIconBuilder::new()
            .with_id("reminder-tray")
            .with_menu(Box::new(menu))
            .with_tooltip("Reminder")
            .with_menu_on_left_click(false);
        if let Some(icon) = icon {
            builder = builder.with_icon(icon);
        }
        match builder.build() {
            Ok(tray) => {
                self.tray = Some(tray);
            }
            Err(e) => {
                eprintln!("[Reminder] failed to create tray icon: {e}");
            }
        }
    }

    fn handle_tray_events(&mut self, ctx: &Context) {
        while let Ok(ev) = self.tray_events.try_recv() {
            match ev {
                TrayEvent::Menu(ev) => match ev.id().as_ref() {
                    "tray-open" => self.show_main_window(ctx),
                    "tray-quit" => {
                        self.quitting = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    _ => {}
                },
                TrayEvent::Icon(TrayIconEvent::DoubleClick { .. }) => {
                    self.show_main_window(ctx);
                }
                // KSNI hosts only report "Activate" for a left click (there is no
                // double-click event on Linux), so a single left click opens.
                #[cfg(target_os = "linux")]
                TrayEvent::Icon(TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    ..
                }) => {
                    self.show_main_window(ctx);
                }
                TrayEvent::Icon(_) => {}
            }
        }
    }

    fn startup_tasks(&mut self, ctx: &Context) {
        let elapsed = self.started_at.elapsed().as_millis();

        if self.minimize_when_mapped && elapsed >= 500 {
            self.minimize_when_mapped = false;
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }

        if !self.version_saved && elapsed >= 500 {
            self.version_saved = true;
            let current = updater::app_version();
            if self.state.settings.last_version.as_deref() != Some(current.as_str()) {
                self.apply_settings_patch(SettingsPatch {
                    last_version: Some(current),
                    ..Default::default()
                });
            }
        }

        if !self.autostart_synced && elapsed >= 900 {
            self.autostart_synced = true;
            let s = &self.state.settings;
            let _ = autostart::set_autostart_enabled(s.run_on_startup, s.start_minimized);
        }

        if !self.tray_created && elapsed >= 1200 {
            self.tray_created = true;
            self.create_tray();
        }

        if !self.auto_update_started && elapsed >= 2500 {
            self.auto_update_started = true;
            self.start_auto_update_check();
        }

        if elapsed < 3000 && (!self.version_saved || !self.autostart_synced || !self.tray_created || !self.auto_update_started) {
            let next_ms = if !self.version_saved {
                500u128.saturating_sub(elapsed)
            } else if !self.autostart_synced {
                900u128.saturating_sub(elapsed)
            } else if !self.tray_created {
                1200u128.saturating_sub(elapsed)
            } else {
                2500u128.saturating_sub(elapsed)
            };
            ctx.request_repaint_after(Duration::from_millis(next_ms.clamp(10, 500) as u64));
        }
    }

    fn apply_actions(&mut self, ctx: &Context, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Minimize => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }
                Action::TitleClose => {
                    self.close_dialog = true;
                }
                Action::Nav(tab) => {
                    let was = self.tab;
                    if tab != Tab::Editor {
                        self.editing = None;
                    }
                    self.tab = tab;
                    if tab == Tab::Editor && was != Tab::Editor {
                        self.form = match &self.editing {
                            Some(r) => EditorForm::from_reminder(r),
                            None => EditorForm::new(),
                        };
                    }
                }
                Action::NewReminder => {
                    let keep_current_new = self.tab == Tab::Editor && self.editing.is_none();
                    if !keep_current_new {
                        self.editing = None;
                        self.form = EditorForm::new();
                        self.tab = Tab::Editor;
                    }
                }
                Action::EditReminder(r) => {
                    self.form = EditorForm::from_reminder(&r);
                    self.editing = Some(r);
                    self.tab = Tab::Editor;
                }
                Action::ToggleReminder(id) => {
                    if let Some(mut r) = self.state.reminders.iter().find(|r| r.id == id).cloned() {
                        r.enabled = !r.enabled;
                        self.state = store::upsert_reminder(&r);
                        self.reschedule();
                    }
                }
                Action::DeleteReminder(id) => {
                    self.state = store::delete_reminder(&id);
                    self.reschedule();
                    if self.editing.as_ref().map(|r| r.id == id).unwrap_or(false) {
                        self.editing = None;
                    }
                }
                Action::ToggleMaster => {
                    let next = !self.state.settings.master_enabled;
                    self.apply_settings_patch(SettingsPatch {
                        master_enabled: Some(next),
                        ..Default::default()
                    });
                }
                Action::VersionClick => {
                    self.editing = None;
                    self.tab = Tab::Settings;
                    self.form.dropdown_open = false;
                    self.run_update_check_flow();
                }
                Action::PreviewPopup(config) => {
                    #[cfg(target_os = "linux")]
                    if let Some(link) = &self.link {
                        if let Err(err) = link.send_preview(&config) {
                            crate::dlog!("Reminder: cannot send the preview to the tray service: {err}");
                        }
                        continue;
                    }
                    self.popup_lock().preview(config, now_ms());
                }
                Action::SaveReminder => {
                    if !self.form.can_save() {
                        continue;
                    }
                    let input = self.form.build_input(self.editing.as_ref());
                    let reminder = Reminder {
                        id: input.id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        created_at: input.created_at.unwrap_or_else(now_ms),
                        enabled: input.enabled.unwrap_or(true),
                        schedule: input.schedule,
                        config: input.config,
                    };
                    self.state = store::upsert_reminder(&reminder);
                    self.reschedule();
                    self.editing = None;
                    self.tab = Tab::List;
                    self.form = EditorForm::new();
                }
                Action::SettingRunOnStartup(v) => {
                    self.apply_settings_patch(SettingsPatch {
                        run_on_startup: Some(v),
                        ..Default::default()
                    });
                }
                Action::SettingStartMinimized(v) => {
                    self.apply_settings_patch(SettingsPatch {
                        start_minimized: Some(v),
                        ..Default::default()
                    });
                }
                Action::CheckUpdates => {
                    self.run_update_check_flow();
                }
                Action::ClearCache => {
                    self.clear_cache();
                }
                Action::ResetAsk => {
                    // The reset cannot be undone: ask first.
                    self.reset_confirm = true;
                }
                Action::ResetCancel => {
                    self.reset_confirm = false;
                }
                Action::ResetConfirm => {
                    self.reset_confirm = false;
                    let autostart_was_on = self.state.settings.run_on_startup;
                    self.state = store::reset_all();
                    self.reschedule();
                    self.cache_message = "Đã đặt lại tất cả về mặc định.".to_string();
                    if autostart_was_on {
                        let _ = autostart::set_autostart_enabled(false, false);
                    }
                }
                Action::UpdateClose => {
                    self.update_open = false;
                }
                Action::UpdateRecheck => {
                    self.run_update_check_flow();
                }
                Action::UpdateOpenUrl(url) => {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        let _ = open::that(url);
                    }
                }
                Action::CloseCancel => {
                    self.close_dialog = false;
                }
                Action::CloseToTray => {
                    self.close_dialog = false;
                    if self.tray_available {
                        self.hide_main_window(ctx);
                    } else {
                        // Without a tray icon there would be no way back.
                        self.quitting = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    ctx.request_repaint();
                }
                Action::CloseQuit => {
                    self.close_dialog = false;
                    self.quitting = true;
                    #[cfg(target_os = "linux")]
                    if let Some(link) = &self.link {
                        link.quit();
                    }
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }

    fn clear_cache(&mut self) {
        let root = store::user_data_dir();
        let targets = [
            root.join("cache"),
            root.join("Cache"),
            root.join("Code Cache"),
            root.join("GPUCache"),
            root.join("DawnCache"),
            root.join("GrShaderCache"),
            root.join("ShaderCache"),
            root.join("Service Worker").join("CacheStorage"),
        ];
        for p in targets {
            let _ = std::fs::remove_dir_all(&p);
        }
        self.cache_message = "Đã xóa cache. Vui lòng mở lại ứng dụng nếu bạn muốn tối ưu hiệu quả.".to_string();
    }
}

impl eframe::App for ReminderApp {
    fn on_exit(&mut self) {
        popup::unlock_cursor();
        #[cfg(target_os = "linux")]
        if let Some(host) = &mut self.popup_host {
            host.stop();
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        clear_color()
    }

    fn logic(&mut self, ctx: &Context, _frame: &mut Frame) {
        self.startup_tasks(ctx);
        self.handle_tray_events(ctx);
        self.handle_link_events(ctx);
        self.poll_update_channels(ctx);

        #[cfg(target_os = "linux")]
        if self.linked() {
            let stamp = store::state_stamp();
            if stamp != self.state_stamp {
                self.state_stamp = stamp;
                self.state = store::read_state();
            }
        }

        // Scheduler tick (also runs while the main window is hidden in the tray).
        // The linked window process leaves scheduling to the tray service.
        let now = now_ms();
        let due = if self.linked() {
            Vec::new()
        } else {
            self.scheduler.tick(&mut self.state, now)
        };
        for r in due {
            self.popup_lock().show(r, now);
        }
        // Wayland: the popup is shown by a helper process whose own display
        // time (it starts when its window is on screen) ends it; only a
        // helper that overstays is stopped here.
        #[cfg(target_os = "linux")]
        let helper_shows = self
            .popup_host
            .as_ref()
            .is_some_and(|host| host.is_showing(&self.popup));
        #[cfg(not(target_os = "linux"))]
        let helper_shows = false;
        self.popup_lock()
            .tick_with_grace(now, if helper_shows { popup::HELPER_GRACE_MS } else { 0 });

        // Wayland: the popup is shown by a helper process.
        #[cfg(target_os = "linux")]
        if let Some(host) = &mut self.popup_host {
            host.sync(&self.popup);
        }

        // OS close request (Alt+F4 etc.): intercept and show the close dialog.
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested && !self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.root_visible = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            self.close_dialog = true;
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            ctx.request_repaint();
        }

        // A popup that has no window yet needs the main window's ui pass
        // (which creates it) also when the main window is minimized. The
        // command asks for one such pass. It is not sent on every pass: a
        // viewport command requests an immediate repaint, so one per pass
        // kept the window repainting at full rate for the whole display
        // time, which kept a CPU core (or a software renderer) busy. The
        // popup viewport asks for the frames it needs itself (see
        // `popup::render_popup`), and the timer below wakes the window for
        // its deadlines.
        if self.popup_lock().is_active() && !self.popup_viewport_alive {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
        }

        // Wake up for the next scheduler deadline even while hidden.
        let mut next_wake = now + 60_000;
        if let Some(due_ms) = self.scheduler.next_due_ms() {
            next_wake = next_wake.min(due_ms);
        }
        if let Some(deadline) = self.popup_lock().next_deadline_ms() {
            next_wake = next_wake.min(deadline);
        }
        let delay = if helper_shows {
            // Poll for a helper that exited (Esc or ✕ on any monitor, or its
            // display time) at least every HELPER_POLL_MS, so the other
            // helpers are stopped and a queued popup starts promptly.
            (next_wake - now).clamp(25, popup::HELPER_POLL_MS)
        } else {
            (next_wake - now).max(10)
        } as u64;
        ctx.request_repaint_after(Duration::from_millis(delay.min(60_000)));
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut Frame) {
        let ctx = ui.ctx().clone();
        let screen = ctx.content_rect();


        // Escape closes the top-most modal (update, then the reset
        // confirmation, then the close dialog).
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.update_open {
                self.update_open = false;
            } else if self.reset_confirm {
                self.reset_confirm = false;
            } else if self.close_dialog {
                self.close_dialog = false;
            }
        }

        let rendered_popup = self.popup_lock().is_active();

        if self.root_visible {
            let modal_open = self.close_dialog || self.update_open || self.reset_confirm;
            let enabled = !modal_open;
            let p = ui.painter().clone();
            p.rect_filled(screen, 0.0, BG);

            let mut actions: Vec<Action> = Vec::new();
            let content_rect = Rect::from_min_max(Pos2::new(screen.left() + SIDEBAR_W, screen.top()), screen.max);
            theme::content_background(&p, content_rect);
            render_titlebar(ui, screen, enabled, &mut actions);
            render_sidebar(ui, screen, &self.state, self.tab, self.editing.as_ref(), &self.icons, self.update_badge, enabled, &mut actions);

            match self.tab {
                Tab::List => render_list(ui, content_rect, &self.state, &self.icons, enabled, &mut actions),
                Tab::Editor => render_editor(
                    ui,
                    content_rect,
                    &mut self.form,
                    self.editing.as_ref(),
                    &self.icons,
                    enabled,
                    &mut actions,
                ),
                Tab::Settings => render_settings(
                    ui,
                    content_rect,
                    &self.state.settings,
                    &self.cache_message,
                    &self.icons,
                    self.tray_available,
                    enabled,
                    &mut actions,
                ),
            }

            self.apply_actions(&ctx, actions);

            if self.close_dialog {
                let mut modal_actions = Vec::new();
                render_close_dialog(&ctx, screen, &self.icons, self.tray_available, &mut modal_actions);
                self.apply_actions(&ctx, modal_actions);
            }
            if self.update_open {
                let mut modal_actions = Vec::new();
                render_update_modal(
                    &ctx,
                    screen,
                    self.update_checking,
                    self.update_result.as_ref(),
                    &mut modal_actions,
                );
                self.apply_actions(&ctx, modal_actions);
            }
            if self.reset_confirm {
                let mut modal_actions = Vec::new();
                render_reset_dialog(&ctx, screen, &mut modal_actions);
                self.apply_actions(&ctx, modal_actions);
            }
        }

        // Registers the popup viewport while a popup is active; not
        // registering it lets egui destroy the window.
        self.popup_viewport_alive = rendered_popup;
        if rendered_popup && !popup::runs_in_helper() {
            popup::render_popup(&ctx, &self.popup, &self.icons, Some(self.icon_data.clone()));
        } else if popup::after_popup() {
            ctx.request_repaint();
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Shared painting helpers
// ═══════════════════════════════════════════════════════════════════════════

fn text_sp(
    p: &Painter,
    pos: Pos2,
    text: &str,
    size: f32,
    family: FontFamily,
    color: Color32,
    spacing: f32,
    line_height: Option<f32>,
    wrap_width: f32,
    max_rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: FontId::new(size, family),
            color,
            extra_letter_spacing: spacing,
            line_height,
            ..Default::default()
        },
    );
    job.wrap.max_width = wrap_width;
    job.wrap.max_rows = max_rows;
    if max_rows == 1 {
        job.wrap.break_anywhere = true;
    }
    job.wrap.overflow_character = Some('…');
    let g = p.layout_job(job);
    p.galley(pos, g.clone(), color);
    g
}

fn interactive(ui: &Ui, rect: Rect, salt: impl Hash + std::fmt::Debug, sense: Sense) -> Response {
    ui.interact(rect, ui.scope_id().with(("app", salt)), sense)
}

fn cursor_if(ctx: &Context, hover: bool, enabled: bool) {
    if hover && enabled {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
}

fn draw_toggle(p: &Painter, rect: Rect, on: bool) {
    let bg = if on { theme::rgba(0x46, 0xc5, 0x50, 0xc2) } else { TOGGLE_OFF };
    p.rect_filled(rect, theme::cr(rect.height() * 0.5), bg);
    let r = rect.height() * 0.5 - 2.0;
    let cx = if on { rect.right() - 12.0 } else { rect.left() + 12.0 };
    p.circle_filled(Pos2::new(cx, rect.center().y), r, Color32::WHITE);
}

fn toggle_widget(ui: &Ui, rect: Rect, on: bool, enabled: bool, salt: impl Hash + std::fmt::Debug) -> bool {
    draw_toggle(ui.painter(), rect, on);
    let r = interactive(ui, rect, salt, Sense::click());
    let hover = r.hovered();
    cursor_if(ui.ctx(), hover, enabled);
    enabled && r.clicked()
}

fn chevron_down(p: &Painter, center: Pos2, color: Color32) {
    let s = Stroke::new(2.0, color);
    p.line_segment([center + Vec2::new(-4.0, -2.0), center + Vec2::new(0.0, 2.0)], s);
    p.line_segment([center + Vec2::new(0.0, 2.0), center + Vec2::new(4.0, -2.0)], s);
}

// ═══════════════════════════════════════════════════════════════════════════
// Titlebar
// ═══════════════════════════════════════════════════════════════════════════

fn render_titlebar(ui: &Ui, screen: Rect, enabled: bool, actions: &mut Vec<Action>) {
    let ctx = ui.ctx();
    let p = ui.painter();

    // Drag region on top strip (excluding window button cluster).
    let drag_rect = Rect::from_min_max(screen.min, Pos2::new((screen.right() - 72.0).max(screen.left()), screen.top() + TITLEBAR_H));
    if enabled {
        let drag = interactive(ui, drag_rect, "titlebar_drag", Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }

    let close_rect = Rect::from_min_size(Pos2::new(screen.right() - 8.0 - 24.0, 6.0), Vec2::splat(24.0));
    let min_rect = Rect::from_min_size(Pos2::new(close_rect.left() - 6.0 - 24.0, 6.0), Vec2::splat(24.0));
    let ptr = ctx.pointer_hover_pos();

    // Minimize
    {
        let hover = enabled && ptr.map(|q| min_rect.contains(q)).unwrap_or(false);
        cursor_if(ctx, hover, enabled);
        let bg = if hover { theme::rgba(255, 255, 255, 23) } else { theme::rgba(255, 255, 255, 10) };
        theme::panel(p, min_rect, 6.0, bg, Some((1.0, theme::rgba(255, 255, 255, 15))));
        theme::text_al(
            p,
            min_rect.center() + Vec2::new(0.0, -1.0),
            "—",
            13.0,
            theme::regular(),
            if hover { TEXT } else { TEXT_MUTED },
            Align2::CENTER_CENTER,
        );
        let r = interactive(ui, min_rect, "tb_min", Sense::click());
        if enabled && r.clicked() {
            actions.push(Action::Minimize);
        }
        let _ = r.on_hover_text("Thu nhỏ");
    }

    // Close (opens the in-app dialog, not OS close)
    {
        let hover = enabled && ptr.map(|q| close_rect.contains(q)).unwrap_or(false);
        cursor_if(ctx, hover, enabled);
        let bg = if hover { theme::rgba(240, 68, 68, 51) } else { theme::rgba(255, 255, 255, 10) };
        let border = if hover { theme::rgba(240, 68, 68, 77) } else { theme::rgba(255, 255, 255, 15) };
        theme::panel(p, close_rect, 6.0, bg, Some((1.0, border)));
        theme::text_al(
            p,
            close_rect.center(),
            "✕",
            13.0,
            theme::regular(),
            if hover { Color32::from_rgb(0xff, 0x70, 0x70) } else { TEXT_MUTED },
            Align2::CENTER_CENTER,
        );
        let r = interactive(ui, close_rect, "tb_close", Sense::click());
        if enabled && r.clicked() {
            actions.push(Action::TitleClose);
        }
        let _ = r.on_hover_text("Đóng");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Sidebar
// ═══════════════════════════════════════════════════════════════════════════

fn render_sidebar(
    ui: &Ui,
    screen: Rect,
    state: &PersistedState,
    tab: Tab,
    editing: Option<&Reminder>,
    icons: &IconSet,
    update_badge: bool,
    enabled: bool,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx();
    let p = ui.painter();
    let side = Rect::from_min_max(screen.min, Pos2::new(screen.left() + SIDEBAR_W, screen.bottom()));
    theme::box_shadow(p, side, 0.0, Vec2::new(0.0, 25.0), 50.0, -12.0, theme::rgba(0, 0, 0, 51));
    theme::sidebar_background(p, side);

    // Logo / brand block (sidebarLogo: padding 8px 16px 0, margin-top from 36px titlebar, align center)
    let brand_x = side.left() + 16.0 + 64.0 + 8.0;
    let brand_w = (side.right() - 10.0 - brand_x).max(80.0);
    let name_top = side.top() + 44.0;
    let name_line_h = 38.4; // 32px * 1.2
    let tag_line_h = 15.4; // 11px * 1.4
    let ver_margin_top = 8.0;
    let ver_h = 18.0;
    let brand_h = name_line_h + 3.0 + tag_line_h + 3.0 + ver_margin_top + ver_h;
    let brand_bottom = name_top + brand_h;

    let logo_top = name_top + (brand_h - 64.0) / 2.0;
    let logo_rect = Rect::from_min_size(Pos2::new(side.left() + 16.0, logo_top), Vec2::splat(64.0));
    p.image(
        icons.logo.id(),
        logo_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );

    text_sp(p, Pos2::new(brand_x, name_top), "Reminder", 32.0, theme::bold(), TEXT, 0.35, Some(name_line_h), brand_w, 1);
    let tag_top = name_top + name_line_h + 3.0;
    text_sp(
        p,
        Pos2::new(brand_x, tag_top),
        "WE'VE GOT YOUR BACK",
        11.0,
        theme::regular(),
        theme::rgba(173, 198, 255, 140),
        1.5,
        Some(tag_line_h),
        brand_w,
        1,
    );

    let ver_top = tag_top + tag_line_h + 3.0 + ver_margin_top;
    let ver_color = theme::rgba(126, 184, 247, 230);
    let version_text = format!("Phiên bản {}", updater::app_version());
    let vg = p.layout_no_wrap(version_text.clone(), FontId::new(12.0, theme::regular()), ver_color);
    let vw = vg.size().x;
    let ver_rect = Rect::from_min_size(
        Pos2::new(brand_x, ver_top),
        Vec2::new(vw + if update_badge { 6.0 + 8.0 } else { 0.0 }, ver_h),
    );
    let v_hover = enabled && ctx.pointer_hover_pos().map(|q| ver_rect.contains(q)).unwrap_or(false);
    cursor_if(ctx, v_hover, enabled);
    p.galley(Pos2::new(brand_x, ver_top), vg, ver_color);
    if update_badge {
        let c = Pos2::new(brand_x + vw + 6.0 + 4.0, ver_top + ver_h / 2.0);
        p.circle_filled(c, 6.0, theme::rgba(110, 231, 183, 64));
        p.circle_filled(c, 4.0, GREEN);
    }
    let vr = interactive(ui, ver_rect, "version_btn", Sense::click());
    if enabled && vr.clicked() {
        actions.push(Action::VersionClick);
    }
    let _ = vr.on_hover_text("Mở Cài đặt và kiểm tra cập nhật");

    // Navigation
    let nav_top = brand_bottom + 8.0 + 10.0;
    let nav_x = side.left() + 20.0;
    let nav_w = side.width() - 40.0;
    let items: [(Tab, &str, &str); 3] = [
        (Tab::List, "Reminders", "bell"),
        (
            Tab::Editor,
            if editing.is_some() { "Edit Reminder" } else { "New Reminder" },
            if editing.is_some() { "pencil" } else { "plus" },
        ),
        (Tab::Settings, "Settings", "settings"),
    ];
    let mut y = nav_top;
    let ptr = ctx.pointer_hover_pos();
    for (i, (t, label, icon)) in items.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(nav_x, y), Vec2::new(nav_w, 44.0));
        let active = tab == *t;
        let hover = enabled && ptr.map(|q| r.contains(q)).unwrap_or(false);
        cursor_if(ctx, hover, enabled);
        if active {
            p.rect_filled(r, theme::cr(4.0), NAV_ACTIVE);
            p.rect_filled(
                Rect::from_min_size(r.min, Vec2::new(4.0, r.height())),
                egui::epaint::CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 },
                ACCENT,
            );
        } else if hover {
            p.rect_filled(r, theme::cr(4.0), theme::rgba(255, 255, 255, 10));
        }
        let color = if active {
            ACCENT
        } else if hover {
            theme::rgba(218, 226, 253, 204)
        } else {
            theme::rgba(218, 226, 253, 128)
        };
        let icon_center = Pos2::new(r.left() + 4.0 + 16.0 + 9.0, r.center().y);
        icons.draw_centered(p, icon, icon_center, 15.0, color);
        let lg = layout_sp(p, label, 14.0, theme::regular(), color, 0.35, Some(20.0), f32::INFINITY, 1);
        p.galley(
            Pos2::new(r.left() + 4.0 + 16.0 + 18.0 + 12.0, r.center().y - lg.size().y / 2.0),
            lg,
            color,
        );
        let resp = interactive(ui, r, ("nav", i), Sense::click());
        if enabled && resp.clicked() {
            if *t == Tab::Editor && editing.is_none() && tab != Tab::Editor {
                actions.push(Action::NewReminder);
            } else {
                actions.push(Action::Nav(*t));
            }
        }
        y += 44.0 + 2.0;
    }

    // Bottom area (padding: 10px 20px 16px; status row pad 10px 4px mb 12; button h40)
    let btn = Rect::from_min_size(Pos2::new(nav_x, side.bottom() - 16.0 - 40.0), Vec2::new(nav_w, 40.0));
    let row_h = 54.5;
    let row = Rect::from_min_size(Pos2::new(nav_x, btn.top() - 12.0 - row_h), Vec2::new(nav_w, row_h));
    let inner = row.shrink2(Vec2::new(4.0, 10.0));
    text_sp(
        p,
        inner.left_top(),
        if state.settings.master_enabled { "Active" } else { "Paused" },
        12.0,
        theme::semibold(),
        TEXT_SUB,
        0.0,
        Some(18.0),
        inner.width() - 48.0,
        1,
    );
    text_sp(
        p,
        Pos2::new(inner.left(), inner.top() + 18.0),
        "Reminders",
        11.0,
        theme::regular(),
        TEXT_MUTED,
        0.0,
        Some(16.5),
        inner.width() - 48.0,
        1,
    );
    let mt_rect = Rect::from_min_size(Pos2::new(inner.right() - 44.0, row.center().y - 12.0), Vec2::new(44.0, 24.0));
    if toggle_widget(ui, mt_rect, state.settings.master_enabled, enabled, "master_toggle") {
        actions.push(Action::ToggleMaster);
    }

    let b_hover = enabled && ptr.map(|q| btn.contains(q)).unwrap_or(false);
    cursor_if(ctx, b_hover, enabled);
    let mut bp = p.clone();
    if b_hover {
        bp.multiply_opacity(0.88);
    }
    theme::linear_gradient(&bp, "new_btn", btn, 8.0, 135.0, &[(0.0, ACCENT), (1.0, ACCENT_BLUE)]);
    bp.rect_stroke(btn, theme::cr(8.0), Stroke::new(1.0, DIVIDER), egui::StrokeKind::Inside);
    let label = "New Reminder";
    let lw = theme::measure_text(p, label, 14.0, theme::bold()).x;
    let total_w = 15.0 + 7.0 + lw;
    let sx = btn.center().x - total_w / 2.0;
    let btn_text_color = Color32::from_rgb(0x00, 0x2E, 0x6A);
    icons.draw_centered(&bp, "plus", Pos2::new(sx + 7.5, btn.center().y), 15.0, btn_text_color);
    theme::text_al(
        &bp,
        Pos2::new(sx + 15.0 + 7.0, btn.center().y),
        label,
        14.0,
        theme::bold(),
        btn_text_color,
        Align2::LEFT_CENTER,
    );
    let br = interactive(ui, btn, "new_btn", Sense::click());
    if enabled && br.clicked() {
        actions.push(Action::NewReminder);
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Text layout helpers
// ═══════════════════════════════════════════════════════════════════════════

fn layout_sp(
    p: &Painter,
    text: &str,
    size: f32,
    family: FontFamily,
    color: Color32,
    spacing: f32,
    line_height: Option<f32>,
    wrap_width: f32,
    max_rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: FontId::new(size, family),
            color,
            extra_letter_spacing: spacing,
            line_height,
            ..Default::default()
        },
    );
    job.wrap.max_width = wrap_width;
    job.wrap.max_rows = max_rows;
    if max_rows == 1 {
        job.wrap.break_anywhere = true;
    }
    job.wrap.overflow_character = Some('…');
    p.layout_job(job)
}

// ═══════════════════════════════════════════════════════════════════════════
// Reminder list formatters (ported from ReminderList.tsx)
// ═══════════════════════════════════════════════════════════════════════════

const WEEK_ORDER_MON_FIRST: [i64; 7] = [1, 2, 3, 4, 5, 6, 0];

fn day_label(day: i64) -> &'static str {
    match day {
        0 => "CN",
        1 => "T2",
        2 => "T3",
        3 => "T4",
        4 => "T5",
        5 => "T6",
        _ => "T7",
    }
}

fn format_weekday_ranges(weekdays: &[i64]) -> String {
    let mut normalized: Vec<i64> = weekdays.iter().copied().filter(|d| (0..=6).contains(d)).collect();
    normalized.sort_unstable();
    normalized.dedup();
    if normalized.is_empty() {
        return "-".to_string();
    }
    if normalized.len() == 7 {
        return "Hằng ngày".to_string();
    }
    let mon_idx = |d: i64| WEEK_ORDER_MON_FIRST.iter().position(|x| *x == d).unwrap_or(0) as i32;
    normalized.sort_by_key(|d| mon_idx(*d));
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    let mut start = normalized[0];
    let mut end = normalized[0];
    let mut end_idx = mon_idx(end);
    for &cur in normalized.iter().skip(1) {
        let cur_idx = mon_idx(cur);
        if cur_idx == end_idx + 1 {
            end = cur;
            end_idx = cur_idx;
        } else {
            ranges.push((start, end));
            start = cur;
            end = cur;
            end_idx = cur_idx;
        }
    }
    ranges.push((start, end));
    ranges
        .iter()
        .map(|(s, e)| {
            if s == e {
                day_label(*s).to_string()
            } else {
                format!("{} - {}", day_label(*s), day_label(*e))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_time_range(start_hour: i64, start_minute: i64, end_hour: i64, end_minute: i64) -> String {
    format!(
        "{:02}:{:02} - {:02}:{:02}",
        start_hour, start_minute, end_hour, end_minute
    )
}

fn round_min(ms: i64) -> i64 {
    ((ms as f64) / 60_000.0).round() as i64
}

fn is_repeat_once(r: &Reminder) -> bool {
    match &r.schedule {
        crate::model::ReminderSchedule::WindowedInterval { repeat, .. } => !*repeat,
        crate::model::ReminderSchedule::FixedDaily { repeat, .. } => {
            matches!(repeat, Some(crate::model::FixedRepeat::Once))
        }
        _ => false,
    }
}

fn schedule_label(r: &Reminder) -> String {
    use crate::model::ReminderSchedule as S;
    match &r.schedule {
        S::Interval { interval_ms } => format!("Mỗi {} phút", round_min(*interval_ms)),
        S::WindowedInterval {
            interval_ms,
            start_hour,
            start_minute,
            end_hour,
            end_minute,
            weekdays,
            ..
        } => {
            let min = round_min(*interval_ms);
            let time_range = format_time_range(*start_hour, *start_minute, *end_hour, *end_minute);
            let days = format_weekday_ranges(weekdays);
            format!("{} • {} • {}p", days, time_range, min)
        }
        S::FixedDaily {
            hour,
            minute,
            repeat,
            ..
        } => {
            let hh = format!("{:02}", hour);
            let mm = format!("{:02}", minute);
            if matches!(repeat, Some(crate::model::FixedRepeat::Once)) {
                format!("1 lần • {}:{}", hh, mm)
            } else {
                format!("Hằng ngày • {}:{}", hh, mm)
            }
        }
    }
}

fn description_label(r: &Reminder) -> String {
    use crate::model::ReminderSchedule as S;
    let disp_min = round_min(r.config.display_ms);
    match &r.schedule {
        S::Interval { interval_ms } => {
            let min = round_min(*interval_ms);
            format!("Lặp mỗi {} phút. Thông báo hiển thị {} phút.", min, disp_min)
        }
        S::WindowedInterval {
            interval_ms,
            start_hour,
            start_minute,
            end_hour,
            end_minute,
            weekdays,
            ..
        } => {
            let min = round_min(*interval_ms);
            let time_range = format_time_range(*start_hour, *start_minute, *end_hour, *end_minute);
            let days = format_weekday_ranges(weekdays);
            format!(
                "{} | {} | Mỗi {}p (Hiển thị trong {}p)",
                days, time_range, min, disp_min
            )
        }
        S::FixedDaily {
            hour,
            minute,
            repeat,
            ..
        } => {
            let hh = format!("{:02}", hour);
            let mm = format!("{:02}", minute);
            if matches!(repeat, Some(crate::model::FixedRepeat::Once)) {
                format!("Một lần lúc {}:{}. Hiển thị {} phút.", hh, mm, disp_min)
            } else {
                format!("Hằng ngày lúc {}:{}. Hiển thị {} phút.", hh, mm, disp_min)
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Reminder list tab
// ═══════════════════════════════════════════════════════════════════════════

fn render_list(
    ui: &mut Ui,
    content: Rect,
    state: &PersistedState,
    icons: &IconSet,
    enabled: bool,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx().clone();
    let p = ui.painter().clone();

    let header_h = 159.0;
    let header_rect = Rect::from_min_max(
        content.min,
        Pos2::new(content.right(), content.top() + header_h),
    );

    // Soft glow in the header's top-right corner, clipped to the header.
    let glow_rect = Rect::from_min_size(Pos2::new(content.right() - 340.0, content.top() - 60.0), Vec2::splat(400.0));
    let header_clip = p.with_clip_rect(header_rect);
    theme::radial_gradient(
        &header_clip,
        "list_hdr_glow",
        glow_rect,
        Vec2::new(0.5, 0.5),
        Vec2::new(0.7071, 0.7071),
        &[
            (0.0, theme::rgba(96, 154, 255, 20)),
            (0.7, Color32::from_rgba_unmultiplied(0, 0, 0, 0)),
        ],
    );

    let count = state.reminders.len();
    let title_top = content.top() + 48.0;
    text_sp(
        &p,
        Pos2::new(content.left() + 48.0, title_top),
        "All your reminders",
        48.0,
        theme::regular(),
        TEXT,
        -1.2,
        Some(48.0),
        (content.width() - 240.0).max(200.0),
        1,
    );
    let subtitle = if count > 0 {
        format!("{} reminder{} scheduled", count, if count > 1 { "s" } else { "" })
    } else {
        "No reminders yet".to_string()
    };
    text_sp(
        &p,
        Pos2::new(content.left() + 48.0, title_top + 48.0 + 10.0),
        &subtitle,
        14.0,
        theme::semibold(),
        ACCENT,
        0.4,
        Some(21.0),
        600.0,
        1,
    );

    let now = chrono::Local::now();
    let date_color = theme::rgba(218, 226, 253, 204);
    let day_g = layout_sp(
        &p,
        &now.format("%-d").to_string(),
        30.0,
        theme::light(),
        date_color,
        0.0,
        Some(30.0),
        120.0,
        1,
    );
    p.galley(
        Pos2::new(content.right() - 48.0 - day_g.size().x, title_top),
        day_g,
        date_color,
    );
    let month_text = now.format("%B %Y").to_string().to_uppercase();
    let month_color = Color32::from_rgb(0x8C, 0x90, 0x9F);
    let month_g = layout_sp(
        &p,
        &month_text,
        10.0,
        theme::regular(),
        month_color,
        1.0,
        Some(15.0),
        220.0,
        1,
    );
    p.galley(
        Pos2::new(
            content.right() - 48.0 - month_g.size().x,
            title_top + 30.0 + 2.0,
        ),
        month_g,
        month_color,
    );

    let region = Rect::from_min_max(
        Pos2::new(content.left(), content.top() + header_h + 16.0),
        content.max,
    );
    if region.height() <= 10.0 || region.width() <= 10.0 {
        return;
    }
    let scroll_w = region.width();

    let mut sorted: Vec<Reminder> = state.reminders.clone();
    sorted.sort_by(|a, b| b.created_at.cmp(&a.created_at));

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(region)
            .layout(Layout::top_down(Align::Min)),
    );
    ScrollArea::vertical()
        .id_salt("reminder_list_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if sorted.is_empty() {
                if region.height() > 10.0 {
                    let _ = ui.allocate_exact_size(Vec2::new(scroll_w, 300.0), Sense::hover());
                    let base = ui.painter().clone();
                    let mut ep = base.clone();
                    ep.multiply_opacity(0.5);
                    let cx = region.center().x;
                    let mut y = region.top() + 60.0;
                    icons.draw_centered(
                        &ep,
                        "bell",
                        Pos2::new(cx, y + 24.0),
                        48.0,
                        theme::rgba(173, 198, 255, 38),
                    );
                    y += 48.0 + 12.0;
                    let color = theme::rgba(218, 226, 253, 128);
                    let g = layout_sp(
                        &ep,
                        "No reminders yet",
                        14.0,
                        theme::regular(),
                        color,
                        0.0,
                        Some(21.0),
                        scroll_w,
                        1,
                    );
                    let gh = g.size().y;
                    ep.galley(Pos2::new(cx - g.size().x / 2.0, y), g, color);
                    y += gh;
                    let g2 = layout_sp(
                        &ep,
                        "Click \"+ New Reminder\" to get started",
                        13.0,
                        theme::regular(),
                        color,
                        0.0,
                        Some(19.5),
                        scroll_w,
                        1,
                    );
                    ep.galley(Pos2::new(cx - g2.size().x / 2.0, y), g2, color);
                }
                return;
            }

            let ptr = ctx.pointer_hover_pos();
            let card_w = (scroll_w - 48.0).max(200.0);
            let content_w = (card_w - 50.0).max(100.0);
            let text_avail = (content_w - 56.0 - 24.0 - 145.0 - 24.0).max(120.0);

            for r in &sorted {
                let is_disabled = !r.enabled;
                let title_text = r.config.message.clone();
                let title_g = layout_sp(
                    &p,
                    &title_text,
                    16.0,
                    theme::bold(),
                    Color32::from_rgb(0xDE, 0xE5, 0xFF),
                    0.0,
                    Some(28.0),
                    (text_avail - 30.0).max(60.0),
                    usize::MAX,
                );
                let title_h = title_g.size().y.max(28.0);
                let desc_text = description_label(r);
                let desc_g = layout_sp(
                    &p,
                    &desc_text,
                    14.0,
                    theme::regular(),
                    TEXT_SUB,
                    0.0,
                    Some(21.0),
                    text_avail.min(512.0),
                    2,
                );
                let desc_h = desc_g.size().y.max(21.0);
                let text_col_h = title_h + 4.0 + desc_h + 9.0 + 18.0;
                let content_h = 56.0_f32.max(text_col_h);
                let card_h = 50.0 + content_h;

                let (alloc_rect, _) =
                    ui.allocate_exact_size(Vec2::new(scroll_w, card_h + 16.0), Sense::hover());
                let card = Rect::from_min_size(
                    Pos2::new(alloc_rect.left() + 24.0, alloc_rect.top()),
                    Vec2::new(card_w, card_h),
                );
                let in_view = region.contains(card.center()) && region.intersects(card);
                let card_hover = enabled
                    && in_view
                    && ptr.map(|q| card.contains(q) && region.contains(q)).unwrap_or(false);

                let base = ui.painter().clone();
                let mut cp = base.clone();
                if is_disabled {
                    cp.multiply_opacity(0.4);
                }
                if !is_disabled {
                    let (sy, blur, alpha) = if card_hover {
                        (12.0, 40.0, 128u8)
                    } else {
                        (8.0, 32.0, 102u8)
                    };
                    theme::box_shadow(
                        &cp,
                        card,
                        16.0,
                        Vec2::new(0.0, sy),
                        blur,
                        0.0,
                        theme::rgba(0, 0, 0, alpha),
                    );
                }
                let bg = if is_disabled {
                    theme::rgba(120, 136, 170, 52)
                } else {
                    Color32::from_rgb(0x0C, 0x18, 0x31)
                };
                let border = if is_disabled {
                    Color32::from_rgb(0x26, 0x2C, 0x3B)
                } else if card_hover {
                    theme::rgba(173, 198, 255, 64)
                } else {
                    DIVIDER
                };
                cp.rect_filled(card, theme::cr(16.0), bg);
                cp.rect_stroke(
                    card,
                    theme::cr(16.0),
                    Stroke::new(1.0, border),
                    egui::StrokeKind::Inside,
                );

                let crect = card.shrink(25.0);
                // Icon tile
                let tile = Rect::from_min_size(
                    Pos2::new(crect.left(), crect.top() + (content_h - 56.0) / 2.0),
                    Vec2::splat(56.0),
                );
                let tile_bg = if is_disabled {
                    theme::rgba(255, 255, 255, 26)
                } else {
                    theme::rgba(53, 130, 207, 31)
                };
                cp.rect_filled(tile, theme::cr(16.0), tile_bg);
                let icon_name = icons::resolve_icon_id(&r.config.icon).unwrap_or("bell");
                let icon_tint = if is_disabled { TEXT_SUB2 } else { ACCENT };
                icons.draw_centered(&cp, icon_name, tile.center(), 24.0, icon_tint);

                // Text column
                let text_x = tile.right() + 24.0;
                cp.galley(
                    Pos2::new(text_x, crect.top()),
                    title_g.clone(),
                    Color32::from_rgb(0xDE, 0xE5, 0xFF),
                );
                let repeat_icon = if is_repeat_once(r) { "repeat_one" } else { "repeat" };
                let rep_x = (text_x + title_g.size().x + 12.0).min(text_x + text_avail - 18.0);
                let rep_slot = Rect::from_min_size(
                    Pos2::new(rep_x, crect.top() + 5.0),
                    Vec2::splat(18.0),
                );
                if enabled {
                    let rr = interactive(ui, rep_slot, ("repeat_slot", &r.id), Sense::hover());
                    let _ = rr.on_hover_text(if is_repeat_once(r) {
                        "Chỉ chạy 1 lần"
                    } else {
                        "Lặp lại"
                    });
                }
                icons.draw(&cp, repeat_icon, rep_slot, TEXT_SUB);

                cp.galley(
                    Pos2::new(text_x, crect.top() + title_h + 4.0),
                    desc_g,
                    TEXT_SUB,
                );

                let next_top = crect.top() + title_h + 4.0 + desc_h + 9.0;
                let next_color = if is_disabled { TEXT_SUB } else { NEXT_BLUE };
                let next_icon = if is_disabled { "paused" } else { "clock" };
                let next_slot = Rect::from_min_size(
                    Pos2::new(text_x, next_top),
                    Vec2::splat(18.0),
                );
                icons.draw(&cp, next_icon, next_slot, next_color);
                let next_label = if is_disabled {
                    "PAUSED".to_string()
                } else {
                    schedule_label(r).to_uppercase()
                };
                let next_g = layout_sp(
                    &cp,
                    &next_label,
                    13.0,
                    theme::bold(),
                    next_color,
                    0.4,
                    Some(13.0),
                    (text_avail - 26.0).max(60.0),
                    1,
                );
                let next_g_h = next_g.size().y;
                cp.galley(
                    Pos2::new(text_x + 18.0 + 8.0, next_top + 9.0 - next_g_h / 2.0),
                    next_g,
                    next_color,
                );

                // Interactions: card first, controls after so controls sit on top.
                let card_resp = interactive(ui, card, ("rem_card", &r.id), Sense::click());
                let controls_rect = Rect::from_min_max(
                    Pos2::new(crect.right() - 145.0, card.top() + 8.0),
                    Pos2::new(crect.right(), card.bottom() - 8.0),
                );
                if card_hover {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                let on_controls = ptr
                    .map(|q| controls_rect.contains(q))
                    .unwrap_or(false);

                // Actions row
                let toggle_rect = Rect::from_min_size(
                    Pos2::new(crect.right() - 145.0, crect.top() + (content_h - 24.0) / 2.0),
                    Vec2::new(44.0, 24.0),
                );
                draw_toggle(&cp, toggle_rect, r.enabled);
                let tr = interactive(ui, toggle_rect, ("rem_toggle", &r.id), Sense::click());
                if enabled && tr.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                if enabled && tr.clicked() {
                    actions.push(Action::ToggleReminder(r.id.clone()));
                }

                let div_x = crect.right() - 145.0 + 44.0 + 8.0;
                cp.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(div_x, crect.top() + (content_h - 32.0) / 2.0),
                        Vec2::new(1.0, 32.0),
                    ),
                    0.0,
                    Color32::from_rgb(0x35, 0x40, 0x58),
                );

                let edit_rect = Rect::from_min_size(
                    Pos2::new(crect.right() - 145.0 + 61.0, crect.top() + (content_h - 42.0) / 2.0),
                    Vec2::splat(42.0),
                );
                let edit_hover = ptr.map(|q| edit_rect.contains(q)).unwrap_or(false) && in_view;
                if edit_hover {
                    cp.rect_filled(edit_rect, theme::cr(12.0), theme::rgba(255, 255, 255, 15));
                }
                icons.draw_centered(
                    &cp,
                    "edit",
                    edit_rect.center(),
                    18.0,
                    if edit_hover { TEXT } else { TEXT_SUB },
                );
                let er = interactive(ui, edit_rect, ("rem_edit", &r.id), Sense::click());
                if enabled && er.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                let er = if enabled { er.on_hover_text("Edit") } else { er };
                if enabled && er.clicked() {
                    actions.push(Action::EditReminder(r.clone()));
                }

                let del_rect = Rect::from_min_size(
                    Pos2::new(crect.right() - 42.0, crect.top() + (content_h - 42.0) / 2.0),
                    Vec2::splat(42.0),
                );
                let del_hover = ptr.map(|q| del_rect.contains(q)).unwrap_or(false) && in_view;
                if del_hover {
                    cp.rect_filled(del_rect, theme::cr(12.0), theme::rgba(255, 180, 171, 20));
                }
                icons.draw_centered(&cp, "delete", del_rect.center(), 18.0, DANGER_SOFT);
                let dr = interactive(ui, del_rect, ("rem_delete", &r.id), Sense::click());
                if enabled && dr.hovered() {
                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                }
                let dr = if enabled { dr.on_hover_text("Delete") } else { dr };
                if enabled && dr.clicked() {
                    actions.push(Action::DeleteReminder(r.id.clone()));
                }

                if enabled && card_resp.clicked() && !on_controls {
                    actions.push(Action::EditReminder(r.clone()));
                }
            }
        });
}

// ═══════════════════════════════════════════════════════════════════════════
// Editor tab
// ═══════════════════════════════════════════════════════════════════════════

const LBL14_H: f32 = 19.0;
const FIELD_GAP: f32 = 22.0;
const TIME_MINI_H: f32 = 44.0;
const INTERVAL_INPUT_ID: &str = "editor_interval_input";

fn paint_content_header(p: &Painter, content: Rect, title: &str, sub: &str) -> f32 {
    let h = CONTENT_HEADER_H;
    let title_color = TEXT;
    text_sp(
        p,
        Pos2::new(content.left() + 32.0, content.top() + 36.0),
        title,
        22.0,
        theme::semibold(),
        title_color,
        -0.55,
        Some(24.2),
        (content.width() - 64.0).max(100.0),
        1,
    );
    text_sp(
        p,
        Pos2::new(content.left() + 32.0, content.top() + 36.0 + 24.2 + 4.0),
        sub,
        13.0,
        theme::regular(),
        TEXT_MUTED,
        0.0,
        Some(17.5),
        (content.width() - 64.0).max(100.0),
        1,
    );
    p.rect_filled(
        Rect::from_min_size(Pos2::new(content.left(), content.top() + h - 1.0), Vec2::new(content.width(), 1.0)),
        0.0,
        DIVIDER,
    );
    h
}

fn panel_bg(p: &Painter, rect: Rect, radius: f32) {
    p.rect_filled(rect, theme::cr(radius), theme::rgba(39, 53, 80, 133));
    // inset 0 1px 0 rgba(255, 255, 255, 0.03)
    let top_line = Rect::from_min_max(
        Pos2::new(rect.left() + radius, rect.top() + 0.5),
        Pos2::new(rect.right() - radius, rect.top() + 1.5),
    );
    p.rect_filled(top_line, 0.0, theme::rgba(255, 255, 255, 8));
}

fn render_editor(
    ui: &mut Ui,
    content: Rect,
    form: &mut EditorForm,
    editing: Option<&Reminder>,
    icons: &IconSet,
    enabled: bool,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx().clone();
    let p = ui.painter().clone();

    if form.dropdown_open && enabled && ctx.input(|i| i.key_pressed(Key::Escape)) {
        form.dropdown_open = false;
    }

    let header_h = paint_content_header(
        &p,
        content,
        if editing.is_some() { "Edit Reminder" } else { "Create New" },
        if editing.is_some() { "Update your reminder" } else { "Schedule a new reminder" },
    );
    let body = Rect::from_min_max(
        Pos2::new(content.left(), content.top() + header_h),
        content.max,
    );

    let right_w = 340.0_f32.min((body.width() * 0.45).max(280.0));
    let right_col = Rect::from_min_max(
        Pos2::new(body.right() - right_w, body.top()),
        body.max,
    );
    let left_col = Rect::from_min_max(
        body.min,
        Pos2::new(right_col.left(), body.bottom()),
    );

    render_editor_left(ui, &p, left_col, form, icons, enabled);
    let trigger = render_editor_right(ui, &p, right_col, form, icons, enabled, actions);
    if form.dropdown_open && enabled {
        if let Some(trigger) = trigger {
            render_repeat_dropdown(&ctx, form, trigger);
        }
    }
}

fn render_editor_left(
    ui: &mut Ui,
    p: &Painter,
    col: Rect,
    form: &mut EditorForm,
    icons: &IconSet,
    enabled: bool,
) {
    if col.width() <= 20.0 || col.height() <= 20.0 {
        return;
    }
    let pad_l = 32.0;
    let pad_r = 24.0;
    let pad_y = 28.0;
    let inner_w = (col.width() - pad_l - pad_r).max(80.0);
    let panel_inner_w = (inner_w - 48.0).max(40.0);

    // Measure the section labels / icon grid so scrolling height is exact.
    let label_g = layout_sp(
        p,
        "THÔNG ĐIỆP NHẮC NHỞ",
        14.0,
        theme::semibold(),
        ACCENT,
        0.35,
        Some(18.9),
        panel_inner_w,
        1,
    );
    let label_h = label_g.size().y;
    let panel1_h = 24.0 + label_h + 16.0 + 160.0 + 24.0;

    let icon_label_g = layout_sp(
        p,
        "BIỂU TƯỢNG",
        14.0,
        theme::semibold(),
        ACCENT,
        0.35,
        Some(18.9),
        panel_inner_w,
        1,
    );
    let icon_label_h = icon_label_g.size().y;
    let cols = 6usize;
    let grid_gap = 6.0;
    let chip_w = ((panel_inner_w - grid_gap * (cols as f32 - 1.0)) / cols as f32).max(20.0);
    let rows = (ICONS.len() + cols - 1) / cols;
    let grid_h = rows as f32 * chip_w + (rows.saturating_sub(1) as f32) * grid_gap;
    let panel2_h = 24.0 + icon_label_h + 16.0 + grid_h + 24.0;
    let total_h = pad_y + panel1_h + 24.0 + panel2_h + pad_y;

    let region = col;
    let ctx = ui.ctx().clone();
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(region)
            .layout(Layout::top_down(Align::Min)),
    );
    ScrollArea::vertical()
        .id_salt("editor_left_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (area, _) = ui.allocate_exact_size(Vec2::new(region.width().max(10.0), total_h), Sense::hover());
            let x0 = area.left() + pad_l;
            let mut y = area.top() + pad_y;

            // ── Message panel ──
            let p1 = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(inner_w, panel1_h));
            panel_bg(ui.painter(), p1, 16.0);
            let lp = ui.painter().clone();
            lp.galley(Pos2::new(x0 + 24.0, y + 24.0), label_g, ACCENT);

            let ta_rect = Rect::from_min_size(
                Pos2::new(x0 + 24.0, y + 24.0 + label_h + 16.0),
                Vec2::new(panel_inner_w, 160.0),
            );
            let ta_focused_prev = ui.memory(|m| m.has_focus(Id::unique("editor_message")));
            let _ = ta_focused_prev;
            let ta_bg = theme::rgba(22, 28, 48, 197);
            ui.painter().rect_filled(ta_rect, theme::cr(12.0), ta_bg);
            let hint = egui::RichText::new("Nhập nội dung nhắc nhở tại đây...")
                .font(FontId::new(16.0, theme::regular()))
                .color(TEXT_SUB);
            // Line-height 24px as in the CSS textarea. The frame carries the
            // 16px padding (TextEdit ignores `margin()` when a frame is set),
            // keeping placeholder, text and caret inside the border.
            let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                let mut job = LayoutJob::simple(
                    text.as_str().to_owned(),
                    FontId::new(16.0, theme::regular()),
                    TEXT,
                    wrap_width,
                );
                job.keep_trailing_whitespace = true;
                for section in &mut job.sections {
                    section.format.line_height = Some(24.0);
                }
                ui.fonts_mut(|f| f.layout_job(job))
            };
            let te = TextEdit::multiline(&mut form.message)
                .id(Id::unique("editor_message"))
                .frame(egui::Frame::NONE.inner_margin(Margin::same(16)))
                .font(FontId::new(16.0, theme::regular()))
                .text_color(TEXT)
                .background_color(Color32::TRANSPARENT)
                .hint_text(hint)
                .desired_width(ta_rect.width())
                .min_size(Vec2::new(ta_rect.width(), 160.0))
                .desired_rows(1)
                .clip_text(true)
                .layouter(&mut layouter);
            let resp = ui.put(ta_rect, te);
            if resp.has_focus() {
                theme::stroke_rect(ui.painter(), ta_rect, 12.0, 1.0, theme::rgba(59, 158, 255, 115));
            }
            y += panel1_h + 24.0;

            // ── Icon panel ──
            let p2 = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(inner_w, panel2_h));
            panel_bg(ui.painter(), p2, 16.0);
            let lp = ui.painter().clone();
            lp.galley(Pos2::new(x0 + 24.0, y + 24.0), icon_label_g, ACCENT);
            let grid_top = y + 24.0 + icon_label_h + 16.0;
            let ptr = ctx.pointer_hover_pos();
            for (i, ic) in ICONS.iter().enumerate() {
                let row = i / cols;
                let col_i = i % cols;
                let chip = Rect::from_min_size(
                    Pos2::new(
                        x0 + 24.0 + col_i as f32 * (chip_w + grid_gap),
                        grid_top + row as f32 * (chip_w + grid_gap),
                    ),
                    Vec2::splat(chip_w),
                );
                let active = form.icon_id == ic.id;
                let hover = enabled && ptr.map(|q| chip.contains(q)).unwrap_or(false);
                let bg = if active {
                    theme::rgba(82, 130, 202, 73)
                } else if hover {
                    theme::rgba(82, 130, 202, 73)
                } else {
                    theme::rgba(53, 130, 207, 31)
                };
                let border = if active {
                    theme::rgba(59, 158, 255, 153)
                } else {
                    theme::rgba(255, 255, 255, 20)
                };
                let cp = ui.painter().clone();
                cp.rect_filled(chip, theme::cr(10.0), bg);
                cp.rect_stroke(
                    chip,
                    theme::cr(10.0),
                    Stroke::new(1.5, border),
                    egui::StrokeKind::Inside,
                );
                let fg = if active { ACCENT } else { TEXT_SUB };
                let content_h = 20.0 + 4.0 + 15.6;
                let top = chip.center().y - content_h / 2.0;
                icons.draw_centered(&cp, ic.id, Pos2::new(chip.center().x, top + 10.0), 20.0, fg);
                let text_upper = ic.label.to_uppercase();
                let tg = layout_sp(
                    &cp,
                    &text_upper,
                    12.0,
                    theme::bold(),
                    fg,
                    -0.3,
                    Some(15.6),
                    (chip_w - 8.0).max(10.0),
                    1,
                );
                cp.galley(
                    Pos2::new(chip.center().x - tg.size().x / 2.0, top + 24.0),
                    tg,
                    fg,
                );
                let r = interactive(ui, chip, ("editor_icon", i), Sense::click());
                cursor_if(&ctx, hover, enabled);
                if enabled && r.clicked() {
                    form.icon_id = ic.id.to_string();
                }
            }
            let _ = y;
        });
}

fn preset_label(minutes: i64) -> String {
    if minutes < 60 {
        format!("{}p", minutes)
    } else {
        format!("{}h", minutes / 60)
    }
}

fn time_input(ui: &mut Ui, rect: Rect, id: Id, value: &mut i64, max: i64) {
    let focused_prev = ui.memory(|m| m.has_focus(id));
    let mut buf = if focused_prev {
        ui.data(|d| d.get_temp::<String>(id))
            .unwrap_or_else(|| format!("{:02}", *value))
    } else {
        format!("{:02}", *value)
    };
    let te = TextEdit::singleline(&mut buf)
        .id(id)
        .frame(egui::Frame::NONE)
        .font(FontId::new(30.0, theme::bold()))
        .text_color(TEXT)
        .background_color(Color32::TRANSPARENT)
        .align(Align2::CENTER_CENTER)
        .desired_width(rect.width())
        .min_size(Vec2::new(rect.width(), rect.height()))
        .char_limit(2);
    let resp = ui.put(rect, te);
    if resp.gained_focus() {
        buf.clear();
        ui.data_mut(|d| d.insert_temp(id, buf.clone()));
    } else if resp.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
    } else if resp.has_focus() {
        if resp.changed() {
            let digits: String = buf.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                *value = 0;
                buf.clear();
            } else {
                let mut trimmed: String = digits.chars().rev().take(2).collect();
                trimmed = trimmed.chars().rev().collect();
                let num = trimmed.parse::<i64>().unwrap_or(0);
                if num <= max {
                    *value = num;
                    buf = trimmed;
                } else {
                    let last = digits
                        .chars()
                        .last()
                        .and_then(|c| c.to_digit(10))
                        .unwrap_or(0) as i64;
                    *value = last;
                    buf = format!("{:02}", last);
                }
            }
        }
        ui.data_mut(|d| d.insert_temp(id, buf.clone()));
    }
}

fn interval_min_input(ui: &mut Ui, rect: Rect, value: &mut i64) {
    let id = Id::unique(INTERVAL_INPUT_ID);
    let focused_prev = ui.memory(|m| m.has_focus(id));
    let mut buf = if focused_prev {
        ui.data(|d| d.get_temp::<String>(id))
            .unwrap_or_else(|| format!("{}", *value))
    } else {
        format!("{}", *value)
    };
    let te = TextEdit::singleline(&mut buf)
        .id(id)
        .frame(egui::Frame::NONE)
        .font(FontId::new(16.0, theme::semibold()))
        .text_color(TEXT)
        .background_color(Color32::TRANSPARENT)
        .align(Align2::CENTER_CENTER)
        .desired_width(rect.width())
        .min_size(Vec2::new(rect.width(), rect.height()))
        .char_limit(5);
    let resp = ui.put(rect, te);
    if resp.gained_focus() {
        buf.clear();
        ui.data_mut(|d| d.insert_temp(id, buf.clone()));
    } else if resp.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
    } else if resp.has_focus() {
        if resp.changed() {
            let digits: String = buf.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                *value = 1;
                buf.clear();
            } else {
                let parsed = digits.parse::<i64>().unwrap_or(1);
                let clamped = parsed.clamp(1, 1440);
                *value = clamped;
                if parsed > 1440 {
                    buf = "1440".to_string();
                } else {
                    buf = digits;
                }
            }
        }
        ui.data_mut(|d| d.insert_temp(id, buf.clone()));
    }
}

fn clear_interval_focus(ui: &Ui) {
    let id = Id::unique(INTERVAL_INPUT_ID);
    ui.data_mut(|d| d.remove::<String>(id));
    ui.memory_mut(|m| m.surrender_focus(id));
}

fn editor_error_height(p: &Painter, msg: &str, wrap_w: f32) -> f32 {
    let g = layout_sp(
        p,
        msg,
        12.0,
        theme::regular(),
        Color32::from_rgb(0xfd, 0xa4, 0xaf),
        0.0,
        Some(16.0),
        wrap_w,
        usize::MAX,
    );
    8.0 + g.size().y
}

fn draw_time_mini_box(
    ui: &mut Ui,
    box_rect: Rect,
    id_base: &str,
    hour: &mut i64,
    minute: &mut i64,
) {
    ui.painter().rect_filled(box_rect, theme::cr(12.0), theme::TIME_BOX_BG);
    let p = ui.painter().clone();
    let colon_w = theme::measure_text(&p, ":", 18.0, theme::bold()).x.max(4.0);
    let total_w = 44.0 * 2.0 + 8.0 + colon_w;
    let x = box_rect.center().x - total_w / 2.0;
    let cy = box_rect.center().y;
    // Optical centering: the font's descender space makes the digits sit a
    // little low when aligned purely by the text galley; nudge them up so the
    // visible glyphs are centered in the rounded box.
    let text_cy = cy - 1.5;
    let hour_rect = Rect::from_center_size(
        Pos2::new(x + 22.0, text_cy),
        Vec2::new(44.0, box_rect.height()),
    );
    let colon_x = x + 44.0 + 4.0;
    let minute_rect = Rect::from_center_size(
        Pos2::new(colon_x + colon_w + 4.0 + 22.0, text_cy),
        Vec2::new(44.0, box_rect.height()),
    );
    time_input(ui, hour_rect, Id::unique((id_base, "h")), hour, 23);
    theme::text_al(
        &p,
        Pos2::new(colon_x + colon_w / 2.0, text_cy),
        ":",
        18.0,
        theme::bold(),
        theme::rgba(173, 198, 255, 153),
        Align2::CENTER_CENTER,
    );
    time_input(ui, minute_rect, Id::unique((id_base, "m")), minute, 59);
}

fn editor_right_content_height(p: &Painter, form: &EditorForm, content_w: f32) -> f32 {
    let mut h = 0.0_f32;
    // Repeat mode dropdown block.
    h += LBL14_H + 10.0 + 44.0;
    h += FIELD_GAP;
    match form.repeat_mode {
        RepeatMode::Repeat => {
            // Interval section.
            h += (LBL14_H + 8.0) + 42.0 + 8.0 + (30.0 * 2.0 + 8.0);
            h += FIELD_GAP;
            // Fixed block: time range + weekdays (gap 18).
            h += (LBL14_H + 10.0) + TIME_MINI_H + 10.0 + TIME_MINI_H;
            if let Some(msg) = form.time_range_error() {
                h += editor_error_height(p, &msg, content_w);
            }
            h += 18.0;
            h += (LBL14_H + 10.0) + 34.0 + 8.0 + 34.0;
            if let Some(msg) = form.weekdays_error() {
                h += editor_error_height(p, &msg, content_w);
            }
        }
        RepeatMode::Once => {
            // Date row.
            h += (LBL14_H + 10.0) + 38.0;
            h += 18.0;
            // Time row.
            h += (LBL14_H + 10.0) + TIME_MINI_H;
            if let Some(msg) = form.once_date_error() {
                h += editor_error_height(p, &msg, content_w);
            }
        }
    }
    h += FIELD_GAP;
    h += 60.0; // duration slider
    h
}

fn render_editor_right(
    ui: &mut Ui,
    _p: &Painter,
    col: Rect,
    form: &mut EditorForm,
    icons: &IconSet,
    enabled: bool,
    actions: &mut Vec<Action>,
) -> Option<Rect> {
    if col.width() <= 20.0 || col.height() <= 20.0 {
        return None;
    }
    let ctx = ui.ctx().clone();
    let panel = Rect::from_min_max(
        Pos2::new(col.left() + 16.0, col.top() + 18.0),
        Pos2::new((col.right() - 18.0).max(col.left() + 17.0), (col.bottom() - 16.0).max(col.top() + 17.0)),
    );
    let inner = panel.shrink(24.0);
    if inner.width() <= 20.0 || inner.height() <= 20.0 {
        return None;
    }
    let ip = ui.painter().clone();
    panel_bg(&ip, panel, 16.0);

    let label_g = layout_sp(
        &ip,
        "THIẾT LẬP THỜI GIAN",
        14.0,
        theme::semibold(),
        ACCENT,
        0.35,
        Some(18.9),
        inner.width(),
        1,
    );
    let label_h = label_g.size().y;
    ip.galley(inner.left_top(), label_g, ACCENT);

    let footer_h = 16.0 + 46.0 + 12.0 + 46.0;
    let scroll_top = inner.top() + label_h + 20.0;
    let footer_top = inner.bottom() - footer_h;
    let scroll_region = Rect::from_min_max(
        Pos2::new(inner.left(), scroll_top),
        Pos2::new(inner.right(), footer_top.max(scroll_top)),
    );
    if scroll_region.height() <= 1.0 {
        return None;
    }
    let content_w = (scroll_region.width() - 16.0).max(80.0);
    let total_h = editor_right_content_height(&ip, form, content_w);
    let mut trigger_out: Option<Rect> = None;

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(scroll_region)
            .layout(Layout::top_down(Align::Min)),
    );
    ScrollArea::vertical()
        .id_salt("editor_right_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (area, _) =
                ui.allocate_exact_size(Vec2::new(scroll_region.width().max(10.0), total_h), Sense::hover());
            let x0 = area.left() + 8.0;
            let mut y = area.top();
            let ptr = ctx.pointer_hover_pos();

            // ── Repeat mode dropdown ──
            let dp = ui.painter().clone();
            y += text_sp(
                &dp,
                Pos2::new(x0, y),
                "Chế độ lặp",
                14.0,
                theme::regular(),
                TEXT_SUB2,
                0.0,
                Some(LBL14_H),
                content_w,
                1,
            )
            .size()
            .y
                + 10.0;
            let trigger = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(content_w, 44.0));
            trigger_out = Some(trigger);
            let t_hover = enabled && ptr.map(|q| trigger.contains(q)).unwrap_or(false);
            dp.rect_filled(trigger, theme::cr(8.0), theme::FIELD_BG);
            let current_label = match form.repeat_mode {
                RepeatMode::Repeat => "Lặp lại theo lịch",
                RepeatMode::Once => "Chỉ chạy 1 lần rồi tắt",
            };
            theme::text_al(
                &dp,
                Pos2::new(trigger.left() + 12.0, trigger.center().y),
                current_label,
                14.0,
                theme::regular(),
                TEXT,
                Align2::LEFT_CENTER,
            );
            chevron_down(
                &dp,
                Pos2::new(trigger.right() - 14.0, trigger.center().y),
                theme::rgba(173, 198, 255, 140),
            );
            let tr = interactive(ui, trigger, "repeat_trigger", Sense::click());
            cursor_if(&ctx, t_hover, enabled);
            if enabled && tr.clicked() {
                form.dropdown_open = !form.dropdown_open;
            }
            y += 44.0 + FIELD_GAP;

            match form.repeat_mode {
                RepeatMode::Repeat => {
                    // ── Interval section ──
                    y += text_sp(
                        &dp,
                        Pos2::new(x0, y),
                        "Lặp lại mỗi (phút)",
                        14.0,
                        theme::regular(),
                        TEXT_SUB2,
                        0.0,
                        Some(LBL14_H),
                        content_w,
                        1,
                    )
                    .size()
                    .y
                        + 8.0;
                    let row = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(content_w, 42.0));
                    dp.rect_filled(row, theme::cr(10.0), Color32::from_rgb(0x1e, 0x2b, 0x49));
                    dp.rect_stroke(
                        row,
                        theme::cr(10.0),
                        Stroke::new(1.0, Color32::from_rgb(0x35, 0x43, 0x67)),
                        egui::StrokeKind::Inside,
                    );
                    let minus_rect = Rect::from_min_size(
                        Pos2::new(row.left() + 4.0, row.center().y - 16.0),
                        Vec2::new(34.0, 32.0),
                    );
                    let plus_rect = Rect::from_min_size(
                        Pos2::new(row.right() - 8.0 - 34.0, row.center().y - 16.0),
                        Vec2::new(34.0, 32.0),
                    );
                    for (i, (r, label)) in [(minus_rect, "−"), (plus_rect, "+")].iter().enumerate() {
                        let hov = enabled && ptr.map(|q| r.contains(q)).unwrap_or(false);
                        dp.rect_filled(*r, theme::cr(8.0), theme::rgba(173, 198, 255, 20));
                        dp.rect_stroke(
                            *r,
                            theme::cr(8.0),
                            Stroke::new(1.0, theme::rgba(173, 198, 255, 38)),
                            egui::StrokeKind::Inside,
                        );
                        theme::text_al(
                            &dp,
                            r.center(),
                            *label,
                            18.0,
                            theme::regular(),
                            ACCENT,
                            Align2::CENTER_CENTER,
                        );
                        let resp = interactive(ui, *r, ("interval_step", i), Sense::click());
                        cursor_if(&ctx, hov, enabled);
                        if enabled && resp.clicked() {
                            clear_interval_focus(ui);
                            if i == 0 {
                                form.interval_min = (form.interval_min - 1).max(1);
                            } else {
                                form.interval_min = (form.interval_min + 1).min(1440);
                            }
                        }
                    }
                    let input_rect = Rect::from_min_max(
                        Pos2::new(minus_rect.right() + 8.0, row.center().y - 18.0),
                        Pos2::new(plus_rect.left() - 8.0, row.center().y + 18.0),
                    );
                    interval_min_input(ui, input_rect, &mut form.interval_min);
                    y += 42.0 + 8.0;

                    // Presets (4 cols, 2 rows).
                    let presets: [i64; 8] = [5, 10, 15, 30, 60, 120, 180, 240];
                    let gap = 8.0;
                    let chip_w = ((content_w - gap * 3.0) / 4.0).max(20.0);
                    for (i, v) in presets.iter().enumerate() {
                        let col_i = i % 4;
                        let row_i = i / 4;
                        let chip = Rect::from_min_size(
                            Pos2::new(x0 + col_i as f32 * (chip_w + gap), y + row_i as f32 * (30.0 + gap)),
                            Vec2::new(chip_w, 30.0),
                        );
                        let active = form.interval_min == *v;
                        let hov = enabled && ptr.map(|q| chip.contains(q)).unwrap_or(false);
                        let bg = if active {
                            theme::rgba(173, 198, 255, 31)
                        } else {
                            theme::rgba(255, 255, 255, 10)
                        };
                        let border = if active {
                            theme::rgba(173, 198, 255, 102)
                        } else {
                            theme::rgba(255, 255, 255, 18)
                        };
                        let color = if active { ACCENT } else { TEXT_SUB2 };
                        dp.rect_filled(chip, theme::cr(8.0), bg);
                        dp.rect_stroke(
                            chip,
                            theme::cr(8.0),
                            Stroke::new(1.0, border),
                            egui::StrokeKind::Inside,
                        );
                        theme::text_al(
                            &dp,
                            chip.center(),
                            preset_label(*v),
                            12.0,
                            theme::semibold(),
                            color,
                            Align2::CENTER_CENTER,
                        );
                        let resp = interactive(ui, chip, ("interval_preset", i), Sense::click());
                        cursor_if(&ctx, hov, enabled);
                        if enabled && resp.clicked() {
                            clear_interval_focus(ui);
                            form.interval_min = *v;
                        }
                    }
                    y += 30.0 * 2.0 + gap + FIELD_GAP;

                    // ── Fixed block: time range ──
                    y += text_sp(
                        &dp,
                        Pos2::new(x0, y),
                        "Khung giờ hoạt động",
                        14.0,
                        theme::regular(),
                        TEXT_SUB2,
                        0.0,
                        Some(LBL14_H),
                        content_w,
                        1,
                    )
                    .size()
                    .y
                        + 10.0;
                    for row_i in 0..2 {
                        let box_w = 170.0_f32.min(content_w);
                        let box_rect = Rect::from_min_size(
                            Pos2::new(x0 + content_w - box_w, y),
                            Vec2::new(box_w, TIME_MINI_H),
                        );
                        theme::text_al(
                            &dp,
                            Pos2::new(x0, box_rect.center().y),
                            if row_i == 0 { "Bắt đầu" } else { "Kết thúc" },
                            13.0,
                            theme::regular(),
                            Color32::from_rgb(0xa7, 0xaf, 0xc8),
                            Align2::LEFT_CENTER,
                        );
                        if row_i == 0 {
                            draw_time_mini_box(
                                ui,
                                box_rect,
                                "editor_start",
                                &mut form.start_hour,
                                &mut form.start_minute,
                            );
                        } else {
                            draw_time_mini_box(
                                ui,
                                box_rect,
                                "editor_end",
                                &mut form.end_hour,
                                &mut form.end_minute,
                            );
                        }
                        y += TIME_MINI_H + 10.0;
                    }
                    y -= 10.0;
                    if let Some(msg) = form.time_range_error() {
                        let eh = editor_error_height(&dp, &msg, content_w);
                        let eg = layout_sp(
                            &dp,
                            &msg,
                            12.0,
                            theme::regular(),
                            Color32::from_rgb(0xfd, 0xa4, 0xaf),
                            0.0,
                            Some(16.0),
                            content_w,
                            usize::MAX,
                        );
                        dp.galley(Pos2::new(x0, y + 8.0), eg, Color32::from_rgb(0xfd, 0xa4, 0xaf));
                        y += eh;
                    }
                    y += 18.0;

                    // ── Weekdays ──
                    y += text_sp(
                        &dp,
                        Pos2::new(x0, y),
                        "Thứ trong tuần",
                        14.0,
                        theme::regular(),
                        TEXT_SUB2,
                        0.0,
                        Some(LBL14_H),
                        content_w,
                        1,
                    )
                    .size()
                    .y
                        + 10.0;
                    let weekdays: [(i64, &str); 7] = [
                        (1, "T2"),
                        (2, "T3"),
                        (3, "T4"),
                        (4, "T5"),
                        (5, "T6"),
                        (6, "T7"),
                        (0, "CN"),
                    ];
                    let gap = 8.0;
                    let chip_w = ((content_w - gap * 3.0) / 4.0).max(20.0);
                    for (i, (val, label)) in weekdays.iter().enumerate() {
                        let col_i = i % 4;
                        let row_i = i / 4;
                        let chip = Rect::from_min_size(
                            Pos2::new(x0 + col_i as f32 * (chip_w + gap), y + row_i as f32 * (34.0 + gap)),
                            Vec2::new(chip_w, 34.0),
                        );
                        let active = form.weekdays.contains(val);
                        let hov = enabled && ptr.map(|q| chip.contains(q)).unwrap_or(false);
                        let bg = if active {
                            theme::rgba(173, 198, 255, 31)
                        } else {
                            theme::rgba(255, 255, 255, 8)
                        };
                        let border = if active {
                            theme::rgba(173, 198, 255, 102)
                        } else {
                            theme::rgba(255, 255, 255, 26)
                        };
                        let color = if active { ACCENT } else { TEXT_SUB2 };
                        dp.rect_filled(chip, theme::cr(8.0), bg);
                        dp.rect_stroke(
                            chip,
                            theme::cr(8.0),
                            Stroke::new(1.0, border),
                            egui::StrokeKind::Inside,
                        );
                        theme::text_al(
                            &dp,
                            chip.center(),
                            *label,
                            12.0,
                            theme::bold(),
                            color,
                            Align2::CENTER_CENTER,
                        );
                        let resp = interactive(ui, chip, ("weekday_chip", i), Sense::click());
                        cursor_if(&ctx, hov, enabled);
                        if enabled && resp.clicked() {
                            form.toggle_weekday(*val);
                        }
                    }
                    y += 34.0 + gap + 34.0;
                    if let Some(msg) = form.weekdays_error() {
                        let eh = editor_error_height(&dp, &msg, content_w);
                        let eg = layout_sp(
                            &dp,
                            &msg,
                            12.0,
                            theme::regular(),
                            Color32::from_rgb(0xfd, 0xa4, 0xaf),
                            0.0,
                            Some(16.0),
                            content_w,
                            usize::MAX,
                        );
                        dp.galley(Pos2::new(x0, y + 8.0), eg, Color32::from_rgb(0xfd, 0xa4, 0xaf));
                        y += eh;
                    }
                }
                RepeatMode::Once => {
                    // ── Date row ──
                    y += text_sp(
                        &dp,
                        Pos2::new(x0, y),
                        "Ngày chạy",
                        14.0,
                        theme::regular(),
                        TEXT_SUB2,
                        0.0,
                        Some(LBL14_H),
                        content_w,
                        1,
                    )
                    .size()
                    .y
                        + 10.0;
                    let today_text = "Hôm nay";
                    let today_w = theme::measure_text(&dp, today_text, 12.0, theme::bold()).x + 24.0 + 2.0;
                    let date_w = (content_w - 8.0 - today_w).max(60.0);
                    let date_rect = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(date_w, 38.0));
                    let today_rect = Rect::from_min_size(
                        Pos2::new(date_rect.right() + 8.0, y),
                        Vec2::new(today_w, 38.0),
                    );
                    let date_id = Id::unique("editor_once_date");
                    let date_focused_prev = ui.memory(|m| m.has_focus(date_id));
                    dp.rect_filled(date_rect, theme::cr(10.0), theme::TIME_BOX_BG);
                    let date_border = if date_focused_prev {
                        theme::rgba(173, 198, 255, 122)
                    } else {
                        theme::rgba(173, 198, 255, 51)
                    };
                    dp.rect_stroke(
                        date_rect,
                        theme::cr(10.0),
                        Stroke::new(1.0, date_border),
                        egui::StrokeKind::Inside,
                    );
                    let date_te = TextEdit::singleline(&mut form.once_date)
                        .id(date_id)
                        .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(10, 9)))
                        .font(FontId::new(13.0, theme::regular()))
                        .text_color(TEXT)
                        .background_color(Color32::TRANSPARENT)
                        .align(Align2::LEFT_CENTER)
                        .desired_width(date_rect.width())
                        .min_size(date_rect.size());
                    let date_resp = ui.put(date_rect, date_te);
                    if date_resp.has_focus() {
                        let fp = ui.painter().clone();
                        fp.rect_stroke(
                            date_rect.expand(2.0),
                            theme::cr(12.0),
                            Stroke::new(2.0, theme::rgba(173, 198, 255, 41)),
                            egui::StrokeKind::Inside,
                        );
                        fp.rect_stroke(
                            date_rect,
                            theme::cr(10.0),
                            Stroke::new(1.0, theme::rgba(173, 198, 255, 122)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let today_hover = enabled && ptr.map(|q| today_rect.contains(q)).unwrap_or(false);
                    dp.rect_filled(today_rect, theme::cr(10.0), theme::rgba(173, 198, 255, 20));
                    dp.rect_stroke(
                        today_rect,
                        theme::cr(10.0),
                        Stroke::new(1.0, theme::rgba(173, 198, 255, 64)),
                        egui::StrokeKind::Inside,
                    );
                    theme::text_al(
                        &dp,
                        today_rect.center(),
                        today_text,
                        12.0,
                        theme::bold(),
                        ACCENT,
                        Align2::CENTER_CENTER,
                    );
                    let today_resp = interactive(ui, today_rect, "once_today", Sense::click());
                    cursor_if(&ctx, today_hover, enabled);
                    if enabled && today_resp.clicked() {
                        form.set_once_date_today();
                    }
                    y += 38.0 + 18.0;

                    // ── Time row ──
                    y += text_sp(
                        &dp,
                        Pos2::new(x0, y),
                        "Thời gian nhắc nhở",
                        14.0,
                        theme::regular(),
                        TEXT_SUB2,
                        0.0,
                        Some(LBL14_H),
                        content_w,
                        1,
                    )
                    .size()
                    .y
                        + 10.0;
                    let time_box = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(content_w, TIME_MINI_H));
                    draw_time_mini_box(
                        ui,
                        time_box,
                        "editor_once_time",
                        &mut form.start_hour,
                        &mut form.start_minute,
                    );
                    y += TIME_MINI_H;
                    if let Some(msg) = form.once_date_error() {
                        let eh = editor_error_height(&dp, &msg, content_w);
                        let eg = layout_sp(
                            &dp,
                            &msg,
                            12.0,
                            theme::regular(),
                            Color32::from_rgb(0xfd, 0xa4, 0xaf),
                            0.0,
                            Some(16.0),
                            content_w,
                            usize::MAX,
                        );
                        dp.galley(Pos2::new(x0, y + 8.0), eg, Color32::from_rgb(0xfd, 0xa4, 0xaf));
                        y += eh;
                    }
                }
            }
            y += FIELD_GAP;

            // ── Display duration slider ──
            y += 2.0;
            theme::text_al(
                &dp,
                Pos2::new(x0, y),
                "Thời gian tồn tại",
                14.0,
                theme::regular(),
                TEXT_SUB2,
                Align2::LEFT_TOP,
            );
            theme::text_al(
                &dp,
                Pos2::new(x0 + content_w, y),
                format!("{} Phút", form.display_min),
                14.0,
                theme::bold(),
                ACCENT,
                Align2::RIGHT_TOP,
            );
            y += LBL14_H + 10.0;
            let track = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(content_w, 4.0));
            dp.rect_filled(track, theme::cr(12.0), Color32::from_rgb(0x2d, 0x34, 0x49));
            let pct = (form.display_min as f32 / 60.0).clamp(0.0, 1.0);
            let fill_w = content_w * pct;
            if fill_w > 0.5 {
                dp.rect_filled(
                    Rect::from_min_size(track.min, Vec2::new(fill_w, 4.0)),
                    theme::cr(12.0),
                    ACCENT,
                );
            }
            let thumb_pos = Pos2::new(x0 + fill_w, track.center().y);
            dp.circle_filled(thumb_pos, 7.0, Color32::from_rgb(0xab, 0xc8, 0xff));
            let slider_hit = Rect::from_min_max(
                Pos2::new(x0, track.top() - 12.0),
                Pos2::new(x0 + content_w, track.bottom() + 12.0),
            );
            let sr = interactive(ui, slider_hit, "duration_slider", Sense::click_and_drag());
            if enabled && sr.hovered() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if enabled && (sr.dragged() || sr.clicked()) {
                if let Some(pos) = sr.interact_pointer_pos() {
                    let frac = ((pos.x - x0) / content_w).clamp(0.0, 1.0);
                    form.display_min = (1.0 + frac * 59.0).round().clamp(1.0, 60.0) as i64;
                }
            }
            y += 4.0 + 12.0;
            let tick_color = theme::rgba(194, 198, 214, 115);
            for (label, align) in [("1M", 0u8), ("30M", 1u8), ("60M", 2u8)] {
                let g = layout_sp(
                    &dp,
                    label,
                    10.0,
                    theme::regular(),
                    tick_color,
                    -0.2,
                    Some(13.3),
                    60.0,
                    1,
                );
                let gx = match align {
                    0 => x0,
                    1 => x0 + content_w / 2.0 - g.size().x / 2.0,
                    _ => x0 + content_w - g.size().x,
                };
                dp.galley(Pos2::new(gx, y), g, tick_color);
            }
            let _ = y;
        });

    // ── Footer buttons (outside scroll) ──
    let fp = ui.painter().clone();
    let footer_left = inner.left();
    let footer_w = inner.width();
    let preview_rect = Rect::from_min_size(Pos2::new(footer_left, footer_top + 16.0), Vec2::new(footer_w, 46.0));
    let save_rect = Rect::from_min_size(
        Pos2::new(footer_left, preview_rect.bottom() + 12.0),
        Vec2::new(footer_w, 46.0),
    );
    let ptr = ctx.pointer_hover_pos();

    // Preview
    {
        let hov = enabled && ptr.map(|q| preview_rect.contains(q)).unwrap_or(false);
        let pp = fp.clone();
        let bg = if hov {
            Color32::from_rgba_unmultiplied(0x2f, 0x3f, 0x6e, 201)
        } else {
            Color32::from_rgb(0x1f, 0x2f, 0x53)
        };
        pp.rect_filled(preview_rect, theme::cr(8.0), bg);
        pp.rect_stroke(
            preview_rect,
            theme::cr(8.0),
            Stroke::new(1.0, Color32::from_rgb(0x3e, 0x44, 0x52)),
            egui::StrokeKind::Inside,
        );
        let label = "Xem trước";
        let lw = theme::measure_text(&pp, label, 14.0, theme::semibold()).x;
        let total_w = 13.0 + 7.0 + lw;
        let sx = preview_rect.center().x - total_w / 2.0;
        icons.draw_centered(&pp, "eye", Pos2::new(sx + 6.5, preview_rect.center().y), 13.0, TEXT);
        theme::text_al(
            &pp,
            Pos2::new(sx + 13.0 + 7.0, preview_rect.center().y),
            label,
            14.0,
            theme::semibold(),
            TEXT,
            Align2::LEFT_CENTER,
        );
        let r = interactive(ui, preview_rect, "editor_preview", Sense::click());
        cursor_if(&ctx, hov, enabled);
        if enabled && r.clicked() {
            actions.push(Action::PreviewPopup(form.preview_config()));
        }
    }

    // Save
    {
        let can_save = form.can_save();
        let hov = enabled && can_save && ptr.map(|q| save_rect.contains(q)).unwrap_or(false);
        let mut sp = fp.clone();
        if !can_save {
            sp.multiply_opacity(0.6);
        } else if hov {
            sp.multiply_opacity(0.8);
        }
        theme::glow(&sp, save_rect, 8.0, 16.0, theme::rgba(77, 142, 255, 64));
        theme::linear_gradient(
            &sp,
            "save_btn_bg",
            save_rect,
            8.0,
            104.36,
            &[(0.0, ACCENT), (1.0, ACCENT_BLUE)],
        );
        let label = "Lưu lại";
        let lw = theme::measure_text(&sp, label, 14.0, theme::bold()).x;
        let total_w = 13.0 + 7.0 + lw;
        let sx = save_rect.center().x - total_w / 2.0;
        icons.draw_centered(
            &sp,
            "save",
            Pos2::new(sx + 6.5, save_rect.center().y),
            13.0,
            Color32::from_rgb(0x00, 0x2e, 0x6a),
        );
        theme::text_al(
            &sp,
            Pos2::new(sx + 13.0 + 7.0, save_rect.center().y),
            label,
            14.0,
            theme::bold(),
            Color32::from_rgb(0x00, 0x2e, 0x6a),
            Align2::LEFT_CENTER,
        );
        let r = interactive(ui, save_rect, "editor_save", Sense::click());
        cursor_if(&ctx, hov, enabled);
        if enabled && can_save && r.clicked() {
            actions.push(Action::SaveReminder);
        }
    }

    trigger_out
}

fn render_repeat_dropdown(ctx: &Context, form: &mut EditorForm, trigger: Rect) {
    let screen = ctx.content_rect();
    let menu_w = trigger.width().max(120.0);
    let menu_h = 6.0 + 34.0 * 2.0 + 6.0;
    let menu_rect = Rect::from_min_size(
        Pos2::new(trigger.left(), trigger.bottom() + 6.0),
        Vec2::new(menu_w, menu_h),
    );
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    let options = [
        (RepeatMode::Repeat, "Lặp lại theo lịch"),
        (RepeatMode::Once, "Chỉ chạy 1 lần rồi tắt"),
    ];
    let area = egui::Area::new(Id::unique("repeat_dropdown_area"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false);
    area.show(ctx, |ui| {
        let (full, backdrop) = ui.allocate_exact_size(screen.size(), Sense::click());
        let _ = full;
        let ptr = ctx.pointer_hover_pos();
        if backdrop.clicked() && !ptr.map(|q| menu_rect.contains(q)).unwrap_or(false) {
            close = true;
        }
        let p = ui.painter().clone();
        theme::box_shadow(&p, menu_rect, 8.0, Vec2::new(0.0, 8.0), 24.0, 0.0, theme::rgba(0, 0, 0, 90));
        p.rect_filled(menu_rect, theme::cr(8.0), theme::DROPDOWN_BG);
        for (i, (mode, label)) in options.iter().enumerate() {
            let opt_rect = Rect::from_min_size(
                Pos2::new(menu_rect.left() + 6.0, menu_rect.top() + 6.0 + i as f32 * 34.0),
                Vec2::new(menu_w - 12.0, 34.0),
            );
            let active = form.repeat_mode == *mode;
            let hov = ptr.map(|q| opt_rect.contains(q)).unwrap_or(false);
            let bg = if active {
                theme::rgba(173, 198, 255, 36)
            } else if hov {
                theme::rgba(106, 126, 160, 35)
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                p.rect_filled(opt_rect, theme::cr(6.0), bg);
            }
            let color = if active {
                ACCENT
            } else if hov {
                TEXT
            } else {
                TEXT_SUB2
            };
            theme::text_al(
                &p,
                Pos2::new(opt_rect.left() + 10.0, opt_rect.center().y),
                *label,
                13.0,
                theme::regular(),
                color,
                Align2::LEFT_CENTER,
            );
            let r = ui.interact(opt_rect, Id::unique(("repeat_opt", i)), Sense::click());
            if hov {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if r.clicked() {
                form.repeat_mode = *mode;
                close = true;
            }
        }
        if close {
            form.dropdown_open = false;
        }
    });
}

// ═══════════════════════════════════════════════════════════════════════════
// Settings tab
// ═══════════════════════════════════════════════════════════════════════════

const SETTING_TITLE_H: f32 = 19.0;
const SETTING_DESC_H: f32 = 17.5;

fn setting_desc_height(p: &Painter, desc: &str, w: f32) -> f32 {
    layout_sp(
        p,
        desc,
        13.0,
        theme::regular(),
        TEXT_MUTED,
        0.0,
        Some(SETTING_DESC_H),
        w,
        usize::MAX,
    )
    .size()
    .y
}

fn setting_info_height(p: &Painter, desc: &str, w: f32) -> f32 {
    SETTING_TITLE_H + 3.0 + setting_desc_height(p, desc, w)
}

fn draw_setting_info(p: &Painter, x: f32, y: f32, w: f32, title: &str, desc: &str) -> f32 {
    let tg = layout_sp(
        p,
        title,
        14.0,
        theme::semibold(),
        TEXT,
        0.0,
        Some(SETTING_TITLE_H),
        w,
        usize::MAX,
    );
    let th = tg.size().y;
    p.galley(Pos2::new(x, y), tg, TEXT);
    let dg = layout_sp(
        p,
        desc,
        13.0,
        theme::regular(),
        TEXT_MUTED,
        0.0,
        Some(SETTING_DESC_H),
        w,
        usize::MAX,
    );
    let dh = dg.size().y;
    p.galley(Pos2::new(x, y + th + 3.0), dg, TEXT_MUTED);
    th + 3.0 + dh
}

fn draw_primary_button(ui: &Ui, rect: Rect, label: &str, enabled: bool, salt: impl Hash + std::fmt::Debug) -> bool {
    let ctx = ui.ctx();
    let p = ui.painter().clone();
    let hov = enabled && ctx.pointer_hover_pos().map(|q| rect.contains(q)).unwrap_or(false);
    let mut bp = p.clone();
    if hov {
        bp.multiply_opacity(0.8);
    }
    theme::glow(&bp, rect, 8.0, 16.0, theme::rgba(77, 142, 255, 64));
    theme::linear_gradient(
        &bp,
        "primary_btn_bg",
        rect,
        8.0,
        104.36,
        &[(0.0, ACCENT), (1.0, ACCENT_BLUE)],
    );
    theme::text_al(
        &bp,
        rect.center(),
        label,
        14.0,
        theme::semibold(),
        Color32::from_rgb(0x00, 0x2e, 0x6a),
        Align2::CENTER_CENTER,
    );
    let r = interactive(ui, rect, salt, Sense::click());
    cursor_if(ctx, hov, enabled);
    enabled && r.clicked()
}

fn draw_secondary_button(ui: &Ui, rect: Rect, label: &str, enabled: bool, salt: impl Hash + std::fmt::Debug) -> bool {
    let ctx = ui.ctx();
    let p = ui.painter().clone();
    let hov = enabled && ctx.pointer_hover_pos().map(|q| rect.contains(q)).unwrap_or(false);
    let bg = if hov {
        Color32::from_rgba_unmultiplied(0x2f, 0x3f, 0x6e, 201)
    } else {
        Color32::from_rgb(0x1f, 0x2f, 0x53)
    };
    p.rect_filled(rect, theme::cr(8.0), bg);
    p.rect_stroke(
        rect,
        theme::cr(8.0),
        Stroke::new(1.0, Color32::from_rgb(0x3e, 0x44, 0x52)),
        egui::StrokeKind::Inside,
    );
    theme::text_al(
        &p,
        rect.center(),
        label,
        14.0,
        theme::semibold(),
        TEXT,
        Align2::CENTER_CENTER,
    );
    let r = interactive(ui, rect, salt, Sense::click());
    cursor_if(ctx, hov, enabled);
    enabled && r.clicked()
}

/// Destructive action drawn as a red outline instead of a solid fill, for
/// wide buttons where a solid red bar would dominate the page. `icon` is an
/// `IconSet` name drawn before the label.
fn draw_danger_outline_button(
    ui: &Ui,
    rect: Rect,
    label: &str,
    icons: &IconSet,
    icon: &str,
    enabled: bool,
    salt: impl Hash + std::fmt::Debug,
) -> bool {
    let ctx = ui.ctx();
    let p = ui.painter().clone();
    let hov = enabled && ctx.pointer_hover_pos().map(|q| rect.contains(q)).unwrap_or(false);
    let fill = if hov {
        Color32::from_rgba_unmultiplied(0xec, 0x5a, 0x4a, 50)
    } else {
        Color32::from_rgba_unmultiplied(0xec, 0x5a, 0x4a, 24)
    };
    p.rect_filled(rect, theme::cr(8.0), fill);
    let edge: u8 = if hov { 200 } else { 150 };
    p.rect_stroke(
        rect,
        theme::cr(8.0),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(0xec, 0x5a, 0x4a, edge)),
        egui::StrokeKind::Inside,
    );
    let red = Color32::from_rgb(0xf2, 0x9b, 0x91);
    let tw = theme::measure_text(&p, label, 14.0, theme::semibold()).x;
    let iw = 13.0 + 7.0;
    let sx = rect.center().x - (iw + tw) / 2.0;
    icons.draw_centered(&p, icon, Pos2::new(sx + 6.5, rect.center().y), 13.0, red);
    theme::text_al(
        &p,
        Pos2::new(sx + iw, rect.center().y),
        label,
        14.0,
        theme::semibold(),
        red,
        Align2::LEFT_CENTER,
    );
    let r = interactive(ui, rect, salt, Sense::click());
    cursor_if(ctx, hov, enabled);
    enabled && r.clicked()
}

/// Solid destructive button for the one place where the destructive action
/// is the point of the control: confirming it in a dialog.
fn draw_danger_button(
    ui: &Ui,
    rect: Rect,
    label: &str,
    salt: impl Hash + std::fmt::Debug,
) -> bool {
    let ctx = ui.ctx();
    let p = ui.painter().clone();
    let hov = ctx.pointer_hover_pos().map(|q| rect.contains(q)).unwrap_or(false);
    let bg = if hov {
        Color32::from_rgb(0xfd, 0x2d, 0x2d)
    } else {
        Color32::from_rgba_unmultiplied(0xec, 0x5a, 0x4a, 0xef)
    };
    p.rect_filled(rect, theme::cr(10.0), bg);
    theme::text_al(
        &p,
        rect.center(),
        label,
        14.0,
        theme::semibold(),
        Color32::from_rgb(0xf0, 0xf0, 0xf0),
        Align2::CENTER_CENTER,
    );
    let r = interactive(ui, rect, salt, Sense::click());
    cursor_if(ctx, hov, true);
    r.clicked()
}

fn draw_setting_row_bg(p: &Painter, row: Rect) {
    p.rect_filled(row, theme::cr(16.0), theme::rgba(255, 255, 255, 8));
    p.rect_stroke(
        row,
        theme::cr(16.0),
        Stroke::new(1.0, theme::rgba(255, 255, 255, 18)),
        egui::StrokeKind::Inside,
    );
}

fn render_settings(
    ui: &mut Ui,
    content: Rect,
    settings: &AppSettings,
    cache_message: &str,
    icons: &IconSet,
    tray_available: bool,
    enabled: bool,
    actions: &mut Vec<Action>,
) {
    let p = ui.painter().clone();
    let header_h = paint_content_header(&p, content, "Settings", "Customize your experience");
    let body = Rect::from_min_max(
        Pos2::new(content.left(), content.top() + header_h),
        content.max,
    );
    if body.height() <= 10.0 || body.width() <= 10.0 {
        return;
    }

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(body)
            .layout(Layout::top_down(Align::Min)),
    );
    ScrollArea::vertical()
        .id_salt("settings_scroll")
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let total_w = body.width();
            let pad_x = 28.0;
            let row_w = (total_w - pad_x * 2.0).max(100.0);
            let inner_w = (row_w - 36.0).max(60.0);

            let section_label = |ui: &mut Ui, label: &str| {
                let g = layout_sp(
                    ui.painter(),
                    &label.to_uppercase(),
                    10.5,
                    theme::bold(),
                    TEXT_MUTED,
                    0.84,
                    Some(14.0),
                    total_w - pad_x * 2.0,
                    1,
                );
                let h = 16.0 + g.size().y + 6.0;
                let (area, _) = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
                let lp = ui.painter().clone();
                lp.galley(Pos2::new(area.left() + pad_x, area.top() + 16.0), g, TEXT_MUTED);
            };
            let list_top_pad = |ui: &mut Ui| {
                let _ = ui.allocate_exact_size(Vec2::new(total_w, 12.0), Sense::hover());
            };
            let list_gap = |ui: &mut Ui, h: f32| {
                let _ = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
            };

            // ── Hệ thống ──
            section_label(ui, "Hệ thống");
            list_top_pad(ui);
            let (run_title, desc_run) = if cfg!(windows) {
                ("Chạy khi khởi động Windows", "Tự động mở khi bật máy tính")
            } else {
                ("Chạy khi đăng nhập", "Tự động mở khi đăng nhập vào máy tính")
            };
            let desc_min = if tray_available {
                "Ẩn cửa sổ khi khởi động, chạy dưới tray"
            } else {
                // Nothing to bring the window back from, so the setting
                // would have no effect.
                "Cần khay hệ thống (desktop này không có tray)"
            };
            let info_h = SETTING_TITLE_H + 3.0 + SETTING_DESC_H;
            let toggle_row_h = 16.0 + info_h + 16.0;
            for (i, (title, desc, value, salt, action_kind)) in [
                (
                    run_title,
                    desc_run,
                    settings.run_on_startup,
                    "setting_run",
                    0u8,
                ),
                (
                    "Khởi động thu nhỏ",
                    desc_min,
                    settings.start_minimized,
                    "setting_min",
                    1u8,
                ),
            ]
            .iter()
            .enumerate()
            {
                let _ = i;
                let (area, _) =
                    ui.allocate_exact_size(Vec2::new(total_w, toggle_row_h), Sense::hover());
                let row = Rect::from_min_size(
                    Pos2::new(area.left() + pad_x, area.top()),
                    Vec2::new(row_w, toggle_row_h),
                );
                let rp = ui.painter().clone();
                draw_setting_row_bg(&rp, row);
                draw_setting_info(&rp, row.left() + 18.0, row.top() + 16.0, inner_w - 60.0, title, desc);
                let tr = Rect::from_min_size(
                    Pos2::new(row.right() - 18.0 - 44.0, row.center().y - 12.0),
                    Vec2::new(44.0, 24.0),
                );
                // Row 1 ("start minimized") needs a tray to hide into.
                let row_enabled = enabled && (*action_kind == 0 || tray_available);
                if toggle_widget(ui, tr, *value, row_enabled, *salt) {
                    match action_kind {
                        0 => actions.push(Action::SettingRunOnStartup(!*value)),
                        _ => actions.push(Action::SettingStartMinimized(!*value)),
                    }
                }
                if i == 0 {
                    list_gap(ui, 8.0);
                }
            }
            list_gap(ui, 12.0);

            // ── Cập nhật ──
            section_label(ui, "Cập nhật");
            list_top_pad(ui);
            let ver_desc = if cfg!(windows) {
                format!(
                    "{} — Kiểm tra bản portable mới (máy chủ cập nhật được tích hợp sẵn trong bản cài).",
                    updater::app_version()
                )
            } else {
                format!(
                    "{} — Kiểm tra phiên bản mới; cập nhật qua trình quản lý gói hoặc tải bản mới từ trang phát hành.",
                    updater::app_version()
                )
            };
            let ver_info_h = setting_info_height(&p, &ver_desc, inner_w);
            let update_row_h = 16.0 + ver_info_h + 12.0 + 42.0 + 16.0;
            {
                let (area, _) =
                    ui.allocate_exact_size(Vec2::new(total_w, update_row_h), Sense::hover());
                let row = Rect::from_min_size(
                    Pos2::new(area.left() + pad_x, area.top()),
                    Vec2::new(row_w, update_row_h),
                );
                let rp = ui.painter().clone();
                draw_setting_row_bg(&rp, row);
                let used = draw_setting_info(
                    &rp,
                    row.left() + 18.0,
                    row.top() + 16.0,
                    inner_w,
                    "Phiên bản hiện tại",
                    &ver_desc,
                );
                let label = "Kiểm tra cập nhật";
                let bw = theme::measure_text(&rp, label, 14.0, theme::semibold()).x + 36.0;
                let btn = Rect::from_min_size(
                    Pos2::new(row.right() - 18.0 - bw, row.top() + 16.0 + used + 12.0),
                    Vec2::new(bw, 42.0),
                );
                if draw_primary_button(ui, btn, label, enabled, "check_updates_btn") {
                    actions.push(Action::CheckUpdates);
                }
            }
            list_gap(ui, 12.0);

            // ── Dữ liệu ──
            section_label(ui, "Dữ liệu");
            list_top_pad(ui);
            // Both data actions share one card; the buttons sit side by side,
            // each half of the text column, like the button rows in the
            // dialogs. The destructive one is outlined so it does not become
            // a solid red bar.
            let data_desc =
                "Dọn bộ nhớ đệm khi cần xử lý lỗi hiển thị; đặt lại sẽ xóa toàn bộ nhắc nhở và cài đặt về mặc định.";
            let data_info_h = setting_info_height(&p, data_desc, inner_w);
            let msg_h = if cache_message.is_empty() {
                0.0
            } else {
                setting_desc_height(&p, cache_message, inner_w)
            };
            let data_row_h = 16.0
                + data_info_h
                + 14.0
                + 42.0
                + if cache_message.is_empty() { 0.0 } else { 10.0 + msg_h }
                + 16.0;
            let (area, _) =
                ui.allocate_exact_size(Vec2::new(total_w, data_row_h), Sense::hover());
            let row = Rect::from_min_size(
                Pos2::new(area.left() + pad_x, area.top()),
                Vec2::new(row_w, data_row_h),
            );
            let rp = ui.painter().clone();
            draw_setting_row_bg(&rp, row);
            let used = draw_setting_info(
                &rp,
                row.left() + 18.0,
                row.top() + 16.0,
                inner_w,
                "Dữ liệu ứng dụng",
                data_desc,
            );
            let btn_y = row.top() + 16.0 + used + 14.0;
            let half_w = (inner_w - 12.0) / 2.0;
            let cache_btn = Rect::from_min_size(
                Pos2::new(row.left() + 18.0, btn_y),
                Vec2::new(half_w, 42.0),
            );
            if draw_secondary_button(ui, cache_btn, "Xóa cache", enabled, "clear_cache_btn") {
                actions.push(Action::ClearCache);
            }
            let reset_btn = Rect::from_min_size(
                Pos2::new(cache_btn.right() + 12.0, btn_y),
                Vec2::new(half_w, 42.0),
            );
            if draw_danger_outline_button(
                ui,
                reset_btn,
                "Đặt lại tất cả",
                icons,
                "delete",
                enabled,
                "reset_all_btn",
            ) {
                actions.push(Action::ResetAsk);
            }
            if !cache_message.is_empty() {
                let g = layout_sp(
                    &rp,
                    cache_message,
                    13.0,
                    theme::regular(),
                    TEXT_MUTED,
                    0.0,
                    Some(SETTING_DESC_H),
                    inner_w,
                    usize::MAX,
                );
                rp.galley(
                    Pos2::new(row.left() + 18.0, cache_btn.bottom() + 10.0),
                    g,
                    TEXT_MUTED,
                );
            }
            list_gap(ui, 12.0);

            // Bottom spacer 20px.
            let _ = ui.allocate_exact_size(Vec2::new(total_w, 20.0), Sense::hover());
        });
}

// ═══════════════════════════════════════════════════════════════════════════
// Modals: Close dialog + Update modal
// ═══════════════════════════════════════════════════════════════════════════

fn layout_sections(
    p: &Painter,
    sections: &[(&str, FontFamily, f32, Color32)],
    wrap_width: f32,
    line_height: Option<f32>,
) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    for (text, family, size, color) in sections {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: FontId::new(*size, family.clone()),
                color: *color,
                line_height,
                ..Default::default()
            },
        );
    }
    job.wrap.max_width = wrap_width;
    p.layout_job(job)
}

fn draw_galley(p: &Painter, pos: Pos2, g: Arc<Galley>, fallback: Color32) {
    p.galley(pos, g, fallback);
}

fn render_close_dialog(ctx: &Context, screen: Rect, icons: &IconSet, tray_available: bool, actions: &mut Vec<Action>) {
    let p0 = Painter::new(ctx.clone(), LayerId::new(Order::Foreground, Id::unique("close_dialog_premeasure")), screen);
    let card_w = 420.0_f32.min(screen.width() - 32.0);
    let inner_w = (card_w - 56.0).max(60.0);

    let title_g = layout_sp(
        &p0,
        "Đóng cửa sổ",
        18.0,
        theme::bold(),
        TEXT,
        0.0,
        Some(24.0),
        inner_w,
        1,
    );
    let sub_g = layout_sp(
        &p0,
        "Bạn muốn làm gì với ứng dụng?",
        14.0,
        theme::regular(),
        theme::rgba(173, 198, 255, 128),
        0.0,
        Some(21.0),
        inner_w,
        usize::MAX,
    );
    let header_h = title_g.size().y + 6.0 + sub_g.size().y;
    let opt_h = 74.0_f32;
    let opts_h = if tray_available { opt_h * 2.0 + 10.0 } else { opt_h };
    let card_h = 32.0 + header_h + 20.0 + 1.0 + 20.0 + opts_h + 20.0 + 40.0 + 24.0;
    let card = Rect::from_center_size(screen.center(), Vec2::new(card_w, card_h));

    let area = egui::Area::new(Id::unique("close_dialog_area"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false);
    area.show(ctx, |ui| {
        let (full, backdrop) = ui.allocate_exact_size(screen.size(), Sense::click());
        let _ = full;
        let p = ui.painter().clone();
        let ptr = ctx.pointer_hover_pos();
        p.rect_filled(screen, 0.0, theme::rgba(0, 0, 0, 184));
        theme::box_shadow(&p, card, 18.0, Vec2::new(0.0, 32.0), 80.0, 0.0, theme::rgba(0, 0, 0, 153));
        p.rect_filled(card, theme::cr(18.0), Color32::from_rgb(0x13, 0x1b, 0x2e));
        p.rect_stroke(
            card,
            theme::cr(18.0),
            Stroke::new(1.0, theme::rgba(173, 198, 255, 31)),
            egui::StrokeKind::Inside,
        );

        let x = card.left() + 28.0;
        let mut y = card.top() + 32.0;
        p.galley(Pos2::new(x, y), title_g.clone(), TEXT);
        y += title_g.size().y + 6.0;
        p.galley(Pos2::new(x, y), sub_g.clone(), theme::rgba(173, 198, 255, 128));
        y += sub_g.size().y + 20.0;
        p.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, 1.0)), 0.0, theme::rgba(173, 198, 255, 20));
        y += 1.0 + 20.0;

        // Option 1: run in tray (only when there is a tray to run in).
        if tray_available {
            let opt1 = Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, opt_h));
            let h1 = ptr.map(|q| opt1.contains(q)).unwrap_or(false);
            p.rect_filled(opt1, theme::cr(12.0), Color32::from_rgb(0x22, 0x2a, 0x3d));
            p.rect_stroke(
                opt1,
                theme::cr(12.0),
                Stroke::new(1.0, if h1 { theme::rgba(173, 198, 255, 89) } else { Color32::from_rgb(0x42, 0x47, 0x54) }),
                egui::StrokeKind::Inside,
            );
            let tile1 = Rect::from_min_size(Pos2::new(opt1.left() + 19.0, opt1.center().y - 20.0), Vec2::splat(40.0));
            p.rect_filled(tile1, theme::cr(10.0), theme::rgba(110, 231, 183, 26));
            icons.draw_centered(&p, "folder2", tile1.center(), 20.0, GREEN);
            let tx = tile1.right() + 16.0;
            let tb_top = opt1.center().y - (19.0 + 3.0 + 17.5) / 2.0;
            theme::text_al(&p, Pos2::new(tx, tb_top), "Chạy dưới khay hệ thống", 14.0, theme::semibold(), TEXT, Align2::LEFT_TOP);
            theme::text_al(&p, Pos2::new(tx, tb_top + 22.0), "Vẫn hoạt động và nhắc nhở bình thường", 13.0, theme::regular(), theme::rgba(173, 198, 255, 115), Align2::LEFT_TOP);
            let r1 = ui.interact(opt1, Id::unique("close_opt_tray"), Sense::click());
            if h1 {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if r1.clicked() {
                actions.push(Action::CloseToTray);
            }
            y += opt_h + 10.0;
        }

        // Option 2: quit.
        let opt2 = Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, opt_h));
        let h2 = ptr.map(|q| opt2.contains(q)).unwrap_or(false);
        p.rect_filled(opt2, theme::cr(12.0), theme::rgba(240, 68, 68, 15));
        p.rect_stroke(
            opt2,
            theme::cr(12.0),
            Stroke::new(1.0, if h2 { theme::rgba(240, 68, 68, 115) } else { theme::rgba(240, 68, 68, 51) }),
            egui::StrokeKind::Inside,
        );
        let tile2 = Rect::from_min_size(Pos2::new(opt2.left() + 19.0, opt2.center().y - 20.0), Vec2::splat(40.0));
        p.rect_filled(tile2, theme::cr(10.0), theme::rgba(240, 68, 68, 31));
        icons.draw_centered(&p, "power", tile2.center(), 20.0, Color32::from_rgb(0xf8, 0x71, 0x71));
        let tx2 = tile2.right() + 16.0;
        let tb_top2 = opt2.center().y - (19.0 + 3.0 + 17.5) / 2.0;
        theme::text_al(&p, Pos2::new(tx2, tb_top2), "Thoát hoàn toàn", 14.0, theme::semibold(), Color32::from_rgb(0xff, 0x80, 0x80), Align2::LEFT_TOP);
        theme::text_al(&p, Pos2::new(tx2, tb_top2 + 22.0), "Dừng nhắc nhở và đóng ứng dụng", 13.0, theme::regular(), theme::rgba(173, 198, 255, 115), Align2::LEFT_TOP);
        let r2 = ui.interact(opt2, Id::unique("close_opt_quit"), Sense::click());
        if h2 {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        if r2.clicked() {
            actions.push(Action::CloseQuit);
        }

        y += opt_h + 20.0;
        // Cancel.
        let cancel = Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, 40.0));
        let hc = ptr.map(|q| cancel.contains(q)).unwrap_or(false);
        p.rect_stroke(
            cancel,
            theme::cr(10.0),
            Stroke::new(1.0, if hc { theme::rgba(173, 198, 255, 64) } else { theme::rgba(173, 198, 255, 31) }),
            egui::StrokeKind::Inside,
        );
        theme::text_al(
            &p,
            cancel.center(),
            "Huỷ",
            14.0,
            theme::regular(),
            if hc { theme::rgba(173, 198, 255, 179) } else { theme::rgba(173, 198, 255, 102) },
            Align2::CENTER_CENTER,
        );
        let rc = ui.interact(cancel, Id::unique("close_opt_cancel"), Sense::click());
        if hc {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }
        if rc.clicked() {
            actions.push(Action::CloseCancel);
        }

        if backdrop.clicked() && !ptr.map(|q| card.contains(q)).unwrap_or(false) {
            actions.push(Action::CloseCancel);
        }
    });
}

/// Asks before "Đặt lại tất cả": the reset wipes every reminder and setting
/// and cannot be undone. Same card, backdrop and button row as the other
/// dialogs; the confirm button is the only solid red control in the app.
fn render_reset_dialog(ctx: &Context, screen: Rect, actions: &mut Vec<Action>) {
    let p0 = Painter::new(ctx.clone(), LayerId::new(Order::Foreground, Id::unique("reset_dialog_premeasure")), screen);
    let card_w = 440.0_f32.min(screen.width() - 32.0);
    let inner_w = (card_w - 56.0).max(60.0);

    let title_g = layout_sp(
        &p0,
        "Đặt lại tất cả?",
        18.0,
        theme::bold(),
        TEXT,
        0.0,
        Some(24.0),
        inner_w,
        1,
    );
    let sub_g = layout_sp(
        &p0,
        "Toàn bộ nhắc nhở và cài đặt sẽ bị xóa và đưa về mặc định. Thao tác này không thể hoàn tác.",
        14.0,
        theme::regular(),
        theme::rgba(173, 198, 255, 128),
        0.0,
        Some(21.0),
        inner_w,
        usize::MAX,
    );
    let header_h = title_g.size().y + 6.0 + sub_g.size().y;
    let card_h = 32.0 + header_h + 20.0 + 1.0 + 20.0 + 40.0 + 24.0;
    let card = Rect::from_center_size(screen.center(), Vec2::new(card_w, card_h));

    let area = egui::Area::new(Id::unique("reset_dialog_area"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false);
    area.show(ctx, |ui| {
        let (_, backdrop) = ui.allocate_exact_size(screen.size(), Sense::click());
        let p = ui.painter().clone();
        let ptr = ctx.pointer_hover_pos();
        p.rect_filled(screen, 0.0, theme::rgba(0, 0, 0, 184));
        theme::box_shadow(&p, card, 18.0, Vec2::new(0.0, 32.0), 80.0, 0.0, theme::rgba(0, 0, 0, 153));
        p.rect_filled(card, theme::cr(18.0), Color32::from_rgb(0x13, 0x1b, 0x2e));
        p.rect_stroke(
            card,
            theme::cr(18.0),
            Stroke::new(1.0, theme::rgba(173, 198, 255, 31)),
            egui::StrokeKind::Inside,
        );

        let x = card.left() + 28.0;
        let mut y = card.top() + 32.0;
        p.galley(Pos2::new(x, y), title_g.clone(), TEXT);
        y += title_g.size().y + 6.0;
        p.galley(Pos2::new(x, y), sub_g.clone(), theme::rgba(173, 198, 255, 128));
        y += sub_g.size().y + 20.0;
        p.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, 1.0)), 0.0, theme::rgba(173, 198, 255, 20));
        y += 1.0 + 20.0;

        // Cancel (outlined, like "Huỷ" in the close dialog) / confirm (solid red).
        let bw = (inner_w - 10.0) / 2.0;
        let cancel = Rect::from_min_size(Pos2::new(x, y), Vec2::new(bw, 40.0));
        let hc = ptr.map(|q| cancel.contains(q)).unwrap_or(false);
        p.rect_stroke(
            cancel,
            theme::cr(10.0),
            Stroke::new(1.0, if hc { theme::rgba(173, 198, 255, 64) } else { theme::rgba(173, 198, 255, 31) }),
            egui::StrokeKind::Inside,
        );
        theme::text_al(
            &p,
            cancel.center(),
            "Huỷ",
            14.0,
            theme::regular(),
            if hc { theme::rgba(173, 198, 255, 179) } else { theme::rgba(173, 198, 255, 102) },
            Align2::CENTER_CENTER,
        );
        let rc = ui.interact(cancel, Id::unique("reset_cancel_btn"), Sense::click());
        cursor_if(ctx, hc, true);
        if rc.clicked() {
            actions.push(Action::ResetCancel);
        }

        let confirm = Rect::from_min_size(Pos2::new(x + bw + 10.0, y), Vec2::new(bw, 40.0));
        if draw_danger_button(ui, confirm, "Đặt lại tất cả", "reset_confirm_btn") {
            actions.push(Action::ResetConfirm);
        }

        if backdrop.clicked() && !ptr.map(|q| card.contains(q)).unwrap_or(false) {
            actions.push(Action::ResetCancel);
        }
    });
}

/// What the "new version available" state offers next to the release notes:
/// a warning line when nothing can be downloaded for this platform, and a
/// button (label + URL) to open. Windows downloads the portable executable;
/// Linux has no self-update, so it gets a link to the release page when the
/// manifest knows it.
fn update_offer(manifest: &UpdateManifest) -> (Option<&'static str>, Option<(&'static str, String)>) {
    if let Some(url) = manifest.download_url() {
        return (None, Some(("Mở liên kết tải xuống", url)));
    }
    if cfg!(windows) {
        return (
            Some("Manifest chưa có URL tải (windows.portableExe.url). Liên hệ quản trị để bổ sung."),
            None,
        );
    }
    match manifest.release_url() {
        Some(url) => (
            Some("Bản Linux không tự tải về. Cập nhật qua trình quản lý gói của bạn hoặc tải bản mới từ trang phát hành."),
            Some(("Mở trang phát hành", url)),
        ),
        None => (Some("Bản Linux không tự tải về. Hãy cập nhật qua trình quản lý gói của bạn."), None),
    }
}

fn render_update_modal(
    ctx: &Context,
    screen: Rect,
    checking: bool,
    result: Option<&UpdateCheckResult>,
    actions: &mut Vec<Action>,
) {
    let p0 = Painter::new(ctx.clone(), LayerId::new(Order::Foreground, Id::unique("update_modal_premeasure")), screen);
    let card_w = 440.0_f32.min(screen.width() - 32.0);
    let inner_w = (card_w - 52.0).max(60.0);
    let title = if checking { "Đang kiểm tra cập nhật" } else { "Cập nhật ứng dụng" };
    let sub = if checking {
        "Đang tải thông tin phiên bản từ máy chủ…"
    } else if cfg!(windows) {
        "Portable — sau khi tải, thay file chạy theo hướng dẫn nội bộ hoặc pipeline cài đặt của bạn."
    } else {
        "Bản Linux — cập nhật qua trình quản lý gói của bạn, hoặc tải bản mới từ trang phát hành."
    };
    let title_g = layout_sp(&p0, title, 18.0, theme::bold(), TEXT, 0.0, Some(24.0), inner_w, 1);
    let sub_g = layout_sp(
        &p0,
        sub,
        14.0,
        theme::regular(),
        theme::rgba(173, 198, 255, 128),
        0.0,
        Some(21.0),
        inner_w,
        usize::MAX,
    );
    let header_h = title_g.size().y + 6.0 + sub_g.size().y;

    // Measure content height.
    let mut content_h = 0.0_f32;
    let mut has_content = false;
    if checking {
        has_content = true;
        content_h = 16.0 + 21.0; // padding 8px 0 + line
    } else if let Some(res) = result {
        has_content = true;
        match res {
            UpdateCheckResult::Latest { .. } => {
                let g2 = layout_sections(
                    &p0,
                    &[
                        ("Phiên bản hiện tại: ", theme::regular(), 13.0, theme::rgba(173, 198, 255, 115)),
                        ("x", theme::bold(), 13.0, theme::rgba(173, 198, 255, 179)),
                    ],
                    inner_w,
                    None,
                );
                content_h = 21.0 + 8.0 + g2.size().y;
            }
            UpdateCheckResult::Available { manifest, .. } => {
                let mut h = 21.0 + 10.0;
                let lines = manifest.note_lines();
                if !lines.is_empty() {
                    for line in &lines {
                        let g = layout_sp(
                            &p0,
                            line,
                            13.0,
                            theme::regular(),
                            theme::rgba(173, 198, 255, 140),
                            0.0,
                            Some(19.5),
                            (inner_w - 18.0).max(40.0),
                            usize::MAX,
                        );
                        h += g.size().y;
                    }
                    h += 12.0;
                }
                let (hint, link) = update_offer(manifest);
                if let Some(text) = hint {
                    let g = layout_sp(
                        &p0,
                        text,
                        13.0,
                        theme::regular(),
                        theme::rgba(240, 180, 100, 217),
                        0.0,
                        Some(19.5),
                        inner_w,
                        usize::MAX,
                    );
                    h += g.size().y;
                    if link.is_some() {
                        h += 12.0;
                    }
                }
                if link.is_some() {
                    h += 44.0;
                }
                content_h = h;
            }
            UpdateCheckResult::Error { error } => {
                let g = layout_sp(
                    &p0,
                    error,
                    13.0,
                    theme::regular(),
                    theme::rgba(173, 198, 255, 128),
                    0.0,
                    Some(19.5),
                    inner_w,
                    usize::MAX,
                );
                content_h = 21.0 + 8.0 + g.size().y;
            }
        }
    }
    let footer_h = 40.0_f32;
    let card_h = 28.0
        + header_h
        + 16.0
        + 1.0
        + 16.0
        + if has_content { content_h + 16.0 } else { 0.0 }
        + footer_h
        + 22.0;
    let card = Rect::from_center_size(screen.center(), Vec2::new(card_w, card_h));

    let area = egui::Area::new(Id::unique("update_modal_area"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .constrain(false);
    area.show(ctx, |ui| {
        let (full, backdrop) = ui.allocate_exact_size(screen.size(), Sense::click());
        let _ = full;
        let p = ui.painter().clone();
        let ptr = ctx.pointer_hover_pos();
        p.rect_filled(screen, 0.0, theme::rgba(0, 0, 0, 184));
        theme::box_shadow(&p, card, 18.0, Vec2::new(0.0, 32.0), 80.0, 0.0, theme::rgba(0, 0, 0, 153));
        p.rect_filled(card, theme::cr(18.0), Color32::from_rgb(0x13, 0x1b, 0x2e));
        p.rect_stroke(
            card,
            theme::cr(18.0),
            Stroke::new(1.0, theme::rgba(173, 198, 255, 31)),
            egui::StrokeKind::Inside,
        );

        let x = card.left() + 26.0;
        let mut y = card.top() + 28.0;
        p.galley(Pos2::new(x, y), title_g.clone(), TEXT);
        y += title_g.size().y + 6.0;
        p.galley(
            Pos2::new(x, y),
            sub_g.clone(),
            theme::rgba(173, 198, 255, 128),
        );
        y += sub_g.size().y + 16.0;
        p.rect_filled(
            Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, 1.0)),
            0.0,
            theme::rgba(173, 198, 255, 20),
        );
        y += 1.0 + 16.0;

        if checking {
            theme::text_al(
                &p,
                Pos2::new(x, y + 8.0),
                "Vui lòng đợi…",
                14.0,
                theme::regular(),
                theme::rgba(173, 198, 255, 166),
                Align2::LEFT_TOP,
            );
            y += 16.0 + 21.0 + 16.0;
        } else if let Some(res) = result {
            match res {
                UpdateCheckResult::Latest {
                    current_version,
                    latest_version,
                } => {
                    theme::text_al(
                        &p,
                        Pos2::new(x, y),
                        "Bạn đang dùng phiên bản mới nhất.",
                        14.0,
                        theme::regular(),
                        TEXT,
                        Align2::LEFT_TOP,
                    );
                    y += 21.0 + 8.0;
                    let sections: Vec<(&str, FontFamily, f32, Color32)> = vec![
                        ("Phiên bản hiện tại: ", theme::regular(), 13.0, theme::rgba(173, 198, 255, 115)),
                        (current_version.as_str(), theme::bold(), 13.0, theme::rgba(173, 198, 255, 179)),
                        (" · Máy chủ: ", theme::regular(), 13.0, theme::rgba(173, 198, 255, 115)),
                        (latest_version.as_str(), theme::regular(), 13.0, theme::rgba(173, 198, 255, 115)),
                    ];
                    let g = layout_sections(&p, &sections, inner_w, None);
                    let gh = g.size().y;
                    draw_galley(&p, Pos2::new(x, y), g, theme::rgba(173, 198, 255, 115));
                    y += gh;
                }
                UpdateCheckResult::Available {
                    current_version,
                    latest_version,
                    manifest,
                } => {
                    let suffix = format!(" (đang dùng {})", current_version);
                    let head_sections: Vec<(&str, FontFamily, f32, Color32)> = vec![
                        ("Có phiên bản mới: ", theme::regular(), 14.0, TEXT),
                        (latest_version.as_str(), theme::bold(), 14.0, Color32::from_rgb(0x7e, 0xb8, 0xf7)),
                        (
                            suffix.as_str(),
                            theme::regular(),
                            14.0,
                            theme::rgba(173, 198, 255, 115),
                        ),
                    ];
                    let head_g = layout_sections(&p, &head_sections, inner_w, Some(21.0));
                    let head_h = head_g.size().y;
                    draw_galley(&p, Pos2::new(x, y), head_g, TEXT);
                    y += head_h + 10.0;
                    let lines = manifest.note_lines();
                    if !lines.is_empty() {
                        for line in &lines {
                            let g = layout_sp(
                                &p,
                                line,
                                13.0,
                                theme::regular(),
                                theme::rgba(173, 198, 255, 140),
                                0.0,
                                Some(19.5),
                                (inner_w - 18.0).max(40.0),
                                usize::MAX,
                            );
                            let lh = g.size().y;
                            theme::text_al(
                                &p,
                                Pos2::new(x + 4.0, y),
                                "•",
                                13.0,
                                theme::regular(),
                                theme::rgba(173, 198, 255, 140),
                                Align2::LEFT_TOP,
                            );
                            p.galley(
                                Pos2::new(x + 18.0, y),
                                g,
                                theme::rgba(173, 198, 255, 140),
                            );
                            y += lh;
                        }
                        y += 12.0;
                    }
                    let (hint, link) = update_offer(manifest);
                    if let Some(text) = hint {
                        let g = layout_sp(
                            &p,
                            text,
                            13.0,
                            theme::regular(),
                            theme::rgba(240, 180, 100, 217),
                            0.0,
                            Some(19.5),
                            inner_w,
                            usize::MAX,
                        );
                        let gh = g.size().y;
                        p.galley(Pos2::new(x, y), g, theme::rgba(240, 180, 100, 217));
                        y += gh;
                        if link.is_some() {
                            y += 12.0;
                        }
                    }
                    if let Some((label, url)) = link {
                        let btn = Rect::from_min_size(Pos2::new(x, y), Vec2::new(inner_w, 44.0));
                        let hov = ptr.map(|q| btn.contains(q)).unwrap_or(false);
                        let bp = p.clone();
                        theme::linear_gradient(
                            &bp,
                            "update_dl_btn",
                            btn,
                            10.0,
                            180.0,
                            &[
                                (0.0, Color32::from_rgb(0x4a, 0x90, 0xd9)),
                                (1.0, Color32::from_rgb(0x2f, 0x6f, 0xbe)),
                            ],
                        );
                        theme::text_al(
                            &bp,
                            btn.center(),
                            label,
                            14.0,
                            theme::semibold(),
                            Color32::WHITE,
                            Align2::CENTER_CENTER,
                        );
                        let r = ui.interact(btn, Id::unique("update_download_btn"), Sense::click());
                        if hov {
                            ctx.set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if r.clicked() {
                            actions.push(Action::UpdateOpenUrl(url));
                        }
                        y += 44.0;
                    }
                }
                UpdateCheckResult::Error { error } => {
                    theme::text_al(
                        &p,
                        Pos2::new(x, y),
                        "Không kiểm tra được cập nhật",
                        14.0,
                        theme::regular(),
                        Color32::from_rgb(0xff, 0x9b, 0x9b),
                        Align2::LEFT_TOP,
                    );
                    y += 21.0 + 8.0;
                    let g = layout_sp(
                        &p,
                        error,
                        13.0,
                        theme::regular(),
                        theme::rgba(173, 198, 255, 128),
                        0.0,
                        Some(19.5),
                        inner_w,
                        usize::MAX,
                    );
                    let gh = g.size().y;
                    p.galley(Pos2::new(x, y), g, theme::rgba(173, 198, 255, 128));
                    y += gh;
                }
            }
            y += 16.0;
        } else {
            // No result yet and not checking: keep gap before footer.
        }

        // Footer buttons.
        let footer_y = card.bottom() - 22.0 - footer_h;
        let _ = y;
        if !checking {
            let bw = (inner_w - 10.0) / 2.0;
            let recheck = Rect::from_min_size(Pos2::new(x, footer_y), Vec2::new(bw, 40.0));
            let close = Rect::from_min_size(Pos2::new(x + bw + 10.0, footer_y), Vec2::new(bw, 40.0));
            let hr = ptr.map(|q| recheck.contains(q)).unwrap_or(false);
            p.rect_filled(recheck, theme::cr(10.0), Color32::from_rgb(0x22, 0x2a, 0x3d));
            p.rect_stroke(
                recheck,
                theme::cr(10.0),
                Stroke::new(1.0, Color32::from_rgb(0x42, 0x47, 0x54)),
                egui::StrokeKind::Inside,
            );
            theme::text_al(&p, recheck.center(), "Kiểm tra lại", 14.0, theme::regular(), TEXT, Align2::CENTER_CENTER);
            let rr = ui.interact(recheck, Id::unique("update_recheck_btn"), Sense::click());
            if hr {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if rr.clicked() {
                actions.push(Action::UpdateRecheck);
            }
            let hcl = ptr.map(|q| close.contains(q)).unwrap_or(false);
            p.rect_stroke(
                close,
                theme::cr(10.0),
                Stroke::new(1.0, theme::rgba(173, 198, 255, 31)),
                egui::StrokeKind::Inside,
            );
            theme::text_al(
                &p,
                close.center(),
                "Đóng",
                14.0,
                theme::regular(),
                theme::rgba(173, 198, 255, 140),
                Align2::CENTER_CENTER,
            );
            let rc = ui.interact(close, Id::unique("update_close_btn"), Sense::click());
            if hcl {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if rc.clicked() {
                actions.push(Action::UpdateClose);
            }
        } else {
            let close = Rect::from_min_size(Pos2::new(x, footer_y), Vec2::new(inner_w, 40.0));
            let hcl = ptr.map(|q| close.contains(q)).unwrap_or(false);
            p.rect_stroke(
                close,
                theme::cr(10.0),
                Stroke::new(1.0, theme::rgba(173, 198, 255, 31)),
                egui::StrokeKind::Inside,
            );
            theme::text_al(
                &p,
                close.center(),
                "Đóng",
                14.0,
                theme::regular(),
                theme::rgba(173, 198, 255, 140),
                Align2::CENTER_CENTER,
            );
            let rc = ui.interact(close, Id::unique("update_close_btn"), Sense::click());
            if hcl {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if rc.clicked() {
                actions.push(Action::UpdateClose);
            }
        }

        if backdrop.clicked() && !ptr.map(|q| card.contains(q)).unwrap_or(false) {
            actions.push(Action::UpdateClose);
        }
    });
}
