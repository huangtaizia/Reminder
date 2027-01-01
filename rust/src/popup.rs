use crate::icons::IconSet;
use crate::model::{Reminder, ReminderConfig, ReminderSchedule};
use crate::scheduler::now_ms;
use crate::theme;
use egui::epaint::FontFamily;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, Context, CornerRadius, FontId, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Stroke,
    Ui, Vec2, ViewportBuilder, ViewportId,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const POPUP_MIN_MS: i64 = 60_000;
pub const POPUP_MAX_MS: i64 = 86_400_000;

/// A popup shown by a helper process (`popup_host`, Wayland) ends with the
/// helper's own display time, which starts when its window is on screen and
/// so ends later than the main window's deadline for the popup. The main
/// window only stops a helper that is still running this long after that
/// deadline.
pub const HELPER_GRACE_MS: i64 = 15_000;
/// How often the main window looks whether such a helper has exited.
pub const HELPER_POLL_MS: i64 = 250;

#[cfg(target_os = "windows")]
mod overlay {
    use egui::{Pos2, Rect};
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
        GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, GWL_EXSTYLE,
        HWND_TOPMOST, IsIconic, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SW_RESTORE, IsWindowVisible, SetForegroundWindow,
        SetWindowPos, ShowWindow, WS_EX_TOPMOST,
    };
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    static LAST_TOP_ASSERT: AtomicU32 = AtomicU32::new(0);
    /// The popup window whose DWM transitions are switched off already.
    /// The popup window Windows last refused to switch the animation off
    /// for (so that it is logged once per window, not once per frame).
    static TRANSITIONS_OFF: AtomicU32 = AtomicU32::new(0);

    /// `DWMWA_TRANSITIONS_FORCEDISABLED`: the window then appears without
    /// the animation Windows plays for a window that shows up.
    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;

    /// The popup must be on screen at once, at its final place and size;
    /// Windows' own animation for a window that appears moves the whole
    /// overlay. The popup window is created hidden (see
    /// `popup_viewport_builder`) and shown once its first frame is painted
    /// (`popup::render_popup`); this is called for it on every frame, so it
    /// is set before the window first shows, for every new popup window.
    unsafe fn disable_transitions(hwnd: HWND) {
        let key = hwnd as usize as u32;
        let disabled: i32 = 1;
        let result = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disabled as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
        if result < 0 && TRANSITIONS_OFF.swap(key, Ordering::AcqRel) != key {
            crate::dlog!("Reminder: popup window: Windows would not switch its window animation off ({result:#x})");
        }
    }

    fn virtual_screen() -> Option<(i32, i32, i32, i32)> {
        let x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
        if w <= 0 || h <= 0 { None } else { Some((x, y, w, h)) }
    }

    /// Logical desktop rectangle (in egui points) that covers every monitor.
    /// The popup viewport spans this whole area so the backdrop and hit-testing
    /// cover all displays, while clicks on the backdrop are simply ignored.
    pub fn viewport_rect(ppp: f32) -> Option<(Pos2, egui::Vec2)> {
        let (x, y, w, h) = virtual_screen()?;
        let ppp = ppp.max(0.25);
        Some((
            Pos2::new(x as f32 / ppp, y as f32 / ppp),
            egui::Vec2::new(w as f32 / ppp, h as f32 / ppp),
        ))
    }

    /// Center of the primary monitor expressed in the popup viewport's
    /// coordinate space.
    pub fn primary_center(screen: Rect) -> Pos2 {
        let Some((vx, vy, vw, vh)) = virtual_screen() else {
            return screen.center();
        };
        let pw = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1) as f32;
        let ph = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(1) as f32;
        // Windows always places the primary monitor at physical desktop (0, 0).
        let rel_x = ((pw * 0.5) - vx as f32) / vw as f32;
        let rel_y = ((ph * 0.5) - vy as f32) / vh as f32;
        Pos2::new(
            screen.left() + screen.width() * rel_x,
            screen.top() + screen.height() * rel_y,
        )
    }

    struct Search {
        pid: u32,
        hwnd: Option<HWND>,
        rect: RECT,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        let search = &mut *(lparam as *mut Search);
        if search.hwnd.is_some() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        // (A window that is still hidden counts too, so that its animation
        // can be switched off before it shows.)
        if pid != search.pid {
            return 1;
        }
        let mut class_buf = [0u16; 64];
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if class_len <= 0 {
            return 1;
        }
        let class = String::from_utf16_lossy(&class_buf[..class_len as usize]);
        if class != "Window Class" {
            return 1;
        }
        let mut title_buf = [0u16; 64];
        let title_len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = String::from_utf16_lossy(&title_buf[..title_len.max(0) as usize]);
        if title != "Reminder" {
            return 1;
        }
        // Only the reminder overlay is always-on-top; the main window is not.
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex_style & (WS_EX_TOPMOST as u32) == 0 {
            return 1;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        search.hwnd = Some(hwnd);
        search.rect = rect;
        disable_transitions(hwnd);
        0
    }

    unsafe fn force_foreground(hwnd: HWND) {
        let fg = GetForegroundWindow();
        let cur_thread = GetCurrentThreadId();
        let mut fg_thread = 0u32;
        let mut attached = false;
        if !fg.is_null() && fg != hwnd {
            let mut fg_pid = 0u32;
            fg_thread = GetWindowThreadProcessId(fg, &mut fg_pid);
            if fg_thread != 0 && fg_thread != cur_thread {
                attached = AttachThreadInput(cur_thread, fg_thread, 1) != 0;
            }
        }
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        if attached {
            AttachThreadInput(cur_thread, fg_thread, 0);
        }
    }

    /// Keep the popup above every other window, sized to the entire virtual
    /// desktop (all monitors), and re-claim the foreground if the user tries to
    /// switch away (Alt+Tab, Win+D, clicking another app, etc.). Returns true
    /// while the popup still has to be shown (its window is still hidden;
    // `popup::render_popup` shows it once its first frame is painted).
    pub fn enforce_popup() -> bool {
        let mut search = Search {
            pid: unsafe { GetCurrentProcessId() },
            hwnd: None,
            rect: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
        };
        unsafe {
            EnumWindows(Some(enum_proc), &mut search as *mut Search as LPARAM);
        }
        let Some(hwnd) = search.hwnd else {
            return false;
        };
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetWindowRect(hwnd, &mut rect);
            let now = GetTickCount();
            let last = LAST_TOP_ASSERT.load(Ordering::Relaxed);
            let fg = GetForegroundWindow();
            let bounds_changed = if let Some((vx, vy, vw, vh)) = virtual_screen() {
                rect.left != vx
                    || rect.top != vy
                    || rect.right - rect.left != vw
                    || rect.bottom - rect.top != vh
            } else {
                false
            };
            if fg != hwnd || bounds_changed || now.wrapping_sub(last) >= 200 {
                // A window that is still hidden is only placed: it shows
                // with its first frame on screen (`popup::render_popup`).
                let show = if IsWindowVisible(hwnd) != 0 { SWP_SHOWWINDOW } else { 0 };
                if let Some((vx, vy, vw, vh)) = virtual_screen() {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        vx,
                        vy,
                        vw,
                        vh,
                        SWP_NOACTIVATE | show,
                    );
                } else {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | show | SWP_NOMOVE | SWP_NOSIZE,
                    );
                }
                LAST_TOP_ASSERT.store(now, Ordering::Relaxed);
            }
            if fg != hwnd {
                force_foreground(hwnd);
            }
            // Still hidden: `render_popup` shows it once its first frame is
            // painted.
            IsWindowVisible(hwnd) == 0
        }
    }
}

/// Popup plumbing on X11 (Linux): the popup is an *override-redirect* window
/// sized to the whole virtual screen, created unmapped and mapped once its
/// first frame has been drawn (see `popup::render_popup`). No window manager
/// manages it, so none can move it, resize it, decorate it or turn it into a
/// fullscreen window of the monitor it mostly covers (which made the dim
/// flicker on the other monitors and put the card off the primary one).
/// Input stays inside the popup like on Windows:
///
/// * Keyboard: this connection takes an *active* keyboard grab, so the WM's
///   passive hotkey grabs (Alt+Tab, Alt+F4, ...) cannot fire and no key event
///   reaches another client. An active grab reports events to the grabbing
///   client only, so the key events are relayed to the popup window for
///   winit's own X connection via `SendEvent`.
/// * Pointer: winit's confined grab (`ViewportCommand::CursorGrab`), taken by
///   winit's connection so that winit keeps receiving the mouse events. The
///   popup covers every monitor, so the cursor stays free to move on the
///   whole virtual desktop while clicks cannot reach other windows.
///
/// Nothing keeps an override-redirect window on top either, so the root
/// window is watched for other top-level windows being mapped or restacked,
/// and the popup is raised again when that happens.
///
/// egui does not expose the native handle of a child viewport, so the popup
/// window is located on the X server by `_NET_WM_PID`, its title and by
/// exclusion of the main window (registered at startup).
#[cfg(target_os = "linux")]
mod overlay {
    use egui::{Pos2, Rect, Vec2};
    use std::cell::{Cell, RefCell};
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::{get_crtc_info, get_output_primary, get_screen_resources_current};
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, EventMask,
        GrabMode, GrabStatus, InputFocus, MapState, StackMode, Window,
    };
    use x11rb::errors::ReplyError;
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;
    use x11rb::{CURRENT_TIME, NONE};

    /// Re-assert the keyboard grab and the cached XID at most this often.
    const ASSERT_INTERVAL: Duration = Duration::from_millis(200);
    /// Wait before retrying a grab that another client holds right now.
    const GRAB_RETRY: Duration = Duration::from_millis(100);
    /// Age of the cached monitor layout before RandR is asked again.
    const LAYOUT_INTERVAL: Duration = Duration::from_millis(1000);
    const POPUP_TITLE: &str = "Reminder";

    thread_local! {
        /// The main window's XID, kept across X connections: the popup
        /// search needs it (see `set_main_window`).
        static MAIN_WINDOW: Cell<Window> = const { Cell::new(NONE) };
    }

    /// Monitor layout in root (physical pixel) coordinates.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Layout {
        /// Bounding box of every active output.
        virt: (i32, i32, u32, u32),
        /// Center of the primary output.
        primary: (i32, i32),
    }

    /// Bounding box of the active outputs (a zero-sized output is off).
    fn bounds_of(outputs: &[(i32, i32, u32, u32)]) -> Option<(i32, i32, u32, u32)> {
        let mut bounds: Option<(i32, i32, i32, i32)> = None;
        for &(x, y, w, h) in outputs {
            if w == 0 || h == 0 {
                continue;
            }
            bounds = Some(match bounds {
                None => (x, y, x + w as i32, y + h as i32),
                Some((min_x, min_y, max_x, max_y)) => {
                    (min_x.min(x), min_y.min(y), max_x.max(x + w as i32), max_y.max(y + h as i32))
                }
            });
        }
        bounds.and_then(|(x, y, right, bottom)| {
            (right > x && bottom > y).then(|| (x, y, (right - x) as u32, (bottom - y) as u32))
        })
    }

    fn center_of(rect: (i32, i32, u32, u32)) -> (i32, i32) {
        (rect.0 + rect.2 as i32 / 2, rect.1 + rect.3 as i32 / 2)
    }

    impl Layout {
        /// From the active outputs (rectangles in root coordinates), the
        /// output at `primary_index` being the one RandR reports as primary.
        /// With none active the whole `screen` is used.
        fn from_outputs(
            outputs: &[(i32, i32, u32, u32)],
            primary_index: Option<usize>,
            screen: Option<(u32, u32)>,
        ) -> Option<Self> {
            let virt = bounds_of(outputs).or_else(|| screen.map(|(w, h)| (0, 0, w, h)))?;
            let active = |rect: &(i32, i32, u32, u32)| rect.2 != 0 && rect.3 != 0;
            let primary = primary_index
                .and_then(|i| outputs.get(i).copied())
                .or_else(|| outputs.iter().copied().find(active))
                .map(center_of)
                .unwrap_or_else(|| center_of(virt));
            Some(Layout { virt, primary })
        }

        /// `point` (root coordinates) relative to the virtual screen: 0..1
        /// from its top-left corner.
        fn relative(&self, point: (i32, i32)) -> (f32, f32) {
            let (vx, vy, vw, vh) = self.virt;
            (
                ((point.0 - vx) as f32 / vw as f32).clamp(0.0, 1.0),
                ((point.1 - vy) as f32 / vh as f32).clamp(0.0, 1.0),
            )
        }
    }

    struct Session {
        conn: RustConnection,
        root: Window,
        atom_pid: Atom,
        atom_name: Atom,
        atom_utf8: Atom,
        /// Main window XID (0 if unknown): the popup search excludes it.
        main_window: Window,
        popup: Window,
        keyboard_grabbed: bool,
        /// Monitor layout, refreshed at most every `LAYOUT_INTERVAL` (RandR
        /// round trips are not free).
        layout: Option<Layout>,
        layout_at: Option<Instant>,
        /// Another top-level window was mapped or restacked since the last
        /// pass: the popup has to be raised again.
        raise_needed: bool,
        /// Structure events of the root are selected (only while a popup is
        /// up, see `enforce`).
        watching_root: bool,
        /// The geometry of the popup was logged for this session.
        reported: bool,
        /// The pointer was confined to the popup in this session, and whether
        /// that is due: one `CursorGrab` per session, asked for once the
        /// window is viewable (every viewport command asks for an immediate
        /// repaint, so it is not repeated on every frame).
        cursor_confined: bool,
        confine_cursor: bool,
        /// Set when a popup session ended: winit's idea of where the pointer
        /// is on the main window may be stale then (see `resync_pointer`).
        resync_pointer: bool,
        /// The popup of the session that just ended, until the X server has
        /// destroyed it.
        closed_popup: Window,
        /// Set when the X connection failed; the session is dropped then.
        broken: bool,
        last_assert: Option<Instant>,
        next_grab_try: Option<Instant>,
    }

    thread_local! {
        static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
        /// Whether the popup window still has to be shown by its first frame
        /// when there is no X connection to tell that it is mapped (see
        /// `show_pending`).
        static SHOW_PENDING: Cell<bool> = const { Cell::new(true) };
    }

    fn intern(conn: &RustConnection, name: &[u8]) -> Option<Atom> {
        conn.intern_atom(false, name).ok()?.reply().ok().map(|r| r.atom)
    }

    impl Session {
        fn connect() -> Option<Self> {
            let (conn, screen) = RustConnection::connect(None).ok()?;
            let root = conn.setup().roots.get(screen)?.root;
            let atom_pid = intern(&conn, b"_NET_WM_PID")?;
            let atom_name = intern(&conn, b"_NET_WM_NAME")?;
            let atom_utf8 = intern(&conn, b"UTF8_STRING")?;
            conn.flush().ok()?;
            Some(Self {
                conn,
                root,
                atom_pid,
                atom_name,
                atom_utf8,
                main_window: MAIN_WINDOW.with(Cell::get),
                popup: NONE,
                keyboard_grabbed: false,
                layout: None,
                layout_at: None,
                raise_needed: false,
                watching_root: false,
                reported: false,
                cursor_confined: false,
                confine_cursor: false,
                resync_pointer: false,
                closed_popup: NONE,
                broken: false,
                last_assert: None,
                next_grab_try: None,
            })
        }

        fn screen_size(&self) -> Option<(u32, u32)> {
            self.conn
                .setup()
                .roots
                .iter()
                .find(|s| s.root == self.root)
                .map(|s| (u32::from(s.width_in_pixels), u32::from(s.height_in_pixels)))
        }

        /// Active outputs as rectangles in root coordinates, and which one
        /// RandR reports as primary.
        fn query_outputs(&mut self) -> Option<(Vec<(i32, i32, u32, u32)>, Option<usize>)> {
            let resources = get_screen_resources_current(&self.conn, self.root).ok()?.reply().ok()?;
            let primary = get_output_primary(&self.conn, self.root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.output)
                .unwrap_or(NONE);
            let mut outputs = Vec::new();
            let mut primary_index = None;
            for crtc in resources.crtcs {
                let info = get_crtc_info(&self.conn, crtc, resources.config_timestamp).ok()?.reply().ok()?;
                // An inactive CRTC has no mode and zero size.
                if info.width == 0 || info.height == 0 {
                    continue;
                }
                if primary != NONE && info.outputs.contains(&primary) {
                    primary_index = Some(outputs.len());
                }
                outputs.push((i32::from(info.x), i32::from(info.y), u32::from(info.width), u32::from(info.height)));
            }
            Some((outputs, primary_index))
        }

        /// Monitor layout, from the cache while it is fresh.
        fn layout(&mut self) -> Option<Layout> {
            if self.layout.is_some() && self.layout_at.is_some_and(|t| t.elapsed() < LAYOUT_INTERVAL) {
                return self.layout;
            }
            let screen = self.screen_size();
            let found = match self.query_outputs() {
                Some((outputs, primary_index)) => Layout::from_outputs(&outputs, primary_index, screen),
                // No RandR: the whole screen.
                None => screen.map(|(w, h)| Layout { virt: (0, 0, w, h), primary: center_of((0, 0, w, h)) }),
            };
            if found.is_some() {
                self.layout_at = Some(Instant::now());
            }
            self.layout = found.or(self.layout);
            self.layout
        }

        /// Bounding box of every active output in root coordinates.
        fn virtual_rect(&mut self) -> Option<(i32, i32, u32, u32)> {
            self.layout().map(|l| l.virt)
        }

        /// Center of the primary output (the one RandR reports as primary,
        /// otherwise the first active one) relative to the virtual screen.
        fn primary_relative(&mut self) -> Option<(f32, f32)> {
            self.layout().map(|l| l.relative(l.primary))
        }

        fn pid_of(&mut self, window: Window) -> Option<u32> {
            let reply = self
                .conn
                .get_property(false, window, self.atom_pid, AtomEnum::CARDINAL, 0, 4)
                .ok()?
                .reply()
                .ok()?;
            reply.value32().and_then(|mut values| values.next())
        }

        fn title_of(&mut self, window: Window) -> Option<String> {
            let reply = self
                .conn
                .get_property(false, window, self.atom_name, self.atom_utf8, 0, 256)
                .ok()?
                .reply()
                .ok()?;
            Some(String::from_utf8_lossy(&reply.value).into_owned())
        }

        fn is_popup(&mut self, window: Window) -> bool {
            window != self.main_window
                && self.pid_of(window) == Some(std::process::id())
                && self.title_of(window).as_deref() == Some(POPUP_TITLE)
        }

        /// The popup window among the root window's own children when the
        /// cached XID is gone (egui recreates the viewport for every
        /// popup). The popup is an override-redirect window, which no
        /// window manager reparents, so it is always a direct child of the
        /// root; only those are asked, from the top of the stack down (the
        /// popup is the window that was raised last). Every candidate is a
        /// round trip to the server: walking further down the tree asked
        /// thousands of windows on a real desktop and delayed the popup's
        /// first frame by seconds. Needs the main window's XID, or the
        /// main window (same title, same pid) would be mistaken for the
        /// popup.
        fn locate_popup(&mut self) -> Option<Window> {
            if self.main_window == NONE {
                return None;
            }
            if self.popup != NONE {
                if self.conn.get_geometry(self.popup).map(|c| c.reply().is_ok()).unwrap_or(false) {
                    return Some(self.popup);
                }
                self.popup = NONE;
                self.keyboard_grabbed = false;
            }
            let children = self
                .conn
                .query_tree(self.root)
                .ok()
                .and_then(|reply| reply.reply().ok())
                .map(|tree| tree.children)?;
            for child in children.into_iter().rev() {
                if self.is_popup(child) {
                    self.popup = child;
                    return Some(child);
                }
            }
            None
        }

        /// Nearest ancestor of `window` that is a direct child of the root
        /// (the frame a reparenting WM wraps the window in).
        fn top_level(&mut self, mut window: Window) -> Option<Window> {
            for _ in 0..8 {
                let tree = self.conn.query_tree(window).ok()?.reply().ok()?;
                if tree.parent == NONE || tree.parent == self.root {
                    return Some(window);
                }
                window = tree.parent;
            }
            Some(window)
        }

        fn has_focus(&mut self, window: Window) -> bool {
            self.conn
                .get_input_focus()
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.focus == window)
                .unwrap_or(true)
        }

        /// Take the keyboard grab. While we hold it, the WM's passive hotkey
        /// grabs (Alt+Tab, Alt+F4, ...) cannot activate and every key event
        /// is reported to *this* connection only, so `forward_keys` relays
        /// them to the popup window for winit's own X connection.
        fn try_grab(&mut self, window: Window) {
            let now = Instant::now();
            if !self.keyboard_grabbed {
                let reply = self
                    .conn
                    .grab_keyboard(true, window, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
                    .ok()
                    .map(|c| c.reply());
                match reply {
                    None | Some(Err(ReplyError::ConnectionError(_))) => self.broken = true,
                    // Refused by the server (the popup is not viewable, for
                    // example): tried again later.
                    Some(Err(ReplyError::X11Error(_))) => {}
                    Some(Ok(reply)) => self.keyboard_grabbed = reply.status == GrabStatus::SUCCESS,
                }
            }
            if !self.keyboard_grabbed {
                // Another client (a menu, the WM) holds a grab right now.
                self.next_grab_try = Some(now + GRAB_RETRY);
            }
        }

        /// Note a structure event reported on the root (see `connect`): a
        /// top-level window other than the popup was mapped or restacked, so
        /// it may now be above the popup.
        fn note_structure(&mut self, event: Window, window: Window) {
            if event == self.root && window != self.popup && window != NONE {
                self.raise_needed = true;
            }
        }

        /// Drop the events queued on this connection, relaying key events
        /// (which the grab delivers only to us) to winit's connection.
        fn forward_keys(&mut self) {
            loop {
                match self.conn.poll_for_event() {
                    Ok(Some(Event::KeyPress(mut key))) => {
                        key.event = self.popup;
                        if self
                            .conn
                            .send_event(false, self.popup, EventMask::KEY_PRESS, key)
                            .is_err()
                        {
                            self.broken = true;
                        }
                    }
                    Ok(Some(Event::KeyRelease(mut key))) => {
                        key.event = self.popup;
                        if self
                            .conn
                            .send_event(false, self.popup, EventMask::KEY_RELEASE, key)
                            .is_err()
                        {
                            self.broken = true;
                        }
                    }
                    Ok(Some(Event::MapNotify(e))) => self.note_structure(e.event, e.window),
                    Ok(Some(Event::ConfigureNotify(e))) => self.note_structure(e.event, e.window),
                    Ok(Some(Event::CirculateNotify(e))) => self.note_structure(e.event, e.window),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        self.broken = true;
                        break;
                    }
                }
            }
        }

        /// Discard the events queued on this connection (no popup to relay
        /// key events to).
        fn drain_events(&mut self) {
            while let Ok(Some(_)) = self.conn.poll_for_event() {}
        }

        /// Keep the popup above every other window, covering the whole
        /// virtual screen, owning the keyboard grab and the focus. Called on
        /// every frame of the popup. Returns true while the popup still has
        /// to be shown: it is created unmapped and mapped once its first
        /// frame is on screen (see `popup::render_popup`), and it can get no
        /// focus or grab before it is viewable.
        ///
        /// The popup is an override-redirect window: no window manager
        /// moves, resizes, restacks or decorates it, so its geometry is only
        /// corrected when it is actually wrong and it is raised only after
        /// another top-level window landed above it. Reconfiguring a window
        /// on a timer makes a compositor rebuild it, which shows as a
        /// flicker.
        fn enforce(&mut self) -> bool {
            let now = Instant::now();
            if !self.watching_root {
                // (see `connect`)
                let mask = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
                if self.conn.change_window_attributes(self.root, &mask).is_err()
                    || self.conn.flush().is_err()
                {
                    self.broken = true;
                }
                self.watching_root = true;
            }
            let Some(window) = self.locate_popup() else {
                // Not on the server yet: shown by the first frame anyway.
                return true;
            };
            // `map_state` tells whether the popup is shown; its size comes
            // from its geometry and its place on the virtual screen from its
            // translation to the root window (an override-redirect window is
            // a direct child of the root).
            let attrs = self
                .conn
                .get_window_attributes(window)
                .ok()
                .and_then(|c| c.reply().ok());
            let Some(attrs) = attrs else {
                // Gone (or unreadable): look for it again next frame.
                self.popup = NONE;
                return false;
            };
            if attrs.map_state != MapState::VIEWABLE {
                return true;
            }
            if !self.cursor_confined {
                // winit's confined grab needs a viewable window.
                self.cursor_confined = true;
                self.confine_cursor = true;
            }
            let geometry = self
                .conn
                .get_geometry(window)
                .ok()
                .and_then(|c| c.reply().ok());
            let origin = self
                .conn
                .translate_coordinates(window, self.root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok());
            let (Some(geometry), Some(origin)) = (geometry, origin) else {
                self.popup = NONE;
                return false;
            };
            let Some((vx, vy, vw, vh)) = self.virtual_rect() else { return false };
            if !self.reported {
                self.reported = true;
                let layout = self.layout().map(|l| {
                    format!(
                        "virtual screen {},{} {}x{}; primary monitor center {},{}",
                        l.virt.0, l.virt.1, l.virt.2, l.virt.3, l.primary.0, l.primary.1
                    )
                });
                crate::dlog!(
                    "Reminder: X11 popup window {window:#x} at {},{} {}x{}; {}",
                    origin.dst_x,
                    origin.dst_y,
                    geometry.width,
                    geometry.height,
                    layout.unwrap_or_else(|| "monitor layout unknown".to_string())
                );
            }

            let due = self.last_assert.is_none_or(|t| now.duration_since(t) >= ASSERT_INTERVAL);
            if due {
                // Periodically make sure the cached XID is still ours (XIDs
                // can be recycled) and re-assert the keyboard grab: the server
                // releases it silently when the popup becomes unviewable and
                // it cannot be queried.
                let cached = self.popup;
                if cached != NONE && !self.is_popup(cached) {
                    // The XID was recycled: forget it, look again next frame.
                    self.popup = NONE;
                    self.keyboard_grabbed = false;
                    return true;
                }
                self.keyboard_grabbed = false;
                self.last_assert = Some(now);
            }

            let bounds_ok = u32::from(geometry.width) == vw
                && u32::from(geometry.height) == vh
                && i32::from(origin.dst_x) == vx
                && i32::from(origin.dst_y) == vy;
            let raise = std::mem::take(&mut self.raise_needed);
            if !bounds_ok {
                let _ = self.conn.configure_window(
                    window,
                    &ConfigureWindowAux::new()
                        .x(vx)
                        .y(vy)
                        .width(vw)
                        .height(vh)
                        .stack_mode(StackMode::ABOVE),
                );
            } else if raise {
                let _ = self
                    .conn
                    .configure_window(window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
            }

            if !self.has_focus(window) {
                let _ = self.conn.set_input_focus(InputFocus::POINTER_ROOT, window, CURRENT_TIME);
            }
            if !self.keyboard_grabbed && self.next_grab_try.is_none_or(|t| now >= t) {
                self.try_grab(window);
            }
            if self.conn.flush().is_err() {
                self.broken = true;
                return false;
            }
            self.forward_keys();
            if self.conn.flush().is_err() {
                self.broken = true;
            }
            false
        }

        fn release(&mut self) {
            if self.keyboard_grabbed {
                let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
            }
            self.keyboard_grabbed = false;
            if self.popup != NONE {
                // egui destroys the popup window after this frame; only then
                // does the pointer reach the main window again.
                self.closed_popup = self.popup;
                self.resync_pointer = true;
            }
            self.popup = NONE;
            self.layout = None;
            self.layout_at = None;
            self.raise_needed = false;
            self.reported = false;
            self.cursor_confined = false;
            self.confine_cursor = false;
            self.next_grab_try = None;
            self.last_assert = None;
            if self.watching_root {
                // Stop watching the root while no popup is up: nothing would
                // read the events and they would pile up.
                let mask = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
                let _ = self.conn.change_window_attributes(self.root, &mask);
                self.watching_root = false;
                self.drain_events();
            }
            if self.conn.flush().is_err() {
                self.broken = true;
            }
        }

        /// Called on every main window frame after a popup session.
        ///
        /// winit reports a pointer position to egui only for a motion event
        /// whose position differs from the last *motion* it recorded for that
        /// window, and the position it reports when the pointer enters the
        /// window again (after the popup closed) is not recorded as one. So
        /// the first motion that ends exactly where the pointer was before
        /// the popup (the same button clicked again) is dropped, and egui
        /// takes the click at the position where the popup was closed.
        /// This needs a pointer that jumps, not one that moves (xdotool, a
        /// remote desktop), but it is cheap to rule out: a one pixel move
        /// and back makes winit record the real position.
        fn resync_pointer(&mut self) -> bool {
            if !self.resync_pointer {
                return false;
            }
            if self.closed_popup != NONE {
                // Also false for an XID that was recycled in the meantime.
                let still_shown = self
                    .conn
                    .get_geometry(self.closed_popup)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .is_some_and(|_| self.is_popup(self.closed_popup));
                if still_shown {
                    return true;
                }
                self.closed_popup = NONE;
            }
            self.resync_pointer = false;
            if self.main_window == NONE {
                return false;
            }
            let pointer = match self.conn.query_pointer(self.root).ok().and_then(|c| c.reply().ok()) {
                Some(reply) => reply,
                None => return false,
            };
            let origin = match self
                .conn
                .translate_coordinates(self.main_window, self.root, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
            {
                Some(reply) => reply,
                None => return false,
            };
            let Some(frame) = self.top_level(self.main_window) else {
                return false;
            };
            let Some((width, height)) = self
                .conn
                .get_geometry(self.main_window)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|g| (i32::from(g.width), i32::from(g.height)))
            else {
                return false;
            };
            // Only a pointer over the main window itself gets its position
            // reported through the enter event; elsewhere the next real
            // motion does it.
            let (x, y) = (i32::from(pointer.root_x), i32::from(pointer.root_y));
            let (left, top) = (i32::from(origin.dst_x), i32::from(origin.dst_y));
            let (right, bottom) = (left + width, top + height);
            if pointer.child != frame || x < left || y < top || x >= right || y >= bottom {
                return false;
            }
            let step = if x + 1 < right { 1 } else { -1 };
            for dest_x in [x + step, x] {
                let _ = self
                    .conn
                    .warp_pointer(NONE, NONE, 0, 0, 0, 0, dest_x as i16, y as i16);
            }
            if self.conn.flush().is_err() {
                self.broken = true;
            }
            false
        }
    }

    /// Mirrors winit's backend choice: Wayland when `WAYLAND_DISPLAY` or
    /// `WAYLAND_SOCKET` is set, otherwise X11 when `DISPLAY` is set. The X11
    /// overlay only applies to the X11 backend; on Wayland the popup is
    /// shown on the primary monitor by a helper process (`popup_host`).
    fn x11_session() -> bool {
        fn set(key: &str) -> bool {
            std::env::var_os(key).map(|v| !v.is_empty()).unwrap_or(false)
        }
        !set("WAYLAND_DISPLAY") && !set("WAYLAND_SOCKET") && set("DISPLAY")
    }

    /// Run `f` on the thread's X connection, connecting on first use.
    fn with_session<R>(f: impl FnOnce(&mut Session) -> R) -> Option<R> {
        if !x11_session() {
            return None;
        }
        SESSION.with(|slot| {
            if slot.borrow().is_none() {
                *slot.borrow_mut() = Session::connect();
            }
            let result = slot.borrow_mut().as_mut().map(f);
            if slot.borrow().as_ref().is_some_and(|s| s.broken) {
                *slot.borrow_mut() = None;
                return None;
            }
            result
        })
    }

    /// Remembers the main window's XID so the popup search can skip it.
    pub fn set_main_window(window: u32) {
        MAIN_WINDOW.with(|slot| slot.set(window));
        let _ = with_session(|s| s.main_window = window);
    }

    /// True when the app runs on the X11 backend (see `x11_session`).
    pub fn is_x11() -> bool {
        x11_session()
    }

    /// Logical desktop rectangle (in egui points) that covers every monitor.
    /// The popup viewport spans this whole area so the backdrop and
    /// hit-testing cover all displays, while clicks on the backdrop are
    /// simply ignored.
    pub fn viewport_rect(ppp: f32) -> Option<(Pos2, Vec2)> {
        let (x, y, w, h) = with_session(|s| s.virtual_rect())??;
        let ppp = ppp.max(0.25);
        Some((
            Pos2::new(x as f32 / ppp, y as f32 / ppp),
            Vec2::new(w as f32 / ppp, h as f32 / ppp),
        ))
    }

    /// Center of the primary monitor expressed in the popup viewport's
    /// coordinate space.
    pub fn primary_center(screen: Rect) -> Pos2 {
        // The viewport spans the virtual screen exactly, so the center is the
        // same share of the way across both.
        match with_session(|s| s.primary_relative()) {
            Some(Some((rel_x, rel_y))) => Pos2::new(
                screen.left() + screen.width() * rel_x,
                screen.top() + screen.height() * rel_y,
            ),
            _ => screen.center(),
        }
    }

    /// Keep the popup above every other window, sized to the entire virtual
    /// desktop (all monitors), holding the keyboard, and with the focus (so
    /// Alt+Tab or clicking another app cannot take over). Returns true while
    /// the popup still has to be shown (its first frame is not on screen yet).
    ///
    /// Without an X11 session (Wayland, or a failed X connection) there is
    /// nothing to enforce: the window is shown by its first frame, which is
    /// asked for once per popup session (`show_pending`) so that it is never
    /// left unmapped.
    pub fn enforce_popup() -> bool {
        with_session(|s| s.enforce()).unwrap_or_else(show_pending)
    }

    /// Without an X connection nothing can tell when the popup window is
    /// mapped, so the first frame of a popup session asks to show it. Asked
    /// for on every frame it would keep the window repainting at full rate
    /// (a viewport command requests an immediate repaint), so this is true
    /// once per popup session and set again by `release`.
    fn show_pending() -> bool {
        SHOW_PENDING.with(|pending| pending.replace(false))
    }

    /// Whether the pointer has to be confined to the popup in this frame:
    /// true once per popup session, after its window first became viewable.
    pub fn take_confine_cursor() -> bool {
        with_session(|s| std::mem::take(&mut s.confine_cursor)).unwrap_or(false)
    }

    /// Drop the grabs when the last popup closes.
    pub fn release() {
        SHOW_PENDING.with(|pending| pending.set(true));
        let _ = with_session(|s| s.release());
    }

    /// Call on every frame of the main window: completes the popup session
    /// once the popup window is gone (see `Session::resync_pointer`).
    /// Returns true while that is still pending.
    pub fn after_popup() -> bool {
        with_session(|s| s.resync_pointer()).unwrap_or(false)
    }

    #[cfg(test)]
    mod tests {
        use super::{bounds_of, center_of, Layout};

        #[test]
        fn the_virtual_screen_bounding_box_ignores_outputs_that_are_off() {
            let outputs = [(0, 0, 1920, 1080), (1920, -200, 2560, 1440), (5000, 0, 0, 0)];
            // y spans -200..1240 on the second output and 0..1080 on the first.
            assert_eq!(bounds_of(&outputs), Some((0, -200, 4480, 1440)));
            assert_eq!(bounds_of(&[(0, 0, 0, 0)]), None);
            assert_eq!(bounds_of(&[]), None);
        }

        #[test]
        fn the_layout_spans_every_output_and_centers_on_the_primary_one() {
            // Primary on the right of and above the first output.
            let outputs = [(0, 200, 1920, 1080), (-1280, 0, 1280, 1024), (1920, 200, 1920, 1080)];
            let layout = Layout::from_outputs(&outputs, Some(2), Some((800, 600))).expect("layout");
            assert_eq!(layout.virt, (-1280, 0, 5120, 1280));
            // The output RandR calls primary, not the first or the middle one.
            assert_eq!(layout.primary, (2880, 740));
            assert_eq!(layout.relative(layout.primary), (0.8125, 0.578125));
            // Top-left corner of the virtual screen, its center and its far corner.
            assert_eq!(layout.relative((-1280, 0)), (0.0, 0.0));
            assert_eq!(layout.relative((1280, 640)), (0.5, 0.5));
            assert_eq!(layout.relative((3840, 1280)), (1.0, 1.0));
            // A point outside stays at the edge.
            assert_eq!(layout.relative((9999, -9999)), (1.0, 0.0));

            // Without a primary output the first active one is used.
            let layout = Layout::from_outputs(&outputs, None, Some((800, 600))).expect("layout");
            assert_eq!(layout.primary, center_of(outputs[0]));
        }

        #[test]
        fn without_an_active_output_the_whole_screen_is_the_layout() {
            let layout = Layout::from_outputs(&[(0, 0, 0, 0)], None, Some((1920, 1200))).expect("layout");
            assert_eq!(layout.virt, (0, 0, 1920, 1200));
            assert_eq!(layout.primary, (960, 600));
            assert_eq!(layout.relative(layout.primary), (0.5, 0.5));
            assert!(Layout::from_outputs(&[], None, None).is_none());
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod overlay {
    use egui::{Pos2, Rect};

    pub fn viewport_rect(_ppp: f32) -> Option<(Pos2, egui::Vec2)> {
        None
    }
    pub fn primary_center(screen: Rect) -> Pos2 {
        screen.center()
    }
    pub fn enforce_popup() -> bool {
        false
    }
}

/// Finishes the popup session on the main window (X11 only). Returns true
/// while that still needs the window to keep painting.
#[cfg(target_os = "linux")]
pub fn after_popup() -> bool {
    overlay::after_popup()
}

#[cfg(not(target_os = "linux"))]
pub fn after_popup() -> bool {
    false
}

/// Whether the pointer has to be confined to the popup now (X11 only: once
/// per popup session, after its window first became viewable).
#[cfg(target_os = "linux")]
pub fn confine_cursor() -> bool {
    overlay::is_x11() && overlay::take_confine_cursor()
}

/// Remembers the native handle of the main window so the X11 overlay can
/// tell the popup viewport apart from it.
#[cfg(target_os = "linux")]
pub fn register_main_window(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    let xid = match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Xlib(h)) => match u32::try_from(h.window) {
            Ok(xid) => xid,
            Err(_) => return,
        },
        Ok(RawWindowHandle::Xcb(h)) => h.window.get(),
        _ => return,
    };
    overlay::set_main_window(xid);
}

#[cfg(not(target_os = "linux"))]
pub fn register_main_window(_cc: &eframe::CreationContext<'_>) {}

/// Whether the popup is shown by a helper process (`popup_host`): only on
/// Wayland, where the main window may get no frame while the popup is up.
#[cfg(target_os = "linux")]
pub fn runs_in_helper() -> bool {
    !overlay::is_x11()
}

#[cfg(not(target_os = "linux"))]
pub fn runs_in_helper() -> bool {
    false
}

/// True when the app runs on the Wayland backend (see `overlay::is_x11`).
/// winit can neither hide a window there nor restore a minimized one.
#[cfg(target_os = "linux")]
pub fn is_wayland() -> bool {
    !overlay::is_x11()
}

#[cfg(not(target_os = "linux"))]
pub fn is_wayland() -> bool {
    false
}

#[cfg(target_os = "linux")]
pub fn unlock_cursor() {
    overlay::release();
}

#[cfg(not(target_os = "linux"))]
pub fn unlock_cursor() {}

pub fn popup_viewport_id() -> ViewportId {
    ViewportId::from_hash_of("reminder_popup")
}

pub fn clamp_display_ms(ms: i64) -> i64 {
    ms.clamp(POPUP_MIN_MS, POPUP_MAX_MS)
}

#[derive(Clone)]
pub struct ActivePopup {
    pub reminder: Reminder,
    /// When the popup was activated (the reminder fired): its intro
    /// animation runs from here.
    pub start_at_ms: i64,
    pub display_ms: i64,
    /// When the popup window was first on screen: its display time (the
    /// countdown, the progress bar and the moment it closes) counts from
    /// here, so both start full however long the window took to appear.
    /// None until the window is shown.
    pub shown_at_ms: Option<i64>,
}

impl ActivePopup {
    /// The display time gone by at `now`.
    pub fn elapsed_ms(&self, now: i64) -> i64 {
        (now - self.shown_at_ms.unwrap_or(self.start_at_ms)).max(0)
    }

    /// When the display time is over.
    pub fn deadline_ms(&self) -> i64 {
        self.shown_at_ms.unwrap_or(self.start_at_ms) + self.display_ms
    }
}

#[derive(Default)]
pub struct PopupState {
    pub active: Option<ActivePopup>,
    pub queue: VecDeque<Reminder>,
}

impl PopupState {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// The popup window is on screen (called from the first frame painted
    /// after it was mapped): its display time starts now, so the countdown
    /// and the progress bar start full however long the window took to
    /// appear. Only once per popup, and not once its display time has run
    /// out (the popup is being closed then).
    pub fn mark_shown(&mut self, now: i64) {
        if let Some(active) = self.active.as_mut() {
            if active.shown_at_ms.is_none() && active.elapsed_ms(now) < active.display_ms {
                active.shown_at_ms = Some(now);
            }
        }
    }

    fn activate(&mut self, reminder: Reminder, now: i64) {
        let display_ms = clamp_display_ms(reminder.config.display_ms);
        self.active = Some(ActivePopup {
            reminder,
            start_at_ms: now,
            display_ms,
            shown_at_ms: None,
        });

    }

    pub fn show(&mut self, reminder: Reminder, now: i64) {
        if self.active.is_some() {
            self.queue.push_back(reminder);
        } else {
            self.activate(reminder, now);
        }
    }

    /// Preview preempts the current popup and drops any queued popups.
    pub fn preview(&mut self, config: ReminderConfig, now: i64) {
        self.queue.clear();
        let reminder = Reminder {
            id: format!("preview-{}", uuid::Uuid::new_v4()),
            created_at: now,
            enabled: true,
            schedule: ReminderSchedule::Interval { interval_ms: 86_400_000 },
            config,
        };
        self.activate(reminder, now);
    }

    pub fn dismiss(&mut self, now: i64) {
        self.active = None;
        if let Some(next) = self.queue.pop_front() {
            self.activate(next, now);
        } else {
            unlock_cursor();
        }
    }

    /// Auto-close the active popup once its display duration has elapsed.
    /// Returns true if the active popup changed.
    pub fn tick(&mut self, now: i64) -> bool {
        self.tick_with_grace(now, 0)
    }

    /// Auto-close the active popup once its display duration plus
    /// `grace_ms` has elapsed (the main process leaves a popup that a
    /// helper process shows to the helper's own display time, which starts
    /// when its window is on screen, and only stops a helper that
    /// overstays).
    pub fn tick_with_grace(&mut self, now: i64, grace_ms: i64) -> bool {
        let mut changed = false;
        if let Some(active) = &self.active {
            if active.elapsed_ms(now) >= active.display_ms + grace_ms {
                self.dismiss(now);
                changed = true;
            }
        }
        changed
    }

    pub fn next_deadline_ms(&self) -> Option<i64> {
        self.active.as_ref().map(ActivePopup::deadline_ms)
    }
}

/// How long the popup takes to fade in (backdrop and card).
pub(crate) const FADE_IN_MS: i64 = 180;

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn fmt_countdown(remain_ms: i64) -> String {
    if remain_ms <= 0 {
        return "00:00".to_string();
    }
    let s = (remain_ms + 999) / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn layout_sp(
    p: &Painter,
    text: &str,
    size: f32,
    family: FontFamily,
    color: Color32,
    spacing: f32,
    line_height: Option<f32>,
    wrap_width: f32,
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
    p.layout_job(job)
}

/// Popup state shared between the main window and the popup window.
pub type SharedPopup = Arc<Mutex<PopupState>>;

/// Whether the Wayland compositor must show the windows beneath the popup.
///
/// The xdg-shell protocol makes a compositor paint a black background under a
/// fullscreen window that is not opaque, so a see-through popup cannot be
/// fullscreen there. The window is then a plain window as large as its monitor
/// instead. On GNOME (Mutter) that is wanted: its black background makes the
/// popup look like a black screen; the window then stays below GNOME's top
/// bar and cannot be put on a chosen monitor (the protocol has no way to move
/// a window), so other compositors keep the fullscreen window.
pub fn see_through_wayland() -> bool {
    is_wayland()
        && ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP"].iter().any(|var| {
            std::env::var(var)
                .map(|value| value.to_ascii_lowercase().contains("gnome"))
                .unwrap_or(false)
        })
}

/// Whether the see-through popup is asked to be one window covering every
/// output (`REMINDER_SPAN_WINDOW` set) instead of a see-through one on
/// primary monitor and fullscreen, black ones on the others. Off by
/// default: a compositor does not tell a window where it put it, and on
/// GNOME (a landscape monitor next to a portrait one) the window was not
/// where the card and the dim were computed for, so the card was not
/// centred on the primary monitor and the other one stayed uncovered.
#[cfg(target_os = "linux")]
pub fn span_window() -> bool {
    std::env::var_os("REMINDER_SPAN_WINDOW").is_some()
}

/// The popup's window: borderless, transparent, always on top, covering the
/// whole virtual screen (or fullscreen where the screen cannot be measured).
///
/// The builder must be the same on every frame of a popup: egui only turns
/// the fields that changed into viewport commands, and a differing field
/// (such as `visible`) would be applied again and again.
pub fn popup_viewport_builder(
    pixels_per_point: f32,
    icon: Option<std::sync::Arc<egui::IconData>>,
) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title("Reminder")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_resizable(false)
        .with_active(true)
        .with_taskbar(true);
    #[cfg(target_os = "linux")]
    {
        builder = builder.with_app_id(crate::APP_ID);
    }
    match overlay::viewport_rect(pixels_per_point) {
        Some((pos, size)) => {
            builder = builder
                .with_fullscreen(false)
                .with_clamp_size_to_monitor_size(false)
                .with_position(pos)
                .with_inner_size(size);
            // The window is created hidden, so that its first frame (painted
            // at the right size and place already) is on screen when it
            // appears (`render_popup` shows it). On Windows this is also
            // what lets `overlay` switch the animation Windows plays for a
            // window that shows up off before the window first shows: set
            // on a window that is already on screen, it comes too late.
            builder = builder.with_visible(false);
            #[cfg(target_os = "linux")]
            {
                // X11: no window manager manages the window (see `overlay`).
                builder = builder.with_override_redirect(true);
            }
        }
        None if see_through_wayland() => {
            // A plain window as large as the largest monitor from its
            // creation, instead of a fullscreen one: the first frame is
            // painted at that size already, so the window never appears
            // smaller (the part of the screen a compositor leaves to its
            // bar or a dock) and then grows. eframe clamps the size asked
            // for to the largest monitor. It is sized again when the
            // compositor keeps it smaller than its monitor (a scale that is
            // not a whole number), see `PopupWorker::enforce_fullscreen`.
            builder = builder
                .with_fullscreen(false)
                .with_inner_size([16384.0, 16384.0]);
        }
        None => {
            builder = builder.with_fullscreen(true);
        }
    }
    if let Some(icon) = icon {
        builder = builder.with_icon(icon);
    }
    builder
}

/// How the popup window asks to be painted: at full rate while the intro
/// animation plays, then at 30 fps so the progress bar, the blinking of the
/// last seconds and the countdown move smoothly.
pub(crate) fn repaint_delay(elapsed_ms: i64, _remain_ms: i64) -> Option<Duration> {
    const INTRO_MS: i64 = 450;
    /// ~30 fps: the progress bar is 478 pt wide over 60 s (8 pt/s), so a
    /// 33 ms step moves it by a quarter of a point; the earlier 100/250 ms
    /// steps (4-10 fps) made it jump.
    const STEP_MS: u64 = 33;
    if elapsed_ms < INTRO_MS {
        None
    } else {
        Some(Duration::from_millis(STEP_MS))
    }
}

/// Setup run before every popup frame. Returns true while the popup window
/// still has to be shown (X11: it is created unmapped and mapped once its
/// first frame is on screen, see `render_popup`).
pub(crate) fn popup_frame_setup(cctx: &Context) -> bool {
    // Alt+F4 must not tear down the overlay; only ✕/Esc/timeout dismiss it.
    if cctx.input(|i| i.viewport().close_requested()) {
        cctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }
    let unshown = overlay::enforce_popup();
    // Pointer: winit's own confined grab, so winit keeps receiving the
    // events. The popup covers the whole virtual screen, so confining the
    // cursor to it leaves the mouse free to move on every monitor while
    // clicks cannot reach other windows. Asked for once per popup session,
    // once the window is viewable (winit's grab needs that): a viewport
    // command asks for an immediate repaint, so one on every frame would
    // keep the window repainting at full rate.
    #[cfg(target_os = "linux")]
    if confine_cursor() {
        cctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::viewport::CursorGrab::Confined,
        ));
    }
    unshown
}

/// Above this, a frame took long enough that the renderer (a virtual
/// machine without 3D acceleration, a software rasterizer) should not be
/// asked for the next one right away (see `slow_down_repaint`).
/// capacity instead of painting back to back.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const SLOW_FRAME_MS: i64 = 60;

/// Asks for the next popup frame after a slow one and returns the wait: about
/// twice the time the frame took, so a slow renderer stays below half of its
/// capacity instead of painting back to back.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn slow_down_repaint(cctx: &Context, frame_ms: i64) -> Duration {
    let wait = Duration::from_millis((frame_ms * 2).clamp(SLOW_FRAME_MS * 2, 400) as u64);
    cctx.request_repaint_after(wait);
    wait
}

/// Asks for the next popup frame (see `repaint_delay`).
pub(crate) fn request_popup_repaint(cctx: &Context, elapsed_ms: i64, remain_ms: i64) {
    match repaint_delay(elapsed_ms, remain_ms) {
        Some(delay) => cctx.request_repaint_after(delay),
        None => cctx.request_repaint(),
    }
}

/// Asks for the next frame of a helper that only draws the dim backdrop on
/// another monitor: the popup's fade-in while it plays, then one wake-up
/// when the display time ends (there is no card or progress bar to animate).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn request_dim_repaint(cctx: &Context, elapsed_ms: i64, remain_ms: i64) -> u64 {
    const FADE_MS: i64 = 450;
    if elapsed_ms < FADE_MS {
        cctx.request_repaint();
        0
    } else {
        let wait = remain_ms.max(0) as u64;
        cctx.request_repaint_after(Duration::from_millis(wait));
        wait
    }
}

/// Show the popup in an *immediate* viewport, painted inside the main
/// window's pass. Returns true while there is still something to show (popup
/// active before rendering).
///
/// Not used on Wayland, where the main window may not get to run a pass
/// while the popup is up: `popup_host` shows the popup in a helper process
/// there instead.
pub fn render_popup(
    ctx: &Context,
    popup: &SharedPopup,
    icons: &Arc<IconSet>,
    icon: Option<std::sync::Arc<egui::IconData>>,
) -> bool {
    let mut popup = popup.lock().unwrap_or_else(|e| e.into_inner());
    if popup.active.is_none() {
        unlock_cursor();
        return false;
    }
    let now = now_ms();

    let builder = popup_viewport_builder(ctx.pixels_per_point(), icon);
    let dismissed = ctx.show_viewport_immediate(popup_viewport_id(), builder, |ui, _class| {
        let cctx = ui.ctx().clone();
        let unshown = popup_frame_setup(&cctx);
        if !unshown {
            // The window has been on screen since the frame that showed it
            // (see `popup_frame_setup`): its display time starts in this
            // frame, not when the reminder fired, so the countdown and the
            // progress bar start full however long the window took to
            // appear.
            popup.mark_shown(now);
        }
        let close = draw_popup(&cctx, ui, &mut popup, icons, true, None);
        if unshown {
            // Viewport commands run after this frame has been swapped, so
            // the window appears with its first frame on screen.
            cctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        if let Some(active) = popup.active.as_ref() {
            let elapsed = (now - active.start_at_ms).max(0);
            let remain = (active.display_ms - active.elapsed_ms(now)).max(0);
            request_popup_repaint(&cctx, elapsed, remain);
        }
        close
    });

    if dismissed {
        popup.dismiss(now_ms());
    }
    // Fallback: if the popup expired while rendering, advance as well.
    popup.tick(now_ms());
    if !popup.is_active() {
        unlock_cursor();
    }

    true
}

/// The popup the Wayland helper process shows (`popup_host`): the active
/// reminder, reduced to what the popup paints. The helper starts its own
/// timer when its window appears, shortened by the time already spent, so
/// its fade-in plays and it ends on the same instant as the main window's
/// timer. `monitor` is the compositor output the helper's window covers: the
/// primary monitor's index for the helper that draws the card (`card`), every
/// other output for the helpers that only dim it (so clicks there cannot
/// reach the windows underneath).
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PopupJob {
    pub config: ReminderConfig,
    pub display_ms: i64,
    #[serde(default)]
    pub monitor: usize,
    #[serde(default = "default_card")]
    pub card: bool,
    /// Whether the helper waits for the main process to let it show its
    /// window, so that the windows on every output appear together.
    #[serde(default)]
    pub hold: bool,
    /// The size of a window covering every output and the centre of the
    /// primary output in it (`None`: a window on one output).
    #[serde(default)]
    pub span: Option<([f32; 2], [f32; 4])>,
}

/// A job whose window covers every output: `size` is the window's size
/// and `primary` the primary output's rectangle in it (`x y w h`), where
/// the card goes.
#[cfg(target_os = "linux")]
impl PopupJob {
    pub fn spanned(mut self, size: [f32; 2], primary: [f32; 4]) -> Self {
        self.span = Some((size, primary));
        self
    }
}

#[cfg(target_os = "linux")]
fn default_card() -> bool {
    true
}

#[cfg(target_os = "linux")]
impl PopupJob {
    pub fn new(active: &ActivePopup, now: i64, monitor: usize, card: bool) -> Self {
        let elapsed = active.elapsed_ms(now).clamp(0, active.display_ms);
        Self {
            config: active.reminder.config.clone(),
            display_ms: active.display_ms - elapsed,
            monitor,
            card,
            hold: false,
            span: None,
        }
    }

    /// The popup state for a helper that starts showing the job now.
    pub fn into_popup_state(self, now: i64) -> PopupState {
        PopupState {
            active: Some(ActivePopup {
                reminder: Reminder {
                    id: format!("popup-{}", uuid::Uuid::new_v4()),
                    created_at: now,
                    enabled: true,
                    schedule: ReminderSchedule::Interval {
                        interval_ms: 86_400_000,
                    },
                    config: self.config,
                },
                start_at_ms: now,
                display_ms: self.display_ms,
                shown_at_ms: None,
            }),
            queue: VecDeque::new(),
        }
    }
}

/// Coverage of the card's rounded bottom edge over the progress bar, in
/// the bar's own coordinates: `x` runs from the card's inner-left edge
/// (inside the border) to its inner-right edge, i.e. over `bar_w`, the
/// card's inner width; `y` runs from the top of the bar (0) to its bottom
/// (`progress_h`). The track and the fill are clipped by it, like
/// `overflow: hidden` on the card.
fn bar_clip_coverage(x: f32, y: f32, bar_w: f32, inner_h: f32, progress_h: f32) -> f32 {
    theme::rounded_rect_coverage(
        x,
        inner_h - progress_h + y,
        bar_w,
        inner_h,
        [0.0, 0.0, 17.0, 17.0],
    )
}

/// Paint the popup card. Returns true if the user asked to close it (Esc or ✕).
/// With `card` false only the dim backdrop is painted (a helper covering a
/// secondary monitor), and only Esc closes the popup.
pub(crate) fn draw_popup(
    cctx: &Context,
    ui: &Ui,
    popup: &mut PopupState,
    icons: &IconSet,
    card: bool,
    // Centre of the primary output in the window (`None`: the window
    // covers only that output, the card goes to its centre).
    center: Option<egui::Pos2>,
) -> bool {
    let screen = cctx.content_rect();
    let card_center = center.unwrap_or_else(|| overlay::primary_center(screen));
    let now = now_ms();
    let Some(active) = popup.active.as_ref() else {
        return false;
    };
    let elapsed = (now - active.start_at_ms).max(0);
    let fade = ((elapsed as f32) / FADE_IN_MS as f32).clamp(0.0, 1.0);
    let fade = ease_out(fade);

    // Backdrop
    let backdrop = ui.painter().clone().with_clip_rect(screen);
    // The dim is 60 % opaque: the windows beneath show through at 40 %.
    // The dim is 75 % opaque: the windows beneath show through at 25 %.
    backdrop.rect_filled(screen, CornerRadius::ZERO, theme::rgba(0, 0, 0, (0.75 * fade * 255.0) as u8));
    if !card {
        // Dimming helper for another monitor: no card, no ✕ button; a click
        // anywhere on that monitor is swallowed (the surface covers it) and
        // Esc closes the popup like on the primary one.
        return cctx.input(|i| i.key_pressed(egui::Key::Escape));
    }

    let card_w = (screen.width() - 32.0).clamp(300.0, 480.0);
    let border = 1.0_f32;
    let pad_x = 28.0;
    let pad_top = 24.0;
    let pad_bottom = 24.0;
    let inner_w = (card_w - border * 2.0 - pad_x * 2.0).max(40.0);

    // Measure text so the card grows with wrapped content.
    let measure_painter = ui.painter().clone();
    let msg = if active.reminder.config.message.is_empty() {
        "Thông điệp nhắc nhở".to_string()
    } else {
        active.reminder.config.message.clone()
    };

    // Header: icon + uppercase label.
    let known_icon = crate::icons::ICONS.iter().find(|i| i.id == active.reminder.config.icon);
    let (icon_name, header_label): (&str, String) = match known_icon {
        Some(def) => (def.id, def.label.to_string()),
        None => ("bolt", "Incoming Sync".to_string()),
    };
    let header_color = theme::rgba(173, 198, 255, 140);
    let header_g = layout_sp(
        &measure_painter,
        &header_label.to_uppercase(),
        11.0,
        theme::bold(),
        header_color,
        1.32,
        None,
        (inner_w - 28.0).max(40.0),
    );
    let msg_g = layout_sp(
        &measure_painter,
        &msg,
        24.0,
        theme::bold(),
        theme::TEXT,
        -0.24,
        Some(32.4),
        inner_w,
    );
    let msg_h = msg_g.size().y.max(32.4);

    let time_label = "THỜI GIAN HIỆN TẠI";
    let time_label_color = theme::rgba(173, 198, 255, 102);
    let time_label_g = layout_sp(
        &measure_painter,
        time_label,
        11.0,
        theme::semibold(),
        time_label_color,
        1.1,
        None,
        inner_w,
    );
    let clock = chrono::Local::now().format("%H:%M").to_string();
    let clock_color = theme::rgba(218, 226, 253, 217);
    let clock_g = layout_sp(
        &measure_painter,
        &clock,
        32.0,
        theme::light(),
        clock_color,
        -0.64,
        Some(32.0),
        inner_w,
    );
    // The display time counts from the moment the window is on screen.
    let remain = (active.display_ms - active.elapsed_ms(now)).max(0);
    let countdown = fmt_countdown(remain);
    let urgent = remain <= 10_000;
    let cd_color = if urgent {
        let phase = (now.rem_euclid(600) as f32) / 600.0;
        let wave = 1.0 - (2.0 * (phase - 0.5)).abs(); // 0..1 triangle
        let alpha = 1.0 - 0.7 * wave;
        theme::rgba(255, 96, 96, (alpha * 255.0) as u8)
    } else {
        theme::rgba(173, 198, 255, 89)
    };
    let countdown_g = layout_sp(
        &measure_painter,
        &countdown,
        11.0,
        theme::semibold(),
        cd_color,
        0.66,
        None,
        inner_w,
    );
    let hint = "Esc hoặc ✕ để đóng";
    let hint_color = theme::rgba(173, 198, 255, 51);
    let hint_g = layout_sp(
        &measure_painter,
        hint,
        12.0,
        theme::regular(),
        hint_color,
        0.48,
        None,
        inner_w,
    );

    let header_h = 20.0;
    let header_mb = 14.0;
    let msg_mb = 24.0;
    let clock_h = 32.0;
    let progress_h = 4.0;
    let bottom_h = time_label_g.size().y + 4.0 + clock_h + 2.0 + countdown_g.size().y;
    let mut card_h = border * 2.0
        + pad_top
        + header_h
        + header_mb
        + msg_h
        + msg_mb
        + bottom_h
        + pad_bottom
        + progress_h;
    let max_card_h = (screen.height() - 32.0).max(160.0);
    if card_h > max_card_h {
        card_h = max_card_h;
    }

    let card_rect = Rect::from_center_size(card_center, Vec2::new(card_w, card_h));

    // Dedicated layer so the whole card fades in as one (opacity only: it
    // does not scale or move).
    let layer = LayerId::new(Order::Foreground, Id::unique("popup_card"));
    let mut p = cctx.layer_painter(layer);
    p.set_clip_rect(screen);
    p.multiply_opacity(fade.max(0.0));

    // Shadow (two CSS layers)
    theme::box_shadow(&p, card_rect, 18.0, Vec2::new(0.0, 8.0), 32.0, 0.0, theme::rgba(0, 0, 0, 153));
    theme::box_shadow(&p, card_rect, 18.0, Vec2::new(0.0, 32.0), 80.0, 0.0, theme::rgba(0, 0, 0, 140));

    // Card background + border + inset highlight
    p.rect_filled(card_rect, theme::cr(18.0), Color32::from_rgb(0x13, 0x1B, 0x2E));
    p.rect_stroke(card_rect, theme::cr(18.0), Stroke::new(border, theme::rgba(173, 198, 255, 36)), egui::StrokeKind::Inside);
    let inset = card_rect.shrink(border);
    p.rect_stroke(inset, theme::cr(17.0), Stroke::new(1.0, theme::rgba(255, 255, 255, 13)), egui::StrokeKind::Inside);

    let x0 = card_rect.left() + border + pad_x;
    let y0 = card_rect.top() + border + pad_top;

    // Header: icon + uppercase label
    let header_icon_rect = Rect::from_min_size(Pos2::new(x0, y0), Vec2::splat(20.0));
    icons.draw(&p, icon_name, header_icon_rect, theme::ACCENT);
    let header_top = y0 + (header_h - header_g.size().y) / 2.0;
    p.galley(Pos2::new(x0 + 28.0, header_top), header_g, header_color);

    // Message
    let msg_top = y0 + header_h + header_mb;
    let msg_bottom = (msg_top + msg_h).min(card_rect.bottom() - border - progress_h - pad_bottom);
    let mut msg_painter = p.clone();
    msg_painter.set_clip_rect(Rect::from_min_max(
        Pos2::new(x0, msg_top),
        Pos2::new(x0 + inner_w, msg_bottom.max(msg_top)),
    ));
    msg_painter.galley(Pos2::new(x0, msg_top), msg_g, theme::TEXT);

    // Bottom row
    let bottom_top = msg_top + msg_h + msg_mb;
    let clock_top = bottom_top + time_label_g.size().y + 4.0;
    p.galley(Pos2::new(x0, bottom_top), time_label_g, time_label_color);
    p.galley(Pos2::new(x0, clock_top), clock_g, clock_color);

    let countdown_top = clock_top + clock_h + 2.0;
    p.galley(Pos2::new(x0, countdown_top), countdown_g, cd_color);

    // Hint bottom-right (align-self: flex-end; padding-bottom: 2px)
    let hint_x = card_rect.right() - border - pad_x - hint_g.size().x;
    let hint_y = bottom_top + bottom_h - 2.0 - hint_g.size().y;
    p.galley(Pos2::new(hint_x, hint_y), hint_g, hint_color);

    // Close button
    let close_rect = Rect::from_min_size(
        Pos2::new(card_rect.right() - border - 14.0 - 20.0, card_rect.top() + border + 14.0),
        Vec2::splat(20.0),
    );
    let hover = cctx.pointer_hover_pos().map(|pos| close_rect.contains(pos)).unwrap_or(false);
    if hover {
        p.circle_filled(close_rect.center(), 10.0, theme::rgba(255, 255, 255, 15));
    }
    theme::text_al(
        &p,
        close_rect.center() + Vec2::new(0.0, -0.5),
        "✕",
        10.0,
        theme::bold(),
        if hover { theme::rgba(173, 198, 255, 204) } else { theme::rgba(173, 198, 255, 89) },
        egui::Align2::CENTER_CENTER,
    );

    // Progress bar at the bottom edge (inside the card border, clipped by
    // the card's rounded bottom corners like `overflow: hidden`). The bar
    // spans the card's inner width, border to border: the text column
    // (`inner_w`) is narrower by the padding, and clipping the fill to it
    // cut the bar at ~87 % of its length.
    let track = Rect::from_min_max(
        Pos2::new(card_rect.left() + border, card_rect.bottom() - border - progress_h),
        Pos2::new(card_rect.right() - border, card_rect.bottom() - border),
    );
    let inner_h = (card_h - border * 2.0).max(progress_h);
    let bar_w = (card_w - border * 2.0).max(1.0);
    let track_color = theme::rgba(255, 255, 255, 15);
    theme::linear_gradient_masked(
        &p,
        "popup_bar_track",
        track,
        90.0,
        &[(0.0, track_color), (1.0, track_color)],
        card_h.to_bits() as u64,
        move |u: f32, v: f32, _px: f32, _py: f32| {
            bar_clip_coverage(u * bar_w, v * progress_h, bar_w, inner_h, progress_h)
        },
    );
    let frac = if active.display_ms > 0 {
        (remain as f32 / active.display_ms as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let fill_w = track.width() * frac;
    if fill_w > 0.5 {
        let fill_rect = Rect::from_min_max(track.min, Pos2::new(track.left() + fill_w, track.bottom()));
        let fw = fill_rect.width();
        // The texture is cached by this seed; key it on the rounded logical
        // width so a 30 fps repaint does not bake and upload a new gradient
        // for every sub-pixel step (the image itself is still drawn at the
        // exact width).
        let seed = ((card_h * 100.0) as u64)
            ^ (((fw.round().max(0.0) as u64)) << 32)
            ^ 0x9E37_79B9_7F4A_7C15;
        theme::linear_gradient_masked(
            &p,
            "popup_bar_fill",
            fill_rect,
            90.0,
            &[(0.0, theme::ACCENT), (1.0, theme::ACCENT_BLUE)],
            seed,
            move |u: f32, v: f32, _px: f32, _py: f32| {
                let own = theme::rounded_rect_coverage(
                    u * fw,
                    v * progress_h,
                    fw,
                    progress_h,
                    [0.0, 4.0, 4.0, 0.0],
                );
                let card = bar_clip_coverage(u * fw, v * progress_h, bar_w, inner_h, progress_h);
                own.min(card)
            },
        );
    }

    // The card is drawn at its final size and place from its first frame:
    // it only fades in (no scale or slide-in animation).

    // Input: only Esc or the ✕ button closes the popup. Clicks anywhere
    // else are ignored; otherwise it closes when its display time runs
    // out (see `PopupState::tick`).
    let pressed_esc = cctx.input(|i| i.key_pressed(egui::Key::Escape));
    let pointer_click = cctx.input(|i| {
        i.pointer.primary_clicked().then(|| i.pointer.interact_pos()).flatten()
    });
    let mut close = pressed_esc;
    if let Some(pos) = pointer_click {
        if close_rect.contains(pos) {
            close = true;
        }
    }
    close
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Reminder, ReminderConfig, ReminderSchedule};

    fn reminder(id: &str, display_ms: i64) -> Reminder {
        Reminder {
            id: id.to_string(),
            created_at: 0,
            enabled: true,
            schedule: ReminderSchedule::Interval {
                interval_ms: 60_000,
            },
            config: ReminderConfig {
                icon: "bolt".to_string(),
                color: "#7c5cff".to_string(),
                message: format!("popup {id}"),
                display_ms,
            },
        }
    }

    fn shown_id(popup: &PopupState) -> Option<&str> {
        popup.active.as_ref().map(|a| a.reminder.id.as_str())
    }

    #[test]
    fn queued_popups_are_shown_one_after_the_other() {
        let mut popup = PopupState::default();
        popup.show(reminder("first", 60_000), 1_000);
        popup.show(reminder("second", 60_000), 2_000);
        popup.show(reminder("third", 60_000), 3_000);
        assert_eq!(shown_id(&popup), Some("first"));
        assert_eq!(popup.queue.len(), 2);

        // Dismissing the first one starts the next with a fresh timer.
        popup.dismiss(10_000);
        assert_eq!(shown_id(&popup), Some("second"));
        assert_eq!(popup.active.as_ref().unwrap().start_at_ms, 10_000);
        assert_eq!(popup.queue.len(), 1);

        popup.dismiss(20_000);
        assert_eq!(shown_id(&popup), Some("third"));
        popup.dismiss(30_000);
        assert!(!popup.is_active());
        assert!(popup.queue.is_empty());
    }

    #[test]
    fn a_popup_closes_after_its_display_time_and_the_next_one_starts() {
        let mut popup = PopupState::default();
        popup.show(reminder("first", 60_000), 1_000);
        popup.show(reminder("second", 60_000), 2_000);
        assert_eq!(popup.next_deadline_ms(), Some(61_000));

        // One millisecond early it is still shown.
        assert!(!popup.tick(60_999));
        assert_eq!(shown_id(&popup), Some("first"));

        // At the deadline it closes and the queued one starts now.
        assert!(popup.tick(61_000));
        assert_eq!(shown_id(&popup), Some("second"));
        assert_eq!(popup.next_deadline_ms(), Some(121_000));

        assert!(popup.tick(121_000));
        assert!(!popup.is_active());
        assert_eq!(popup.next_deadline_ms(), None);
        // Nothing left to close.
        assert!(!popup.tick(200_000));
    }

    #[test]
    fn display_time_is_kept_between_one_minute_and_one_day() {
        let mut popup = PopupState::default();
        popup.show(reminder("short", 1_000), 0);
        assert_eq!(popup.next_deadline_ms(), Some(POPUP_MIN_MS));

        popup.show(reminder("long", 7 * 86_400_000), 0);
        popup.dismiss(0);
        assert_eq!(popup.next_deadline_ms(), Some(POPUP_MAX_MS));

        assert_eq!(clamp_display_ms(300_000), 300_000);
    }

    #[test]
    fn the_display_time_starts_when_the_popup_window_is_on_screen() {
        let mut popup = PopupState::default();
        popup.show(reminder("slow", 60_000), 1_000);
        // Not on screen yet: the display time counts from the reminder
        // firing, so a popup whose window never appears still closes.
        assert_eq!(popup.next_deadline_ms(), Some(61_000));
        assert!(!popup.tick(30_000));

        // The window is on screen 3 s later: the countdown and the progress
        // bar start full, and the popup closes a display time after that.
        popup.mark_shown(4_000);
        assert_eq!(popup.active.as_ref().unwrap().elapsed_ms(4_000), 0);
        assert_eq!(popup.active.as_ref().unwrap().deadline_ms(), 64_000);
        assert_eq!(popup.next_deadline_ms(), Some(64_000));
        assert!(!popup.tick(63_999));
        assert!(popup.tick(64_000));
        assert!(!popup.is_active());

        // Only once per popup: the display time is not started again.
        let mut popup = PopupState::default();
        popup.show(reminder("slow", 60_000), 1_000);
        popup.mark_shown(4_000);
        popup.mark_shown(9_000);
        assert_eq!(popup.active.as_ref().unwrap().elapsed_ms(9_000), 5_000);
        assert_eq!(popup.next_deadline_ms(), Some(64_000));
    }

    #[test]
    fn a_popup_whose_display_time_ran_out_before_it_was_shown_is_not_revived() {
        let mut popup = PopupState::default();
        popup.show(reminder("late", 60_000), 0);
        popup.mark_shown(70_000);
        assert_eq!(popup.active.as_ref().unwrap().shown_at_ms, None);
        assert_eq!(popup.next_deadline_ms(), Some(60_000));
        assert!(popup.tick(70_000));
        assert!(!popup.is_active());
    }

    #[test]
    fn a_popup_shown_by_a_helper_closes_after_its_grace() {
        let mut popup = PopupState::default();
        popup.show(reminder("first", 60_000), 0);
        popup.show(reminder("second", 60_000), 1_000);
        // The main window's deadline is over, the helper is still showing
        // the popup (its own display time started later).
        assert!(!popup.tick_with_grace(60_000, HELPER_GRACE_MS));
        assert!(!popup.tick_with_grace(74_999, HELPER_GRACE_MS));
        // A helper that overstays is stopped.
        assert!(popup.tick_with_grace(75_000, HELPER_GRACE_MS));
        assert_eq!(popup.active.as_ref().unwrap().reminder.id, "second");
        // The next popup is shown by the main window itself: no grace.
        assert!(!popup.tick_with_grace(75_000, 0));
        assert!(popup.tick_with_grace(135_000, 0));
        assert!(!popup.is_active());
    }

    #[test]
    fn the_card_clip_keeps_a_full_progress_bar_uncut() {
        // A 480 pt card (the widest), 1 pt border and 28 pt padding: the
        // text column is 422 pt wide, the bar spans the 478 pt inner width.
        let (card_w, border, pad_x) = (480.0_f32, 1.0_f32, 28.0_f32);
        let inner_w = card_w - border * 2.0 - pad_x * 2.0;
        let bar_w = card_w - border * 2.0;
        let (inner_h, progress_h) = (300.0_f32, 4.0_f32);
        assert_eq!(inner_w, 422.0);
        assert_eq!(bar_w, 478.0);
        // A full bar is visible over its whole length along every row but
        // the last pixels rounding into the card's bottom corners.
        for y in [0.5_f32, progress_h / 2.0, progress_h - 0.5] {
            // (17 pt in: the card's rounded bottom corners (radius 17) round
            // the first/last few pixels of the bar off, see below.)
            assert_eq!(bar_clip_coverage(17.0, y, bar_w, inner_h, progress_h), 1.0);
            assert_eq!(bar_clip_coverage(inner_w, y, bar_w, inner_h, progress_h), 1.0);
            assert_eq!(bar_clip_coverage(inner_w + 30.0, y, bar_w, inner_h, progress_h), 1.0);
            assert_eq!(bar_clip_coverage(bar_w - 30.0, y, bar_w, inner_h, progress_h), 1.0);
        }
        // The bottom corners round the ends of the bar off.
        assert!(bar_clip_coverage(1.0, progress_h / 2.0, bar_w, inner_h, progress_h) < 1.0);
        assert!(bar_clip_coverage(bar_w - 0.5, progress_h - 0.5, bar_w, inner_h, progress_h) < 1.0);
        // Clipping the fill to the text column instead (the bug) cut a full
        // bar at 422 pt: 88 % of its length, whatever the remaining time.
        let at_column_end = theme::rounded_rect_coverage(
            inner_w + 1.0,
            inner_h - progress_h + progress_h / 2.0,
            inner_w,
            inner_h,
            [0.0, 0.0, 17.0, 17.0],
        );
        assert!(at_column_end < 0.5);
    }

    #[test]
    fn preview_replaces_the_active_popup_and_drops_the_queue() {
        let mut popup = PopupState::default();
        popup.show(reminder("first", 60_000), 1_000);
        popup.show(reminder("queued", 60_000), 2_000);

        popup.preview(
            ReminderConfig {
                icon: "bell".to_string(),
                color: "#ffffff".to_string(),
                message: "preview".to_string(),
                display_ms: 60_000,
            },
            5_000,
        );
        let active = popup.active.as_ref().unwrap();
        assert!(active.reminder.id.starts_with("preview-"));
        assert_eq!(active.reminder.config.message, "preview");
        assert_eq!(active.start_at_ms, 5_000);
        assert!(popup.queue.is_empty());

        popup.dismiss(6_000);
        assert!(!popup.is_active());
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn the_popup_window_is_created_hidden_at_its_place_on_windows() {
        let builder = super::popup_viewport_builder(1.0, None);
        // Hidden: `overlay` switches the window animation off before the
        // window first shows, and `render_popup` shows it with its first
        // frame on screen.
        assert_eq!(builder.visible, Some(false));
        assert_eq!(builder.decorations, Some(false));
        // The popup spans the whole virtual screen.
        let (pos, screen) = super::overlay::viewport_rect(1.0).unwrap();
        assert_eq!(builder.position, Some(pos));
        assert_eq!(builder.inner_size, Some(screen));
    }

    #[test]
    fn the_popup_is_painted_at_full_rate_during_its_intro_and_then_smoothly() {
        use std::time::Duration;
        assert_eq!(repaint_delay(0, 60_000), None);
        assert_eq!(repaint_delay(449, 60_000), None);
        // 30 fps after the intro, so the progress bar does not jump in
        // 100/250 ms steps.
        assert_eq!(repaint_delay(450, 60_000), Some(Duration::from_millis(33)));
        // The blinking of the last seconds and the countdown keep the same
        // smooth cadence.
        assert_eq!(repaint_delay(50_000, 10_000), Some(Duration::from_millis(33)));
        assert_eq!(repaint_delay(60_000, 0), Some(Duration::from_millis(33)));
    }

    #[test]
    fn countdown_rounds_up_to_the_next_second() {
        assert_eq!(fmt_countdown(0), "00:00");
        assert_eq!(fmt_countdown(-5_000), "00:00");
        assert_eq!(fmt_countdown(1), "00:01");
        assert_eq!(fmt_countdown(59_999), "01:00");
        assert_eq!(fmt_countdown(60_000), "01:00");
        assert_eq!(fmt_countdown(60_001), "01:01");
        assert_eq!(fmt_countdown(3_661_000), "61:01");
    }
}
