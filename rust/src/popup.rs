use crate::icons::IconSet;
use crate::model::{Reminder, ReminderConfig, ReminderSchedule};
use crate::scheduler::now_ms;
use crate::theme;
use egui::emath::TSTransform;
use egui::epaint::FontFamily;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, CornerRadius, FontId, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Stroke, Vec2,
    ViewportBuilder, ViewportId,
};
use std::collections::VecDeque;
use std::sync::Arc;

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

#[cfg(not(target_os = "windows"))]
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

/// Draw the popup in its own borderless fullscreen transparent viewport.
/// Returns true while there is still something to show (popup active before rendering).
pub fn render_popup(ctx: &egui::Context, popup: &mut PopupState, icons: &IconSet, icon: Option<std::sync::Arc<egui::IconData>>) -> bool {
    if popup.active.is_none() {
        unlock_cursor();
        return false;
    }

    let vp_id = popup_viewport_id();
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
    match overlay::viewport_rect(ctx.pixels_per_point()) {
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

    let dismissed = ctx.show_viewport_immediate(vp_id, builder, |ui, _class| {
        let cctx = ui.ctx().clone();
        // Alt+F4 must not tear down the overlay; only ✕/Esc/timeout dismiss it.
        if cctx.input(|i| i.viewport().close_requested()) {
            cctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        overlay::enforce_popup();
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

        // Input: Esc closes, click ✕ or outside the card closes.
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
