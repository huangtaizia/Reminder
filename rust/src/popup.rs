use crate::icons::IconSet;
use crate::model::{Reminder, ReminderConfig, ReminderSchedule};
use crate::scheduler::now_ms;
use crate::theme;
use egui::emath::TSTransform;
use egui::epaint::FontFamily;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, Context, CornerRadius, FontId, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Stroke,
    Ui, Vec2, ViewportBuilder, ViewportId,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const POPUP_MIN_MS: i64 = 60_000;
pub const POPUP_MAX_MS: i64 = 86_400_000;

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
        HWND_TOPMOST, IsIconic, IsWindowVisible, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SW_RESTORE, SetForegroundWindow, SetWindowPos, ShowWindow,
        WS_EX_TOPMOST,
    };

    static LAST_TOP_ASSERT: AtomicU32 = AtomicU32::new(0);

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
        if pid != search.pid || IsWindowVisible(hwnd) == 0 {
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
    /// switch away (Alt+Tab, Win+D, clicking another app, etc.).
    pub fn enforce_popup() {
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
            return;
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
                if let Some((vx, vy, vw, vh)) = virtual_screen() {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        vx,
                        vy,
                        vw,
                        vh,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                } else {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
                    );
                }
                LAST_TOP_ASSERT.store(now, Ordering::Relaxed);
            }
            if fg != hwnd {
                force_foreground(hwnd);
            }
        }
    }
}

/// Popup plumbing on X11 (Linux): the popup stays a window-manager-managed
/// window (it keeps `_NET_WM_STATE_ABOVE`), sized to the whole virtual screen
/// and re-raised/re-focused while shown. Input stays inside the popup like on
/// Windows:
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
/// egui does not expose the native handle of a child viewport, so the popup
/// window is located on the X server by `_NET_WM_PID`, its title and by
/// exclusion of the main window (registered at startup).
#[cfg(target_os = "linux")]
mod overlay {
    use egui::{Pos2, Rect, Vec2};
    use std::cell::RefCell;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::randr::{get_crtc_info, get_output_primary, get_screen_resources_current};
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
        EventMask, GrabMode, GrabStatus, InputFocus, StackMode, Window, CLIENT_MESSAGE_EVENT,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;
    use x11rb::{CURRENT_TIME, NONE};

    /// Re-assert the popup's stacking and geometry at most this often.
    const ASSERT_INTERVAL: Duration = Duration::from_millis(200);
    /// Wait before retrying a grab that another client holds right now.
    const GRAB_RETRY: Duration = Duration::from_millis(100);
    const POPUP_TITLE: &str = "Reminder";

    struct Session {
        conn: RustConnection,
        root: Window,
        atom_pid: Atom,
        atom_name: Atom,
        atom_utf8: Atom,
        atom_active: Atom,
        /// Main window XID (0 if unknown): the popup search excludes it.
        main_window: Window,
        popup: Window,
        keyboard_grabbed: bool,
        /// Virtual screen rectangle in root coordinates, refreshed every
        /// `ASSERT_INTERVAL` (RandR round trips are not free).
        virt_rect: Option<(i32, i32, u32, u32)>,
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
            let atom_active = intern(&conn, b"_NET_ACTIVE_WINDOW")?;
            Some(Self {
                conn,
                root,
                atom_pid,
                atom_name,
                atom_utf8,
                atom_active,
                main_window: NONE,
                popup: NONE,
                keyboard_grabbed: false,
                virt_rect: None,
                resync_pointer: false,
                closed_popup: NONE,
                broken: false,
                last_assert: None,
                next_grab_try: None,
            })
        }

        /// Bounding box of every active output in root coordinates.
        fn virtual_rect(&mut self) -> Option<(i32, i32, u32, u32)> {
            let mut bounds: Option<(i32, i32, i32, i32)> = None;
            if let Ok(reply) = get_screen_resources_current(&self.conn, self.root) {
                if let Ok(resources) = reply.reply() {
                    for crtc in resources.crtcs {
                        let Ok(info) = get_crtc_info(&self.conn, crtc, resources.config_timestamp) else {
                            continue;
                        };
                        let Ok(info) = info.reply() else { continue };
                        // An inactive CRTC has no mode and zero size.
                        if info.width == 0 || info.height == 0 {
                            continue;
                        }
                        let (x, y) = (i32::from(info.x), i32::from(info.y));
                        let (w, h) = (i32::from(info.width), i32::from(info.height));
                        bounds = Some(match bounds {
                            None => (x, y, x + w, y + h),
                            Some((min_x, min_y, max_x, max_y)) => {
                                (min_x.min(x), min_y.min(y), max_x.max(x + w), max_y.max(y + h))
                            }
                        });
                    }
                }
            }
            match bounds {
                Some((min_x, min_y, max_x, max_y)) if max_x > min_x && max_y > min_y => {
                    Some((min_x, min_y, (max_x - min_x) as u32, (max_y - min_y) as u32))
                }
                // No RandR or no active CRTC: fall back to the whole screen.
                _ => {
                    let screen = self.conn.setup().roots.iter().find(|s| s.root == self.root)?;
                    Some((0, 0, u32::from(screen.width_in_pixels), u32::from(screen.height_in_pixels)))
                }
            }
        }

        /// Center of the primary output (the one RandR reports as primary,
        /// otherwise the first active one) in root coordinates.
        fn primary_center(&mut self) -> Option<(i32, i32)> {
            let reply = get_screen_resources_current(&self.conn, self.root).ok()?;
            let resources = reply.reply().ok()?;
            let primary = get_output_primary(&self.conn, self.root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.output)
                .unwrap_or(NONE);
            let mut first: Option<(i32, i32, u32, u32)> = None;
            for crtc in resources.crtcs {
                let Ok(info) = get_crtc_info(&self.conn, crtc, resources.config_timestamp) else {
                    continue;
                };
                let Ok(info) = info.reply() else { continue };
                if info.width == 0 || info.height == 0 {
                    continue;
                }
                let rect = (i32::from(info.x), i32::from(info.y), u32::from(info.width), u32::from(info.height));
                if first.is_none() {
                    first = Some(rect);
                }
                if primary != NONE && info.outputs.contains(&primary) {
                    return Some((rect.0 + rect.2 as i32 / 2, rect.1 + rect.3 as i32 / 2));
                }
            }
            first.map(|(x, y, w, h)| (x + w as i32 / 2, y + h as i32 / 2))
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

        /// The popup window, searching the first levels of the window tree
        /// when the cached XID is gone (egui recreates the viewport for
        /// every popup). Needs the main window's XID, or the main window
        /// (same title, same pid) would be mistaken for the popup.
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
            let mut level = vec![self.root];
            for _ in 0..4 {
                let mut next = Vec::new();
                for window in level {
                    let Ok(reply) = self.conn.query_tree(window) else { break };
                    let Ok(tree) = reply.reply() else { break };
                    for child in tree.children {
                        if self.is_popup(child) {
                            self.popup = child;
                            return Some(child);
                        }
                        next.push(child);
                    }
                }
                if next.is_empty() {
                    break;
                }
                level = next;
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
                let status = self
                    .conn
                    .grab_keyboard(true, window, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| r.status);
                match status {
                    Some(GrabStatus::SUCCESS) => self.keyboard_grabbed = true,
                    Some(_) => {}
                    None => self.broken = true,
                }
            }
            if !self.keyboard_grabbed {
                // Another client (a menu, the WM) holds a grab right now.
                self.next_grab_try = Some(now + GRAB_RETRY);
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
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        self.broken = true;
                        break;
                    }
                }
            }
        }

        /// Raise the popup above every other window, make sure it still
        /// covers the whole virtual screen, owns the keyboard grab and has
        /// the focus. Called on every frame while shown.
        fn enforce(&mut self) {
            let now = Instant::now();
            let due = self.last_assert.is_none_or(|t| now.duration_since(t) >= ASSERT_INTERVAL);
            if due {
                // Periodically make sure the cached XID is still ours (XIDs
                // can be recycled), refresh the monitor layout and re-assert
                // the keyboard grab: the server releases it silently when the
                // popup becomes unviewable and it cannot be queried.
                let cached = self.popup;
                if cached != NONE && !self.is_popup(cached) {
                    self.popup = NONE;
                }
                self.keyboard_grabbed = false;
                self.virt_rect = self.virtual_rect();
            }
            let Some(window) = self.locate_popup() else { return };
            let Some((vx, vy, vw, vh)) = self.virt_rect else { return };

            let bounds_ok = self
                .conn
                .get_geometry(window)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|g| u32::from(g.width) == vw && u32::from(g.height) == vh)
                .unwrap_or(true)
                && self
                    .conn
                    .translate_coordinates(window, self.root, 0, 0)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|t| i32::from(t.dst_x) == vx && i32::from(t.dst_y) == vy)
                    .unwrap_or(true);
            let focused = self.has_focus(window);

            if due || !bounds_ok || !focused {
                let _ = self.conn.configure_window(
                    window,
                    &ConfigureWindowAux::new()
                        .x(vx)
                        .y(vy)
                        .width(vw)
                        .height(vh)
                        .stack_mode(StackMode::ABOVE),
                );
                if let Some(top) = self.top_level(window) {
                    let _ = self
                        .conn
                        .configure_window(top, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
                }
                if !focused {
                    let _ = self.conn.set_input_focus(InputFocus::POINTER_ROOT, window, CURRENT_TIME);
                    // Also let the WM know, so its own focus/stacking state agrees.
                    let event = ClientMessageEvent::new(
                        CLIENT_MESSAGE_EVENT,
                        self.root,
                        self.atom_active,
                        ClientMessageData::from([1u32, CURRENT_TIME, 0, 0, 0]),
                    );
                    let _ = self.conn.send_event(
                        false,
                        self.root,
                        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                        event,
                    );
                }
                self.last_assert = Some(now);
            }

            if !self.keyboard_grabbed && self.next_grab_try.is_none_or(|t| now >= t) {
                self.try_grab(window);
            }
            if self.conn.flush().is_err() {
                self.broken = true;
                return;
            }
            self.forward_keys();
            if self.conn.flush().is_err() {
                self.broken = true;
            }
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
            self.virt_rect = None;
            self.next_grab_try = None;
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
    /// overlay only applies to the X11 backend; on Wayland the popup is a
    /// plain fullscreen window.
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
        let located = with_session(|s| Some((s.virtual_rect()?, s.primary_center()?)));
        let Some(Some(((vx, vy, vw, vh), (cx, cy)))) = located else {
            return screen.center();
        };
        let rel_x = ((cx - vx) as f32) / vw as f32;
        let rel_y = ((cy - vy) as f32) / vh as f32;
        Pos2::new(
            screen.left() + screen.width() * rel_x,
            screen.top() + screen.height() * rel_y,
        )
    }

    /// Keep the popup above every other window, sized to the entire virtual
    /// desktop (all monitors), holding the keyboard and pointer, and with the
    /// focus (so Alt+Tab or clicking another app cannot take over).
    pub fn enforce_popup() {
        let _ = with_session(|s| s.enforce());
    }

    /// Drop the grabs when the last popup closes.
    pub fn release() {
        let _ = with_session(|s| s.release());
    }

    /// Call on every frame of the main window: completes the popup session
    /// once the popup window is gone (see `Session::resync_pointer`).
    /// Returns true while that is still pending.
    pub fn after_popup() -> bool {
        with_session(|s| s.resync_pointer()).unwrap_or(false)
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
    pub fn enforce_popup() {}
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
    pub start_at_ms: i64,
    pub display_ms: i64,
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

    fn activate(&mut self, reminder: Reminder, now: i64) {
        let display_ms = clamp_display_ms(reminder.config.display_ms);
        self.active = Some(ActivePopup {
            reminder,
            start_at_ms: now,
            display_ms,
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
        let mut changed = false;
        if let Some(active) = &self.active {
            if now - active.start_at_ms >= active.display_ms {
                self.dismiss(now);
                changed = true;
            }
        }
        changed
    }

    pub fn next_deadline_ms(&self) -> Option<i64> {
        self.active.as_ref().map(|a| a.start_at_ms + a.display_ms)
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Approximation of cubic-bezier(0.34, 1.3, 0.64, 1).
fn ease_out_back_card(t: f32) -> f32 {
    // Overshoot slightly for the springy CSS cardIn animation.
    let c1 = 1.05;
    let c3 = c1 + 1.0;
    let u = t - 1.0;
    1.0 + c3 * u * u * u + c1 * u * u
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

/// The popup's window: borderless, transparent, always on top, covering the
/// whole virtual screen (or fullscreen where the screen cannot be measured).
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

/// Setup run before every popup frame.
pub(crate) fn popup_frame_setup(cctx: &Context) {
    // Alt+F4 must not tear down the overlay; only ✕/Esc/timeout dismiss it.
    if cctx.input(|i| i.viewport().close_requested()) {
        cctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }
    overlay::enforce_popup();
    // Pointer: winit's own confined grab, so winit keeps receiving the
    // events. The popup covers the whole virtual screen, so confining the
    // cursor to it leaves the mouse free to move on every monitor while
    // clicks cannot reach other windows.
    #[cfg(target_os = "linux")]
    if overlay::is_x11() {
        cctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::viewport::CursorGrab::Confined,
        ));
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

    let builder = popup_viewport_builder(ctx.pixels_per_point(), icon);
    let dismissed = ctx.show_viewport_immediate(popup_viewport_id(), builder, |ui, _class| {
        let cctx = ui.ctx().clone();
        popup_frame_setup(&cctx);
        let close = draw_popup(&cctx, ui, &mut popup, icons);
        // Keep the countdown/clock/animations updating.
        cctx.request_repaint();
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
/// timer.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PopupJob {
    pub config: ReminderConfig,
    pub display_ms: i64,
}

#[cfg(target_os = "linux")]
impl PopupJob {
    pub fn new(active: &ActivePopup, now: i64) -> Self {
        let elapsed = (now - active.start_at_ms).clamp(0, active.display_ms);
        Self {
            config: active.reminder.config.clone(),
            display_ms: active.display_ms - elapsed,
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
            }),
            queue: VecDeque::new(),
        }
    }
}

/// Paint the popup card. Returns true if the user asked to close it (Esc or ✕).
pub(crate) fn draw_popup(cctx: &Context, ui: &Ui, popup: &mut PopupState, icons: &IconSet) -> bool {
    let screen = cctx.content_rect();
    let card_center = overlay::primary_center(screen);
    let now = now_ms();
    let Some(active) = popup.active.as_ref() else {
        return false;
    };
    let elapsed = (now - active.start_at_ms).max(0);
    let fade = ((elapsed as f32) / 180.0).clamp(0.0, 1.0);
    let fade = ease_out(fade);
    let card_in = (((elapsed.saturating_sub(16)) as f32) / 220.0).clamp(0.0, 1.0);
    let card_t = ease_out_back_card(card_in);

    // Backdrop
    let backdrop = ui.painter().clone().with_clip_rect(screen);
    backdrop.rect_filled(screen, CornerRadius::ZERO, theme::rgba(0, 0, 0, (0.32 * fade * 255.0) as u8));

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
    let remain = (active.display_ms - elapsed).max(0);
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

    // Dedicated layer so the whole card can scale + translate in.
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
    // the card's rounded bottom corners like `overflow: hidden`).
    let track = Rect::from_min_max(
        Pos2::new(card_rect.left() + border, card_rect.bottom() - border - progress_h),
        Pos2::new(card_rect.right() - border, card_rect.bottom() - border),
    );
    let inner_h = (card_h - border * 2.0).max(progress_h);
    let track_color = theme::rgba(255, 255, 255, 15);
    let inner_w_l = inner_w;
    theme::linear_gradient_masked(
        &p,
        "popup_bar_track",
        track,
        90.0,
        &[(0.0, track_color), (1.0, track_color)],
        card_h.to_bits() as u64,
        move |u: f32, v: f32, _px: f32, _py: f32| {
            theme::rounded_rect_coverage(
                u * inner_w_l,
                inner_h - progress_h + v * progress_h,
                inner_w_l,
                inner_h,
                [0.0, 0.0, 17.0, 17.0],
            )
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
        let seed = ((card_h * 100.0) as u64)
            ^ (((fw * 1000.0) as u64) << 32)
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
                let card = theme::rounded_rect_coverage(
                    u * fw,
                    inner_h - progress_h + v * progress_h,
                    inner_w_l,
                    inner_h,
                    [0.0, 0.0, 17.0, 17.0],
                );
                own.min(card)
            },
        );
    }

    // Scale + translate the card layer around its center.
    let scale = 0.92 + 0.08 * card_t;
    let offset_y = 8.0 * (1.0 - card_t);
    let c = card_rect.center();
    let translation = Vec2::new(c.x * (1.0 - scale), c.y * (1.0 - scale) + offset_y);
    cctx.transform_layer_shapes(layer, TSTransform::new(translation, scale));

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
