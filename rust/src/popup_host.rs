//! Popup on Wayland: shown by a helper process.
//!
//! On Windows and X11 the popup is an immediate viewport of the main window
//! (`popup::render_popup`). That does not work on Wayland: the compositor may
//! withhold the frame callbacks of a window that is covered or minimized
//! without reporting occlusion (weston does), and winit delivers no
//! `RedrawRequested` for it. eframe then keeps only the app logic running for
//! that window, and egui viewports are created, painted and destroyed in the
//! main window's passes. With the fullscreen popup covering the main window
//! the popup froze on its first frame, and with the main window minimized it
//! never appeared.
//!
//! The helper process shows the popup in a window of its own, paints on that
//! window's frame callbacks and exits once the popup is dismissed, which is
//! the overlay going away. The main window starts it for the active popup,
//! stops it when there is nothing left to show and treats a helper that
//! exited as a dismissal of the popup it showed. It only passes the job on
//! in a scratch file: the helper never touches the app data.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use zbus::zvariant::{Array, OwnedStructure, Structure};

use crate::icons::IconSet;
use crate::popup::{self, ActivePopup, PopupJob, PopupState, SharedPopup};
use crate::scheduler::now_ms;

/// Command-line flag that starts this executable as the popup helper.
const WORKER_FLAG: &str = "--popup";
/// How long the probe for the primary monitor may take (a wedged session bus
/// must not delay popups).
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// The path of the popup job, when this process was started as the helper.
pub fn worker_job_path() -> Option<PathBuf> {
    job_path_from(std::env::args_os().skip(1))
}

fn job_path_from(mut args: impl Iterator<Item = OsString>) -> Option<PathBuf> {
    while let Some(arg) = args.next() {
        if arg == WORKER_FLAG {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

/// The helper: reads the job file and shows the popup until it is dismissed
/// (Esc, ✕ or display time).
pub fn run_worker(job_path: &Path) -> eframe::Result {
    let job = (|| -> Result<PopupJob, Box<dyn std::error::Error + Send + Sync>> {
        let bytes = std::fs::read(job_path)?;
        Ok(serde_json::from_slice(&bytes)?)
    })()
    .map_err(eframe::Error::AppCreation)?;
    // The job file is only needed until here.
    let _ = std::fs::remove_file(job_path);

    let monitor = job.monitor;
    let card = job.card;
    let span = job.span;
    crate::dlog!(
        "Reminder: [build {}] popup helper started on monitor index {monitor} (card: {card}, window over every output: {}, pid {})",
        crate::diag::BUILD,
        span.is_some(),
        std::process::id()
    );
    // The compositor chooses the output of a plain fullscreen window by
    // itself (where the pointer or the focused window is), so the window is
    // shown on the monitor the main process picked instead.
    // The window stays resizable: a window fixed to its default size
    // (800x600) is a candidate for a compositor to keep out of fullscreen,
    // and a fullscreen window cannot be resized by the user anyway.
    let mut viewport = popup::popup_viewport_builder(1.0, Some(crate::app::load_window_icon()))
        .with_resizable(true);
    if let Some((size, _)) = span {
        // One window over every output: larger than any one of them, so
        // the size is not clamped to the largest one.
        viewport = viewport
            .with_inner_size(egui::Vec2::new(size[0], size[1]))
            .with_clamp_size_to_monitor_size(false);
    } else if !popup::see_through_wayland() || !card {
        // (egui-winit shows a window with a monitor fullscreen, so it is
        // created on the right one only where fullscreen is wanted: also for
        // a monitor that is only dimmed on a desktop where the card's
        // window is not fullscreen, as a plain window cannot be put on a
        // chosen output there, and such a monitor must not stay usable.)
        viewport = viewport.with_monitor(monitor);
    }
    let options = crate::native_options(viewport);
    let started = Instant::now();
    let hold = job.hold;
    let gate = hold.then(|| Gate {
        ready: ready_path(job_path),
        go: go_path(job_path),
        shown: shown_path(job_path),
        deadline: started + Duration::from_millis(1500),
        started,
    });
    eframe::run_native(
        "Reminder",
        options,
        Box::new(move |cc| {
            crate::theme::install_fonts(&cc.egui_ctx);
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let app = PopupWorker {
                // The popup's own timer starts with its window, so the
                // fade-in plays and the countdown ends with the main
                // window's timer for the same popup.
                popup: Arc::new(Mutex::new(job.into_popup_state(now_ms()))),
                icons: Arc::new(IconSet::new(&cc.egui_ctx)),
                card,
                surface: wayland_shortcuts::surface_handles(cc),
                watch: if hold {
                    wayland_shortcuts::surface_handles(cc)
                        .map(|(display, surface)| {
                            // SAFETY: the handles are this window's Wayland
                            // display and surface (`frame_watch` says more).
                            unsafe {
                                wayland_shortcuts::frame_watch(
                                    display as *mut _,
                                    surface as *mut _,
                                )
                            }
                        })
                        .flatten()
                } else {
                    None
                },
                shortcuts: None,
                size_logged: false,
                focus_state: None,
                monitor,
                fullscreen_tries: 0,
                fullscreen_next_ms: 0,
                covers: None,
                uncovered_logged: false,
                logged_size: None,
                frame_started: Instant::now(),
                last_wait_ms: 0,
                gate,
                release: None,
                shown_path: if card && hold { Some(shown_path(job_path)) } else { None },
                span: span.map(|(size, _)| egui::Vec2::new(size[0], size[1])),
                center: span.map(|(_, [x, y, w, h])| egui::pos2(x + w / 2.0, y + h / 2.0)),
            };
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )
}

/// The popup window of the helper process.
struct PopupWorker {
    popup: SharedPopup,
    icons: Arc<IconSet>,
    /// True for the helper that draws the card on the primary monitor; false
    /// for the ones that only dim another monitor.
    card: bool,
    /// Wayland display/surface pointers of this helper's window, taken when
    /// the shortcut inhibitor is first requested.
    surface: Option<(usize, usize)>,
    /// Keyboard-shortcuts inhibitor for this helper's surface, created once
    /// the window has keyboard focus; kept alive for as long as the window is
    /// shown.
    shortcuts: Option<wayland_shortcuts::ShortcutGuard>,
    /// Diagnostics already written for this window: its size, and the last
    /// keyboard focus state reported.
    size_logged: bool,
    focus_state: Option<bool>,
    /// The output this helper's window has to cover, and how often a
    /// fullscreen request has been repeated because the compositor ignored
    /// the one made at window creation.
    monitor: usize,
    fullscreen_tries: u8,
    fullscreen_next_ms: i64,
    /// Whether the window covers its monitor; the shortcuts inhibitor is
    /// requested only then (a window that does not cover the screen must not
    /// make the compositor ignore its shortcuts). `None` until known.
    covers: Option<bool>,
    /// Whether the log already says that the window never came to cover the
    /// monitor, or that the compositor has not accepted the inhibitor.
    uncovered_logged: bool,
    /// The last window size written to the log.
    logged_size: Option<(f32, f32)>,
    /// Start of the previous frame and the wait asked for before it, to
    /// measure how long frames take.
    frame_started: Instant,
    last_wait_ms: u64,
    /// The size of a window covering every output, and the centre of the
    /// primary output in it (where the card goes); `None` for a window on
    /// one output.
    span: Option<egui::Vec2>,
    center: Option<egui::Pos2>,
    /// While waiting for the main process to let this window show, so
    /// that the windows on every output appear together; `None` after.
    gate: Option<Gate>,
    /// Set at the release; tells the main process when the window is shown.
    release: Option<Release>,
    /// Where the card's helper reports that its window is shown (`None`
    /// for a helper that is not released, or only dims a monitor).
    shown_path: Option<PathBuf>,
    /// Tells when the compositor has shown a frame; `None` off Wayland.
    watch: Option<wayland_shortcuts::FrameWatch>,
}

/// The files and the time limit of a helper waiting to show its window.
struct Gate {
    ready: PathBuf,
    go: PathBuf,
    shown: PathBuf,
    started: Instant,
    deadline: Instant,
}

/// What a released helper still has to report.
struct Release {
    shown: Option<PathBuf>,
    at: Instant,
    /// Whether a frame callback was asked for.
    asked: bool,
    reported: bool,
}

/// The window of the helper as the compositor shows it, for the log.
fn log_window(ctx: &egui::Context) -> String {
    let rect = ctx.content_rect();
    format!(
        "{}x{} pt at scale {}, window {:?}",
        rect.width(),
        rect.height(),
        ctx.pixels_per_point(),
        ctx.input(|i| i.viewport().monitor_size)
    )
}

impl eframe::App for PopupWorker {
    /// Nothing is painted under the dim backdrop: the window is transparent
    /// (`with_transparent`), so the windows beneath stay visible through it.
    /// The app's own background colour here would hide them completely.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Time the previous frame took to paint and present, without the
        // wait that was asked for before it (see `SLOW_FRAME_MS`).
        let frame_ms = (self.frame_started.elapsed().as_millis() as i64 - self.last_wait_ms as i64)
            .max(0);
        self.frame_started = Instant::now();
        let released_now = self.wait_for_release();
        self.report_shown(released_now);
        let mut popup = self.popup.lock().unwrap_or_else(|e| e.into_inner());
        // Auto-dismiss first, so an expired popup is never painted.
        popup.tick(now_ms());
        if !popup.is_active() {
            close_window(&ctx);
            return;
        }

        // (The popup window of the helper is shown by eframe itself after
        // its first frame: `popup_frame_setup` only says which frame is
        // the first one after that, see `popup::render_popup`.)
        if !popup::popup_frame_setup(&ctx) {
            // On screen since the frame that showed it: the display time
            // starts here, so the countdown and the progress bar start
            // full however long the window took to appear.
            popup.mark_shown(now_ms());
            if !self.size_logged {
                self.size_logged = true;
                crate::dlog!(
                    "Reminder: popup helper {}: card {}, window {}",
                    std::process::id(),
                    self.card,
                    log_window(&ctx)
                );
                let rect = ctx.content_rect();
                self.logged_size = Some((rect.width(), rect.height()));
                // Give the compositor time to size the window itself.
                self.fullscreen_next_ms = now_ms() + 400;
                if popup::see_through_wayland() && self.card {
                    // The pointer cannot leave the window of the card, so
                    // no window on another monitor can be clicked while the
                    // popup is up (on X11 the pointer is confined to the
                    // whole virtual screen instead, see `popup_frame_setup`).
                    ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
                        egui::viewport::CursorGrab::Confined,
                    ));
                }
            }
        }
        let focused = ctx.input(|i| i.focused);
        if self.focus_state != Some(focused) {
            self.focus_state = Some(focused);
            crate::dlog!(
                "Reminder: popup helper {}: keyboard focus {}",
                std::process::id(),
                if focused { "given" } else { "taken away or not given" }
            );
        }
        // The compositor gives keyboard focus to the helper on its monitor;
        // from then until the window closes, keep it from taking the user
        // away with Alt+Tab and the other compositor shortcuts. Requested
        // here and not at window creation so the window is already mapped
        // and focused (GNOME only asks its permission for the focused window,
        // and remembers the answer for the app). Only once the window covers
        // its monitor: GNOME's permission dialog blocks the keyboard of the
        // whole session until it is answered, which is only worth asking
        // for a popup that really covers the screen.
        if self.shortcuts.is_none() && self.covers != Some(false) && ctx.input(|i| i.focused) {
            if let Some((display, surface)) = self.surface.take() {
                // SAFETY: the pointers came from the CreationContext of this
                // window and the window is alive as long as this app runs.
                self.shortcuts = unsafe {
                    wayland_shortcuts::hold_shortcuts(
                        display as *mut std::ffi::c_void,
                        surface as *mut std::ffi::c_void,
                    )
                };
            }
        }
        if let Some(shortcuts) = self.shortcuts.as_mut() {
            shortcuts.poll();
        }
        let close = popup::draw_popup(&ctx, ui, &mut popup, &self.icons, self.card, self.center);
        if close {
            popup.dismiss(now_ms());
        }
        // Fallback: if the popup expired while it was painted, advance as well.
        popup.tick(now_ms());
        if let Some(active) = popup.active.as_ref() {
            // Keep the countdown/clock/animations updating, at the rate they
            // need (a repaint on every frame kept a CPU core busy).
            // A slow renderer (a virtual machine without 3D acceleration, a
            // software rasterizer) must not be asked for frames back to
            // back: the popup then waits about twice a frame's own time.
            let now = now_ms();
            let elapsed = (now - active.start_at_ms).max(0);
            let remain = (active.display_ms - active.elapsed_ms(now)).max(0);
            let mut wait_ms = 0;
            if frame_ms > popup::SLOW_FRAME_MS {
                wait_ms = popup::slow_down_repaint(&ctx, frame_ms).as_millis() as u64;
            } else if self.card {
                popup::request_popup_repaint(&ctx, elapsed, remain);
            } else {
                // A dimmed monitor only has the fade-in and the end of the
                // display time, so it does not need the card's frame rate.
                wait_ms = popup::request_dim_repaint(&ctx, elapsed, remain);
            }
            self.last_wait_ms = wait_ms;
        } else {
            close_window(&ctx);
        }
        drop(popup);
        // Mutter (GNOME) ignores a fullscreen request made before the window
        // is mapped and shows the window at its default size instead; the
        // request is repeated once the window is on screen. Where the window
        // must not be fullscreen (see `see_through_wayland`), its size is
        // asked for instead, once the monitor is known.
        self.enforce_fullscreen(&ctx);
    }

    fn on_exit(&mut self) {
        popup::unlock_cursor();
    }
}

impl PopupWorker {
    /// Waits in the first frame, with nothing drawn yet, until the main
    /// process lets the helpers show (`release_when_ready`), so that the
    /// windows on every output are mapped together: a window shows with its
    /// first frame. The popup's display time starts with it; see below
    /// for its intro.
    fn wait_for_release(&mut self) -> bool {
        let Some(gate) = &self.gate else {
            return false;
        };
        let _ = std::fs::write(&gate.ready, b"ready");
        while !gate.go.exists() && Instant::now() < gate.deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let waited = gate.started.elapsed().as_millis();
        let released = gate.go.exists();
        let _ = std::fs::remove_file(&gate.ready);
        let _ = std::fs::remove_file(&gate.go);
        self.release = Some(Release {
            shown: Some(gate.shown.clone()),
            at: Instant::now(),
            asked: false,
            reported: false,
        });
        self.gate = None;
        crate::dlog!(
            "Reminder: popup helper {}: {} after {waited} ms",
            std::process::id(),
            if released {
                "shown together with the other monitors"
            } else {
                "shown without the release"
            }
        );
        let now = now_ms();
        if let Some(active) = self.popup.lock().unwrap_or_else(|e| e.into_inner()).active.as_mut() {
            // The intro is over at the first frame: a monitor that goes
            // black does so at once (the compositor paints that black),
            // and a card that still faded in would look late next to it.
            // Without the release the popup is on its own, and fades in.
            active.start_at_ms = if released {
                now - popup::FADE_IN_MS
            } else {
                now
            };
        }
        released
    }

    /// After the release: tells the main process when the compositor has
    /// shown this window's first frame (`report_shown` of the card's helper
    /// lets the dimmed monitors show); written at once when that cannot be
    /// told (not on Wayland).
    fn report_shown(&mut self, released_now: bool) {
        if released_now {
            self.release = Some(Release {
                shown: self.shown_path.take(),
                at: Instant::now(),
                asked: false,
                reported: false,
            });
        }
        let Some(release) = &mut self.release else {
            return;
        };
        if release.reported {
            return;
        }
        let told = match self.watch.as_mut() {
            Some(watch) => {
                if !release.asked {
                    // Asked before the first frame after the release is
                    // committed (it is drawn after this).
                    release.asked = true;
                    watch.watch_next();
                    false
                } else {
                    watch.shown()
                }
            }
            None => true,
        };
        if !told {
            return;
        }
        release.reported = true;
        let ms = release.at.elapsed().as_millis();
        crate::dlog!(
            "Reminder: popup helper {}: window {} {} ms after its release",
            std::process::id(),
            if self.watch.is_none() { "drawn" } else { "shown by the compositor" },
            ms
        );
        if let Some(path) = &release.shown {
            let _ = std::fs::write(path, b"shown");
        }
    }

    /// Asks again for a borderless window covering this helper's output while
    /// the window does not cover it: fullscreen, or on a compositor that
    /// paints black under a fullscreen window, that size.
    fn enforce_fullscreen(&mut self, ctx: &egui::Context) {
        const MAX_TRIES: u8 = 6;
        // (A window that is not fullscreen may be kept a little shorter
        // than its monitor by the compositor: GNOME's top bar stays above
        // it.)
        let plain = popup::see_through_wayland() && self.card;
        let min_cover = 0.98;
        let rect = ctx.content_rect();
        if self.logged_size != Some((rect.width(), rect.height())) {
            self.logged_size = Some((rect.width(), rect.height()));
            if self.size_logged {
                crate::dlog!(
                    "Reminder: popup helper {}: window now {}x{} pt",
                    std::process::id(),
                    rect.width(),
                    rect.height()
                );
            }
        }
        let Some(monitor) = self.span.or_else(|| ctx.input(|i| i.viewport().monitor_size)) else {
            self.covers = Some(true);
            return;
        };
        self.covers = Some(
            rect.width() >= monitor.x * min_cover && rect.height() >= monitor.y * min_cover,
        );
        if self.fullscreen_tries >= MAX_TRIES || now_ms() < self.fullscreen_next_ms {
            if self.fullscreen_tries >= MAX_TRIES
                && self.covers == Some(false)
                && !self.uncovered_logged
            {
                self.uncovered_logged = true;
                crate::dlog!(
                    "Reminder: popup helper {}: the compositor kept the window at {}x{} pt; it does not cover the monitor, so the shortcuts are not inhibited",
                    std::process::id(),
                    rect.width(),
                    rect.height()
                );
            }
            return;
        }
        if self.covers == Some(true) {
            if self.fullscreen_tries > 0 {
                self.fullscreen_tries = MAX_TRIES;
                crate::dlog!(
                    "Reminder: popup helper {}: window now covers the monitor ({}x{} pt)",
                    std::process::id(),
                    rect.width(),
                    rect.height()
                );
            }
            return;
        }
        self.fullscreen_tries += 1;
        self.fullscreen_next_ms = now_ms() + 500;
        if plain {
            crate::dlog!(
                "Reminder: popup helper {}: window {}x{} pt does not cover the {}x{} pt monitor; that size asked for again (try {}/{})",
                std::process::id(),
                rect.width(),
                rect.height(),
                monitor.x,
                monitor.y,
                self.fullscreen_tries,
                MAX_TRIES
            );
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::Vec2::new(
                monitor.x,
                monitor.y,
            )));
            return;
        }
        crate::dlog!(
            "Reminder: popup helper {}: window {}x{} pt does not cover the {}x{} pt monitor; fullscreen asked for again (try {}/{})",
            std::process::id(),
            rect.width(),
            rect.height(),
            monitor.x,
            monitor.y,
            self.fullscreen_tries,
            MAX_TRIES
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::SetMonitor(self.monitor));
    }
}

/// Close the helper's only window, which ends the process.
fn close_window(ctx: &egui::Context) {
    popup::unlock_cursor();
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

/// A helper process showing one popup (or dimming one monitor for it).
struct Worker {
    child: Child,
    reminder_id: String,
    job_path: PathBuf,
    /// True for the primary monitor's helper (draws the card and takes focus).
    card: bool,
}

type SpawnWorker = Box<dyn FnMut(&ActivePopup, i64, usize, bool) -> io::Result<Worker>>;

/// The window covering every output that the primary helper is started
/// with (`None`: one window per output); set by `PopupHost::sync` before
/// it starts the helpers.
static SPAN: Mutex<Option<Span>> = Mutex::new(None);

/// Whether the helpers started next wait for the release that shows them
/// all at once (set by `PopupHost::sync`; there is nothing to line up
/// with a single helper).
static HOLD: AtomicBool = AtomicBool::new(false);

/// How long the main process waits for every helper to be ready before it
/// lets the popup show (a helper that is not ready by then shows late).
const RELEASE_TIMEOUT: Duration = Duration::from_millis(700);

/// The file a helper writes once its window is ready to draw, and the one
/// the main process writes to let it show.
fn ready_path(job: &Path) -> PathBuf {
    side_path(job, ".ready")
}

fn go_path(job: &Path) -> PathBuf {
    side_path(job, ".go")
}

/// The file the card's helper writes once the compositor has shown its
/// first frame (or at once when it cannot tell), after which the helpers
/// that only dim a monitor are let show.
fn shown_path(job: &Path) -> PathBuf {
    side_path(job, ".shown")
}

/// How long the card's window may take to be shown after its release
/// before the other monitors are dimmed anyway.
const SHOWN_TIMEOUT: Duration = Duration::from_millis(300);

fn side_path(job: &Path, suffix: &str) -> PathBuf {
    let mut text: OsString = job.as_os_str().to_owned();
    text.push(suffix);
    PathBuf::from(text)
}

/// Shows the helpers of a popup together: the card's window once every
/// helper is ready (or `deadline` has passed), then the ones that only dim
/// a monitor once the compositor has shown the card (`SHOWN_TIMEOUT` at
/// most): GNOME shows a plain window later than a fullscreen one, so the
/// monitors would go black before the card came up.
fn release_when_ready(jobs: Vec<(PathBuf, bool)>, deadline: Instant) {
    fn with_card(jobs: &[(PathBuf, bool)], card: bool) -> impl Iterator<Item = &PathBuf> {
        jobs.iter().filter(move |(_, is_card)| *is_card == card).map(|(job, _)| job)
    }
    let started = Instant::now();
    while Instant::now() < deadline && jobs.iter().any(|(job, _)| !ready_path(job).exists()) {
        std::thread::sleep(Duration::from_millis(2));
    }
    let waited = started.elapsed().as_millis();
    let ready = jobs.iter().filter(|(job, _)| ready_path(job).exists()).count();
    for job in with_card(&jobs, true) {
        let _ = std::fs::write(go_path(job), b"go");
    }
    let mut card_shown = None;
    if jobs.iter().any(|(_, card)| !card) {
        let until = Instant::now() + SHOWN_TIMEOUT;
        while Instant::now() < until
            && !with_card(&jobs, true).any(|job| shown_path(job).exists())
        {
            std::thread::sleep(Duration::from_millis(2));
        }
        card_shown = Some(started.elapsed().as_millis());
        for job in with_card(&jobs, false) {
            let _ = std::fs::write(go_path(job), b"go");
        }
    }
    for job in with_card(&jobs, true) {
        let _ = std::fs::remove_file(shown_path(job));
    }
    crate::dlog!(
        "Reminder: popup helpers released: card after {waited} ms ({ready} of {} ready), other monitors {} ms later",
        jobs.len(),
        card_shown.map_or_else(|| 0, |ms| ms - waited)
    );
}

/// The monitors a popup has to cover: how many outputs the compositor has,
/// and the primary one's index among them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DisplayLayout {
    primary: usize,
    outputs: usize,
    /// The rectangle covering every output (the bounding box of the layout,
    /// `x y width height` in logical pixels, as the compositor reports the
    /// outputs) and the primary output's rectangle, when both are known.
    /// One transparent window as large as the bounding box then covers
    /// every output on a desktop where a window cannot be put on a chosen
    /// output (see `popup::see_through_wayland`).
    span: Option<Span>,
}

/// The bounding box of all outputs and the primary output's rectangle in
/// it, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    /// Width and height of the bounding box.
    size: [f32; 2],
    /// The primary output's rectangle in the bounding box: `x y w h`.
    primary: [f32; 4],
}

impl Default for DisplayLayout {
    fn default() -> Self {
        Self {
            primary: 0,
            outputs: 1,
            span: None,
        }
    }
}

/// The monitor layout the helpers are started for: known only once the probe
/// for it (see `display_layout`) has answered, and probed again meanwhile.
#[derive(Default)]
struct PrimaryMonitor {
    layout: Arc<Mutex<Option<DisplayLayout>>>,
    probing: Arc<AtomicBool>,
}

impl PrimaryMonitor {
    /// The outputs to cover: the probed layout when known, a single primary
    /// output otherwise. Starts a probe in the background when none is
    /// running, so that a changed monitor layout is picked up.
    fn layout(&self) -> DisplayLayout {
        if !self.probing.swap(true, Ordering::AcqRel) {
            let spawned = std::thread::Builder::new()
                .name("display-probe".to_string())
                .spawn({
                    let layout = Arc::clone(&self.layout);
                    let probing = Arc::clone(&self.probing);
                    move || {
                        let found = display_layout();
                        if let Ok(mut slot) = layout.lock() {
                            *slot = Some(found);
                        }
                        probing.store(false, Ordering::Release);
                    }
                });
            if spawned.is_err() {
                self.probing.store(false, Ordering::Release);
            }
        }
        self.layout
            .lock()
            .ok()
            .and_then(|layout| *layout)
            .unwrap_or_default()
    }
}

/// Keeps helpers running for the active popup: one fullscreen window on every
/// output, the card on the primary monitor and a dim backdrop on the others.
pub struct PopupHost {
    workers: Vec<Worker>,
    /// Reminders for which starting the primary helper failed; they are not
    /// retried on every tick (only the active one is remembered).
    failed: Vec<String>,
    spawn: SpawnWorker,
    monitor: PrimaryMonitor,
    /// Whether the helpers are real processes: then they wait for the
    /// release that shows them together (the spawners of the tests start
    /// none).
    synced: bool,
}

impl Default for PopupHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PopupHost {
    pub fn new() -> Self {
        let mut host = Self::with_spawner(Box::new(spawn_worker));
        host.synced = true;
        host
    }

    fn with_spawner(spawn: SpawnWorker) -> Self {
        let host = Self {
            workers: Vec::new(),
            failed: Vec::new(),
            spawn,
            monitor: PrimaryMonitor::default(),
            synced: false,
        };
        // The first popup should not have to wait for the probe.
        host.monitor.layout();
        host
    }

    /// Call on every logic tick. Starts the helpers for the active popup,
    /// stops them when there is nothing left to show, and treats a helper
    /// that exited normally as a dismissal of the popup it showed.
    pub fn sync(&mut self, popup: &SharedPopup) {
        let mut popup = popup.lock().unwrap_or_else(|e| e.into_inner());

        // A normal exit (Esc, ✕ or display time) closes the popup on every
        // monitor; a failed primary helper closes it too, while a failed
        // secondary helper only leaves that monitor uncovered. A helper from
        // a popup that the main window already moved on from dismisses
        // nothing.
        let active_id = shown_id(&popup).map(str::to_string);
        let mut dismiss = false;
        let mut remaining = Vec::with_capacity(self.workers.len());
        for mut worker in self.workers.drain(..) {
            match worker.child.try_wait() {
                Ok(None) => remaining.push(worker),
                Ok(Some(status)) => {
                    if !status.success() {
                        crate::dlog!("Reminder: the popup helper exited with {status}");
                    }
                    let showing_active =
                        active_id.as_deref() == Some(worker.reminder_id.as_str());
                    if showing_active && (worker.card || status.success()) {
                        dismiss = true;
                    }
                    if !worker.job_path.as_os_str().is_empty() {
                        let _ = std::fs::remove_file(&worker.job_path);
                    }
                }
                Err(err) => {
                    crate::dlog!("Reminder: the popup helper cannot be waited for: {err}");
                    if active_id.as_deref() == Some(worker.reminder_id.as_str()) && worker.card {
                        dismiss = true;
                    }
                }
            }
        }
        self.workers = remaining;
        if dismiss && active_id.as_deref() == shown_id(&popup) {
            popup.dismiss(now_ms());
            self.stop_workers();
        }

        let Some(active_id) = shown_id(&popup).map(str::to_string) else {
            self.failed.clear();
            self.stop_workers();
            return;
        };
        if self.workers.iter().any(|w| w.reminder_id == active_id) {
            return;
        }
        // The active popup changed under the helpers (a preview replaced
        // it): those helpers show a popup that is gone.
        self.stop_workers();
        // A popup that is gone is never retried, so its failure is forgotten.
        self.failed.retain(|id| id == &active_id);
        if self.failed.contains(&active_id) {
            return;
        }
        let Some(active) = popup.active.as_ref() else {
            return;
        };
        let now = now_ms();
        let layout = self.monitor.layout();
        let mut spawned = Vec::new();
        let mut primary_failed = false;
        let span = if popup::see_through_wayland() && popup::span_window() {
            layout.span
        } else {
            None
        };
        if let Ok(mut slot) = SPAN.lock() {
            *slot = span;
        }
        // Secondary outputs first, so the primary helper's window is mapped
        // (and focused) last. With a window over every output there is no
        // secondary helper: the one window covers them all.
        let order = if span.is_some() {
            vec![(layout.primary, true)]
        } else {
            (0..layout.outputs)
                .filter(|monitor| *monitor != layout.primary)
                .chain(std::iter::once(layout.primary))
                .map(|monitor| (monitor, monitor == layout.primary))
                .collect()
        };
        let held = self.synced
            && order.len() > 1
            && std::env::var_os("REMINDER_NO_SYNC").is_none();
        for (monitor, card) in order {
            HOLD.store(held, Ordering::Release);
            match (self.spawn)(active, now, monitor, card) {
                Ok(worker) => spawned.push(worker),
                Err(err) => {
                    crate::dlog!("Reminder: cannot show the popup on monitor {monitor}: {err}");
                    if card {
                        primary_failed = true;
                    }
                }
            }
        }
        if primary_failed {
            // Without the primary helper there is no card, so dimming the
            // other monitors alone would only darken the screen.
            for worker in &mut spawned {
                stop_child(worker);
            }
            self.failed.push(active_id);
        } else {
            self.workers = spawned;
            if held {
                let jobs: Vec<(PathBuf, bool)> = self
                    .workers
                    .iter()
                    .map(|worker| (worker.job_path.clone(), worker.card))
                    .collect();
                let spawned = std::thread::Builder::new()
                    .name("popup-release".to_string())
                    .spawn(move || release_when_ready(jobs, Instant::now() + RELEASE_TIMEOUT));
                if spawned.is_err() {
                    for worker in &self.workers {
                        let _ = std::fs::write(go_path(&worker.job_path), b"go");
                    }
                }
            }
        }
    }

    /// Whether a helper is running for the popup that is active. The
    /// helpers' own display time ends them (it starts when their windows are
    /// on screen, later than the main window's deadline for the popup), so
    /// the main window only stops helpers that overstay (see `logic` in
    /// `app.rs`).
    pub fn is_showing(&self, popup: &SharedPopup) -> bool {
        let popup = popup.lock().unwrap_or_else(|e| e.into_inner());
        self.workers
            .iter()
            .any(|worker| shown_id(&popup) == Some(worker.reminder_id.as_str()))
    }

    /// Stops the helpers, e.g. when the app quits.
    pub fn stop(&mut self) {
        self.stop_workers();
    }

    fn stop_workers(&mut self) {
        for mut worker in self.workers.drain(..) {
            stop_child(&mut worker);
        }
    }
}

impl Drop for PopupHost {
    fn drop(&mut self) {
        self.stop_workers();
    }
}

fn stop_child(worker: &mut Worker) {
    let _ = worker.child.kill();
    let _ = worker.child.wait();
    if !worker.job_path.as_os_str().is_empty() {
        let _ = std::fs::remove_file(&worker.job_path);
        let _ = std::fs::remove_file(ready_path(&worker.job_path));
        let _ = std::fs::remove_file(go_path(&worker.job_path));
        let _ = std::fs::remove_file(shown_path(&worker.job_path));
    }
}

fn shown_id(popup: &PopupState) -> Option<&str> {
    popup.active.as_ref().map(|a| a.reminder.id.as_str())
}

/// Starts the helper for the active popup on one output.
fn spawn_worker(active: &ActivePopup, now: i64, monitor: usize, card: bool) -> io::Result<Worker> {
    let exe = crate::service::executable().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "cannot find the path of this program")
    })?;
    let job_path = job_file_path();
    let mut job = PopupJob::new(active, now, monitor, card);
    job.hold = HOLD.load(Ordering::Acquire);
    // One window over every output instead (see `PopupHost::sync`): the
    // card is drawn on the primary output.
    if card {
        if let Ok(slot) = SPAN.lock() {
            if let Some(span) = *slot {
                job = job.spanned(span.size, span.primary);
            }
        }
    }
    let encoded = serde_json::to_vec(&job).map_err(io::Error::other)?;
    std::fs::write(&job_path, encoded)?;
    let child = match Command::new(exe)
        .arg(WORKER_FLAG)
        .arg(&job_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            let _ = std::fs::remove_file(&job_path);
            return Err(err);
        }
    };
    crate::dlog!(
                "Reminder: popup helper {} started for {:?} (monitor {monitor}, card {card}, window over every output: {})",
                child.id(),
                active.reminder.id,
                job.span.is_some()
    );
    Ok(Worker {
        child,
        reminder_id: active.reminder.id.clone(),
        job_path,
        card,
    })
}

/// The outputs the popup has to cover and which one is primary. The Wayland
/// protocol has no primary output; GNOME reports it on D-Bus (Mutter's
/// DisplayConfig) as the connector of the logical monitor flagged primary,
/// which is also the `wl_output` name of that monitor. Without that (another
/// desktop, no session bus, no match) the first output is the primary one;
/// without any output (a compositor without `wl_output` v4) there is just one.
fn display_layout() -> DisplayLayout {
    let outputs = outputs().unwrap_or_default();
    let names: Vec<String> = outputs.iter().map(|output| output.name.clone()).collect();
    let connector = primary_connector();
    let mut layout = layout_from(&names, connector.as_deref());
    layout.span = (!outputs.is_empty())
        .then(|| span_from(&outputs, layout.primary))
        .flatten();
    if connector.is_some() || !names.is_empty() {
        crate::dlog!(
            "Reminder: primary monitor connector {connector:?}, outputs {outputs:?} -> {} output(s), primary {}, bounding box {:?}",
            layout.outputs,
            layout.primary,
            layout.span.map(|span| span.size)
        );
    }
    layout
}

/// The layout given the announced output names (in the order the compositor
/// announces them, which winit lists the monitors in) and the primary
/// connector when known.
fn layout_from(names: &[String], connector: Option<&str>) -> DisplayLayout {
    let outputs = names.len().max(1);
    let primary = connector
        .and_then(|connector| names.iter().position(|name| name == connector))
        .filter(|index| *index < outputs)
        .unwrap_or(0);
    DisplayLayout {
        primary,
        outputs,
        span: None,
    }
}

/// The bounding box of the outputs and the primary output's rectangle in
/// it, `None` unless every output's rectangle is known.
fn span_from(outputs: &[OutputInfo], primary: usize) -> Option<Span> {
    let rects: Vec<[f32; 4]> = outputs.iter().map(|output| output.rect).collect::<Option<_>>()?;
    let left = rects.iter().map(|r| r[0]).fold(f32::INFINITY, f32::min);
    let top = rects.iter().map(|r| r[1]).fold(f32::INFINITY, f32::min);
    let right = rects
        .iter()
        .map(|r| r[0] + r[2])
        .fold(f32::NEG_INFINITY, f32::max);
    let bottom = rects
        .iter()
        .map(|r| r[1] + r[3])
        .fold(f32::NEG_INFINITY, f32::max);
    let size = [right - left, bottom - top];
    let p = *rects.get(primary)?;
    let primary_rect = [p[0] - left, p[1] - top, p[2], p[3]];
    (size[0] > 0.0 && size[1] > 0.0 && primary_rect[2] > 0.0 && primary_rect[3] > 0.0).then_some(Span {
        size,
        primary: primary_rect,
    })
}

/// Connector of the monitor Mutter's DisplayConfig reports as primary
/// (see `primary_monitor_index`), probed off the main thread and within
/// `PROBE_TIMEOUT`.
fn primary_connector() -> Option<String> {
    use std::sync::mpsc;

    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("display-config-probe".to_string())
        .spawn(move || {
            let _ = tx.send(primary_connector_dbus());
        })
        .ok()?;
    rx.recv_timeout(PROBE_TIMEOUT).ok().flatten()
}

fn primary_connector_dbus() -> Option<String> {
    use zbus::blocking::Connection;

    let conn = Connection::session().ok()?;
    let reply = conn
        .call_method(
            Some("org.gnome.Mutter.DisplayConfig"),
            "/org/gnome/Mutter/DisplayConfig",
            Some("org.gnome.Mutter.DisplayConfig"),
            "GetCurrentState",
            &(),
        )
        .ok()?;
    let state = reply.body().deserialize::<OwnedStructure>().ok()?;
    connector_of_primary(&state.0)
}

/// The connector of the logical monitor flagged `primary` in the reply of
/// `GetCurrentState`: `(serial monitors logical-monitors properties)`, a
/// logical monitor being `(x y scale transform primary specs properties)`
/// and a spec `(connector vendor product serial)`.
fn connector_of_primary(state: &Structure<'_>) -> Option<String> {
    let logical = state.fields().get(2)?.downcast_ref::<Array>().ok()?;
    for monitor in logical.inner() {
        let Ok(monitor) = monitor.downcast_ref::<Structure>() else {
            continue;
        };
        let fields = monitor.fields();
        let is_primary = fields.get(4)?.downcast_ref::<bool>().ok()?;
        if !is_primary {
            continue;
        }
        // Mirrored monitors are listed in the same logical monitor.
        let specs = fields.get(5)?.downcast_ref::<Array>().ok()?;
        let spec = specs.inner().first()?.downcast_ref::<Structure>().ok()?;
        return spec.fields().first()?.downcast_ref::<String>().ok();
    }
    None
}

/// An output of the compositor: its `wl_output` name and, when known, its
/// rectangle in the compositor's space (`x y width height`, logical
/// pixels).
#[derive(Clone, Debug, PartialEq)]
struct OutputInfo {
    name: String,
    rect: Option<[f32; 4]>,
}

/// The compositor's outputs, in the order it announces them (the order
/// winit lists the monitors in), through a Wayland connection of our own:
/// the main window's event loop is not reachable from here. An output
/// whose name is unknown (a compositor without `wl_output` v4) is listed
/// with an empty name, to keep the others at its index; one whose
/// rectangle is unknown (no xdg-output, no current mode) with `None`.
/// `None` without a Wayland connection (or when it failed).
fn outputs() -> Option<Vec<OutputInfo>> {
    use wayland_client::protocol::wl_output::{self, WlOutput};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
    use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
    use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{
        self, ZxdgOutputV1,
    };

    /// What one output has told about itself so far.
    #[derive(Default)]
    struct Telling {
        /// Position from `wl_output.geometry`.
        origin: Option<(i32, i32)>,
        /// Pixel size of the current mode.
        mode: Option<(i32, i32)>,
        scale: Option<i32>,
        /// Position and size from xdg-output: exact with a scale that is
        /// not a whole number too.
        logical_origin: Option<(i32, i32)>,
        logical_size: Option<(i32, i32)>,
        name: Option<String>,
        xdg: Option<ZxdgOutputV1>,
    }

    #[derive(Default)]
    struct Outputs {
        /// The bound outputs, in the order they were announced (kept alive
        /// until their events arrived).
        outputs: Vec<WlOutput>,
        /// One entry per bound output, by the index that is its user data.
        tellings: Vec<Telling>,
        manager: Option<ZxdgOutputManagerV1>,
    }

    impl Outputs {
        fn rect(&self, index: usize) -> Option<[f32; 4]> {
            let telling = self.tellings.get(index)?;
            if let (Some((x, y)), Some((w, h))) = (telling.logical_origin, telling.logical_size) {
                return Some([x as f32, y as f32, w as f32, h as f32]);
            }
            let scale = telling.scale?.max(1) as f32;
            let (w, h) = telling.mode?;
            let (x, y) = telling.origin?;
            Some([x as f32, y as f32, w as f32 / scale, h as f32 / scale])
        }
    }

    impl Dispatch<WlRegistry, ()> for Outputs {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                if interface == WlOutput::interface().name {
                    let index = state.tellings.len();
                    // Bound right away, so that the events of the outputs
                    // arrive in this order.
                    let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, index);
                    state.outputs.push(output);
                    state.tellings.push(Telling::default());
                } else if interface == ZxdgOutputManagerV1::interface().name {
                    state.manager = Some(registry.bind(name, version.min(3), qh, ()));
                }
            }
        }
    }

    impl Dispatch<WlOutput, usize> for Outputs {
        fn event(
            state: &mut Self,
            _: &WlOutput,
            event: wl_output::Event,
            index: &usize,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let Some(telling) = state.tellings.get_mut(*index) else {
                return;
            };
            match event {
                wl_output::Event::Geometry { x, y, .. } => telling.origin = Some((x, y)),
                wl_output::Event::Mode { flags, width, height, .. } => {
                    if flags == WEnum::Value(wl_output::Mode::Current) {
                        telling.mode = Some((width, height));
                    }
                }
                wl_output::Event::Scale { factor } => telling.scale = Some(factor),
                wl_output::Event::Name { name } => telling.name = Some(name),
                _ => {}
            }
        }
    }

    impl Dispatch<ZxdgOutputV1, usize> for Outputs {
        fn event(
            state: &mut Self,
            _: &ZxdgOutputV1,
            event: zxdg_output_v1::Event,
            index: &usize,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let Some(telling) = state.tellings.get_mut(*index) else {
                return;
            };
            match event {
                zxdg_output_v1::Event::LogicalPosition { x, y } => {
                    telling.logical_origin = Some((x, y))
                }
                zxdg_output_v1::Event::LogicalSize { width, height } => {
                    telling.logical_size = Some((width, height))
                }
                _ => {}
            }
        }
    }

    impl Dispatch<ZxdgOutputManagerV1, ()> for Outputs {
        fn event(
            _: &mut Self,
            _: &ZxdgOutputManagerV1,
            _: <ZxdgOutputManagerV1 as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    let conn = Connection::connect_to_env().ok()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = Outputs::default();
    // One round trip for the globals (and the binds sent for them), one for
    // the events of the bound outputs.
    queue.roundtrip(&mut state).ok()?;
    queue.roundtrip(&mut state).ok()?;
    // The manager is only known once the first round trip is over.
    if let Some(manager) = &state.manager {
        let outputs: Vec<WlOutput> = state.outputs.clone();
        for (index, output) in outputs.iter().enumerate() {
            let xdg = manager.get_xdg_output(output, &qh, index);
            if let Some(telling) = state.tellings.get_mut(index) {
                telling.xdg = Some(xdg);
            }
        }
        queue.roundtrip(&mut state).ok()?;
        queue.roundtrip(&mut state).ok()?;
    }
    Some(
        state
            .tellings
            .iter()
            .enumerate()
            .map(|(index, telling)| OutputInfo {
                name: telling.name.clone().unwrap_or_default(),
                rect: state.rect(index),
            })
            .collect(),
    )
}

/// The job file is scratch for the helper, so it lives in the temp dir and
/// not among the app data; the helper deletes it once it has read it.
fn job_file_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "reminder-popup-{}-{}.json",
        std::process::id(),
        uuid::Uuid::new_v4()
    ))
}

// ── Wayland: keep the keyboard focus from leaving the popup ───────────────

/// Keeps Alt+Tab and the compositor's other keyboard shortcuts from taking
/// the user away from the popup on Wayland. winit does not expose
/// `zwp_keyboard_shortcuts_inhibit_v1`, so the helper binds it on winit's own
/// Wayland display and surface (through raw-window-handle): a
/// `zwp_keyboard_shortcuts_inhibitor_v1` makes the compositor ignore its own
/// shortcuts while the surface has keyboard focus. The inhibitor is requested
/// on every helper (the card and the dimmed monitors alike), so whichever one
/// the compositor focuses stops the shortcuts.
/// Without the protocol (a compositor that does not implement it) the popup
/// still shows, only Alt+Tab stays with the compositor. GNOME asks the user
/// once per application whether it may inhibit shortcuts and remembers the
/// answer.
mod wayland_shortcuts {
    use std::time::Instant;

    use raw_window_handle::{
        HasDisplayHandle as _, HasWindowHandle as _, RawDisplayHandle, RawWindowHandle,
    };
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::protocol::wl_callback::{self, WlCallback};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_seat::{self, WlSeat};
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::{
        self, ZwpKeyboardShortcutsInhibitManagerV1,
    };
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::{
        self, ZwpKeyboardShortcutsInhibitorV1,
    };

    /// Globals seen on a connection of our own (only their names are needed).
    #[derive(Default)]
    struct Globals {
        manager: Option<(u32, u32)>,
        seats: Vec<(u32, u32)>,
    }

    impl Dispatch<WlRegistry, ()> for Globals {
        fn event(
            state: &mut Self,
            _: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                if interface == ZwpKeyboardShortcutsInhibitManagerV1::interface().name {
                    if state.manager.is_none() {
                        state.manager = Some((name, version.min(1)));
                    }
                } else if interface == WlSeat::interface().name {
                    state.seats.push((name, version.min(1)));
                }
            }
        }
    }

    /// The objects created on winit's connection. Events are only drained
    /// with `dispatch_pending` (see `ShortcutGuard::poll`), never by reading
    /// the socket, so winit's own events stay untouched.
    #[derive(Default)]
    struct Bound {
        active: Vec<ObjectId>,
        inhibitors: usize,
        reported: Option<usize>,
        unanswered_logged: bool,
    }

    impl Dispatch<WlRegistry, ()> for Bound {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSeat, ()> for Bound {
        fn event(
            _: &mut Self,
            _: &WlSeat,
            _: wl_seat::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwpKeyboardShortcutsInhibitManagerV1, ()> for Bound {
        fn event(
            _: &mut Self,
            _: &ZwpKeyboardShortcutsInhibitManagerV1,
            _: zwp_keyboard_shortcuts_inhibit_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, ()> for Bound {
        fn event(
            state: &mut Self,
            inhibitor: &ZwpKeyboardShortcutsInhibitorV1,
            event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let id = inhibitor.id();
            match event {
                zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => {
                    if !state.active.contains(&id) {
                        state.active.push(id);
                    }
                }
                zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                    state.active.retain(|a| *a != id);
                }
                _ => {}
            }
        }
    }

    /// Holds the Wayland objects of the inhibitor alive for as long as the
    /// helper's window is shown. The connection shares winit's `wl_display`
    /// and never disconnects it (it is a foreign display).
    pub struct ShortcutGuard {
        #[allow(dead_code)]
        conn: Connection,
        queue: EventQueue<Bound>,
        state: Bound,
        /// When the inhibitor was requested, to notice a compositor that
        /// does not answer (GNOME waits for the user's permission).
        requested: Instant,
        #[allow(dead_code)]
        registry: WlRegistry,
        #[allow(dead_code)]
        surface: WlSurface,
        #[allow(dead_code)]
        manager: ZwpKeyboardShortcutsInhibitManagerV1,
        #[allow(dead_code)]
        seats: Vec<WlSeat>,
        #[allow(dead_code)]
        inhibitors: Vec<ZwpKeyboardShortcutsInhibitorV1>,
    }

    impl ShortcutGuard {
        /// Dispatches the inhibitor's already-received events (without
        /// reading the socket) and logs when the compositor activates or
        /// deactivates the inhibitor; e.g. GNOME denies it when the user
        /// refuses the permission dialog.
        pub fn poll(&mut self) {
            let _ = self.queue.dispatch_pending(&mut self.state);
            let active = self.state.active.len();
            if self.state.reported != Some(active) {
                self.state.reported = Some(active);
                if active == 0 && self.state.inhibitors > 0 {
                    self.state.unanswered_logged = false;
                }
                crate::dlog!(
                    "Reminder: popup helper {}: keyboard shortcuts inhibitor active on {} of {} seat(s)",
                    std::process::id(),
                    active,
                    self.state.inhibitors
                );
            }
            if active == 0
                && self.state.inhibitors > 0
                && !self.state.unanswered_logged
                && self.requested.elapsed().as_secs() >= 8
            {
                self.state.unanswered_logged = true;
                crate::dlog!(
                    "Reminder: popup helper {}: the compositor has not accepted the shortcuts inhibitor: on GNOME, the popup is blocked until the dialog \"Allow inhibiting shortcuts\" is answered (Allow is remembered for the app)",
                    std::process::id()
                );
            }
        }
    }

    /// The Wayland display and surface pointers of the helper's window, to
    /// pass to `hold_shortcuts` (see there). `None` when the window is not on
    /// Wayland.
    pub fn surface_handles(cc: &eframe::CreationContext<'_>) -> Option<(usize, usize)> {
        let display_ptr = match cc.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Wayland(handle) => handle.display.as_ptr(),
            _ => return None,
        };
        let surface_ptr = match cc.window_handle().ok()?.as_raw() {
            RawWindowHandle::Wayland(handle) => handle.surface.as_ptr(),
            _ => return None,
        };
        Some((display_ptr as usize, surface_ptr as usize))
    }

    /// Asks the compositor to ignore its keyboard shortcuts while the
    /// helper's surface has keyboard focus. Called once the window has
    /// focus: the inhibitor only takes effect on the focused surface, and
    /// GNOME asks the user only when a focused window requests it. Returns
    /// `None` when the compositor lacks the protocol.
    ///
    /// Nothing is read from winit's Wayland display here: a roundtrip on it
    /// from inside the event loop would read and swallow winit's pending
    /// events (a key pressed meanwhile could be lost). The global names come
    /// from a connection of our own and the requests are only flushed.
    ///
    /// # Safety
    /// `display_ptr` and `surface_ptr` must be the live Wayland display and
    /// `wl_surface` of the helper's window (from `surface_handles`).
    pub unsafe fn hold_shortcuts(
        display_ptr: *mut std::ffi::c_void,
        surface_ptr: *mut std::ffi::c_void,
    ) -> Option<ShortcutGuard> {
        // Global names are per display, so a connection of our own lists the
        // same ones winit's display has (without touching winit's queue).
        let probe = Connection::connect_to_env().ok()?;
        let mut probe_queue = probe.new_event_queue::<Globals>();
        let probe_qh = probe_queue.handle();
        let _probe_registry = probe.display().get_registry(&probe_qh, ());
        let mut globals = Globals::default();
        if let Err(err) = probe_queue.roundtrip(&mut globals) {
            crate::dlog!("Reminder: popup helper: Wayland global probe failed: {err}");
            return None;
        }
        let Some((manager_name, manager_version)) = globals.manager else {
            crate::dlog!(
                "Reminder: popup helper {}: compositor has no keyboard-shortcuts-inhibit; Alt+Tab stays with the compositor",
                std::process::id()
            );
            return None;
        };

        // SAFETY: the caller guarantees both pointers are winit's live
        // Wayland connection and window, which outlive this helper's app.
        let backend = Backend::from_foreign_display(display_ptr.cast());
        let conn = Connection::from_backend(backend);
        // SAFETY: same as above: the `wl_surface` proxy is winit's and stays
        // alive while the window exists.
        let surface_id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface_ptr.cast()) }.ok()?;
        let surface = WlSurface::from_id(&conn, surface_id).ok()?;

        let queue = conn.new_event_queue::<Bound>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let manager =
            registry.bind::<ZwpKeyboardShortcutsInhibitManagerV1, _, _>(
                manager_name,
                manager_version,
                &qh,
                (),
            );
        let mut seats = Vec::with_capacity(globals.seats.len());
        let mut inhibitors = Vec::with_capacity(globals.seats.len());
        for &(name, version) in &globals.seats {
            let seat = registry.bind::<WlSeat, _, _>(name, version, &qh, ());
            // Wire order of the request is (new id, surface, seat).
            inhibitors.push(manager.inhibit_shortcuts(&surface, &seat, &qh, ()));
            seats.push(seat);
        }
        if let Err(err) = conn.flush() {
            crate::dlog!("Reminder: popup helper: cannot flush shortcuts inhibitor: {err}");
            return None;
        }
        crate::dlog!(
            "Reminder: popup helper {}: keyboard shortcuts inhibitor requested on {} seat(s)",
            std::process::id(),
            inhibitors.len()
        );
        Some(ShortcutGuard {
            conn,
            queue,
            requested: Instant::now(),
            state: Bound {
                active: Vec::new(),
                inhibitors: inhibitors.len(),
                reported: None,
                unanswered_logged: false,
            },
            registry,
            surface,
            manager,
            seats,
            inhibitors,
        })
    }

    /// Tells when the compositor has shown a frame of the window (the
    /// `done` event of a `wl_callback` asked for before that frame was
    /// committed).
    pub struct FrameWatch {
        conn: Connection,
        surface: WlSurface,
        queue: EventQueue<Frame>,
        _callback: Option<WlCallback>,
        frame: Frame,
    }

    #[derive(Default)]
    struct Frame {
        done: bool,
    }

    impl Dispatch<WlCallback, ()> for Frame {
        fn event(
            state: &mut Self,
            _: &WlCallback,
            event: wl_callback::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_callback::Event::Done { .. } = event {
                state.done = true;
            }
        }
    }

    impl FrameWatch {
        /// Asks about the frame committed next; `None` when the request
        /// could not be sent.
        pub fn watch_next(&mut self) -> Option<Instant> {
            self.frame.done = false;
            let _ = self._callback.take();
            let surface = self.surface.clone();
            let handle = self.queue.handle();
            let callback = surface.frame(&handle, ());
            self._callback = Some(callback);
            self.conn.flush().ok()?;
            Some(Instant::now())
        }

        /// Whether the compositor showed the frame `watch_next` asked
        /// about; polls the event without reading the socket.
        pub fn shown(&mut self) -> bool {
            let _ = self.queue.dispatch_pending(&mut self.frame);
            self.frame.done
        }
    }

    /// A frame watch on the helper's window; `None` off Wayland.
    ///
    /// # Safety
    /// `display_ptr` and `surface_ptr` must be the live Wayland display
    /// and `wl_surface` of the helper's window (from `surface_handles`).
    pub unsafe fn frame_watch(
        display_ptr: *mut std::ffi::c_void,
        surface_ptr: *mut std::ffi::c_void,
    ) -> Option<FrameWatch> {
        let backend = Backend::from_foreign_display(display_ptr.cast());
        let conn = Connection::from_backend(backend);
        let surface_id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface_ptr.cast()) }.ok()?;
        let surface = WlSurface::from_id(&conn, surface_id).ok()?;
        Some(FrameWatch {
            queue: conn.new_event_queue::<Frame>(),
            _callback: None,
            frame: Frame::default(),
            conn,
            surface,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Reminder, ReminderConfig, ReminderSchedule};

    fn reminder(id: &str) -> Reminder {
        Reminder {
            id: id.to_string(),
            created_at: 0,
            enabled: true,
            schedule: ReminderSchedule::Interval {
                interval_ms: 3_600_000,
            },
            config: ReminderConfig {
                icon: "bolt".to_string(),
                color: "#7c5cff".to_string(),
                message: format!("popup {id}"),
                display_ms: 60_000,
            },
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Helper {
        /// Exits right away, like a helper whose popup was dismissed.
        Exiting,
        /// Stays up until it is stopped.
        Running,
        /// Fails to start.
        Failing,
    }

    /// Pins the probed layout so the test does not depend on the machine
    /// (and keeps the background probe from overwriting it).
    fn set_layout(host: &mut PopupHost, layout: DisplayLayout) {
        *host.monitor.layout.lock().unwrap() = Some(layout);
        host.monitor.probing.store(true, Ordering::Release);
    }

    fn host(kind: Helper) -> (PopupHost, Arc<Mutex<Vec<String>>>) {
        let started = Arc::new(Mutex::new(Vec::new()));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, _, card| {
            started_in_spawn
                .lock()
                .unwrap()
                .push(active.reminder.id.clone());
            if kind == Helper::Failing {
                return Err(io::Error::other("cannot start"));
            }
            let mut command = Command::new("sleep");
            command.arg(if kind == Helper::Running { "30" } else { "0" });
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout::default());
        (host, started)
    }

    fn running(host: &mut PopupHost) -> bool {
        host.workers
            .iter_mut()
            .any(|w| matches!(w.child.try_wait(), Ok(None)))
    }

    #[test]
    fn the_helper_is_started_only_by_a_job_flag_with_a_path() {
        let paths =
            |args: &[&str]| -> Option<PathBuf> { job_path_from(args.iter().map(OsString::from)) };
        assert_eq!(
            paths(&["--popup", "/tmp/job.json"]),
            Some(PathBuf::from("/tmp/job.json"))
        );
        assert_eq!(
            paths(&["--autostart", "--popup", "job.json"]).as_deref(),
            Some(Path::new("job.json"))
        );
        assert_eq!(paths(&["--autostart", "--minimized"]), None);
        assert_eq!(paths(&["--popup"]), None);
        assert_eq!(paths(&[]), None);
    }

    #[test]
    fn a_helper_runs_while_a_popup_is_active() {
        let (mut host, started) = host(Helper::Running);
        let popup = SharedPopup::default();
        assert!(started.lock().unwrap().is_empty());

        host.sync(&popup);
        assert!(started.lock().unwrap().is_empty());

        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        assert!(running(&mut host));
        assert_eq!(*started.lock().unwrap(), ["first"]);

        // A queued popup does not start another helper: the first one keeps
        // showing the current popup.
        popup.lock().unwrap().show(reminder("second"), 2_000);
        host.sync(&popup);
        assert!(running(&mut host));
        assert_eq!(*started.lock().unwrap(), ["first"]);

        // The popup is gone (e.g. its display time ran out): the helper is stopped.
        popup.lock().unwrap().tick(61_000);
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));
        host.sync(&popup);
        assert!(running(&mut host));
        assert_eq!(*started.lock().unwrap(), ["first", "second"]);

        popup.lock().unwrap().tick(122_000);
        host.sync(&popup);
        assert!(!running(&mut host));
        assert_eq!(*started.lock().unwrap(), ["first", "second"]);
    }

    #[test]
    fn a_helper_that_exited_dismisses_its_popup_and_the_next_one_is_shown() {
        let (mut host, started) = host(Helper::Exiting);
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        popup.lock().unwrap().show(reminder("second"), 2_000);
        host.sync(&popup);
        let mut worker = host.workers.pop().unwrap();
        let _ = worker.child.kill();
        let _ = worker.child.wait();
        host.workers.push(worker);
        assert_eq!(*started.lock().unwrap(), ["first"]);

        host.sync(&popup);
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));
        assert!(!host.workers.is_empty());
        assert_eq!(*started.lock().unwrap(), ["first", "second"]);
    }

    #[test]
    fn a_helper_that_exited_after_the_popup_moved_on_dismisses_nothing() {
        // The first helper exits by itself (late), the following ones stay up.
        let started = Arc::new(Mutex::new(0));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, _, card| {
            let first = {
                let mut count = started_in_spawn.lock().unwrap();
                let first = *count == 0;
                *count += 1;
                first
            };
            let mut command = Command::new("sleep");
            command.arg(if first { "0" } else { "30" });
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout::default());
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        popup.lock().unwrap().show(reminder("second"), 2_000);
        host.sync(&popup);
        // Make sure the first helper has exited.
        let mut worker = host.workers.pop().unwrap();
        let _ = worker.child.kill();
        let _ = worker.child.wait();
        host.workers.push(worker);

        // The main window's timer ends the first popup: the next one gets a
        // helper of its own, and the exit of the old one dismisses nothing.
        popup.lock().unwrap().tick(61_000);
        host.sync(&popup);
        assert_eq!(host.workers.first().unwrap().reminder_id, "second");
        assert!(running(&mut host));
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));

        host.sync(&popup);
        assert!(running(&mut host));
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));
    }

    #[test]
    fn a_helper_that_cannot_start_is_not_retried_for_the_same_popup() {
        let (mut host, started) = host(Helper::Failing);
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        host.sync(&popup);
        assert_eq!(*started.lock().unwrap(), ["first"]);
        // The popup stays active, as when the user ignores it.
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("first"));
    }

    #[test]
    fn a_failed_start_does_not_stick_to_the_next_popup() {
        // "first" cannot start its helper, every other popup can.
        let started = Arc::new(Mutex::new(Vec::new()));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, _, card| {
            started_in_spawn
                .lock()
                .unwrap()
                .push(active.reminder.id.clone());
            if active.reminder.id == "first" {
                return Err(io::Error::other("cannot start"));
            }
            let mut command = Command::new("sleep");
            command.arg("30");
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout::default());
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        popup.lock().unwrap().show(reminder("second"), 2_000);
        host.sync(&popup);
        assert_eq!(host.failed, ["first"]);

        // The next popup gets its own chance: its helper starts and runs.
        popup.lock().unwrap().tick(61_000);
        host.sync(&popup);
        assert!(running(&mut host));
        assert_eq!(*started.lock().unwrap(), ["first", "second"]);
        assert!(host.failed.is_empty());
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));
    }

    #[test]
    fn a_failed_start_is_forgotten_once_its_popup_is_gone() {
        let (mut host, started) = host(Helper::Failing);
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        assert_eq!(host.failed, ["first"]);

        // No popup: nothing to remember.
        popup.lock().unwrap().dismiss(2_000);
        host.sync(&popup);
        assert!(host.failed.is_empty());

        // The next popup is tried (and fails) on its own.
        popup.lock().unwrap().show(reminder("second"), 3_000);
        host.sync(&popup);
        assert_eq!(*started.lock().unwrap(), ["first", "second"]);
        assert_eq!(host.failed, ["second"]);
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));
    }

    #[test]
    fn stopping_the_host_stops_the_helper() {
        let (mut host, _) = host(Helper::Running);
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        assert!(running(&mut host));
        host.stop();
        assert!(host.workers.is_empty());
        // The popup itself is left to the main window.
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("first"));
    }

    #[test]
    fn a_job_keeps_the_remaining_display_time_and_the_monitor() {
        let mut popup = PopupState::default();
        popup.show(reminder("first"), 1_000);
        let active = popup.active.clone().unwrap();

        let job = PopupJob::new(&active, 1_000, 2, false);
        assert_eq!(job.display_ms, 60_000);
        assert_eq!(job.config.message, "popup first");
        assert_eq!(job.monitor, 2);
        assert!(!job.card);

        let job = PopupJob::new(&active, 31_000, 0, true);
        assert_eq!(job.display_ms, 30_000);
        assert!(job.card);
        // Once the popup window was on screen the remaining time counts
        // from that moment, not from the reminder firing.
        let mut shown = active.clone();
        shown.shown_at_ms = Some(30_000);
        assert_eq!(PopupJob::new(&shown, 31_000, 0, true).display_ms, 59_000);
        let state = job.into_popup_state(40_000);
        assert_eq!(state.active.as_ref().unwrap().display_ms, 30_000);
        assert_eq!(state.active.as_ref().unwrap().start_at_ms, 40_000);
        assert_eq!(
            state.active.as_ref().unwrap().reminder.config.message,
            "popup first"
        );
        // Not the main window's reminder: the helper never touches the app data.
        assert_ne!(state.active.as_ref().unwrap().reminder.id, "first");

        // A job file written before the monitor (or the card flag) was added
        // still loads: the helper draws the card on the first output.
        let old = r##"{"config":{"icon":"bolt","color":"#fff","message":"old","displayMs":60000},"display_ms":1000}"##;
        let job: PopupJob = serde_json::from_str(old).expect("old job");
        assert_eq!(job.display_ms, 1_000);
        assert_eq!(job.monitor, 0);
        assert!(job.card);
    }

    #[test]
    fn the_layout_counts_every_output_and_finds_the_primary_one() {
        let names: Vec<String> = ["HDMI-1", "DP-1", "DP-2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            layout_from(&names, Some("DP-2")),
            DisplayLayout { primary: 2, outputs: 3, span: None }
        );
        // No primary reported, or a connector that is not among the outputs:
        // the first output.
        assert_eq!(
            layout_from(&names, None),
            DisplayLayout { primary: 0, outputs: 3, span: None }
        );
        assert_eq!(
            layout_from(&names, Some("eDP-1")),
            DisplayLayout { primary: 0, outputs: 3, span: None }
        );
        // A compositor without output names still has one output.
        assert_eq!(
            layout_from(&[], None),
            DisplayLayout { primary: 0, outputs: 1, span: None }
        );
    }

    #[test]
    fn a_popup_covers_every_output_with_the_card_on_the_primary() {
        let started = Arc::new(Mutex::new(Vec::new()));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, monitor, card| {
            started_in_spawn.lock().unwrap().push((monitor, card));
            let mut command = Command::new("sleep");
            command.arg("30");
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout { primary: 1, outputs: 3, span: None });
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);

        // Secondary outputs first, the primary (card) helper last so that its
        // window is mapped and focused last.
        assert_eq!(
            *started.lock().unwrap(),
            [(0, false), (2, false), (1, true)]
        );
        assert_eq!(host.workers.len(), 3);
        assert_eq!(
            host.workers
                .iter()
                .filter(|w| w.card && w.reminder_id == "first")
                .count(),
            1
        );
        assert!(host.is_showing(&popup));
        host.stop();
        assert!(host.workers.is_empty());
    }

    #[test]
    fn a_dismissal_on_a_secondary_monitor_closes_the_whole_popup() {
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, _, card| {
            let mut command = Command::new("sleep");
            command.arg("30");
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout { primary: 1, outputs: 2, span: None });
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        assert_eq!(host.workers.len(), 2);

        // The secondary helper exits normally (Esc pressed on that monitor):
        // the popup is dismissed and the primary helper is stopped.
        let index = host
            .workers
            .iter()
            .position(|w| !w.card)
            .expect("secondary helper");
        let mut worker = host.workers.remove(index);
        let _ = worker.child.kill();
        let _ = worker.child.wait();
        worker.child = Command::new("sleep").arg("0").spawn().unwrap();
        let _ = worker.child.wait();
        host.workers.push(worker);
        host.sync(&popup);
        assert!(!popup.lock().unwrap().is_active());
        assert!(host.workers.is_empty());
    }

    #[test]
    fn a_crashed_secondary_helper_leaves_the_primary_popup_showing() {
        let started = Arc::new(Mutex::new(0));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, _, card| {
            *started_in_spawn.lock().unwrap() += 1;
            let mut command = Command::new("sleep");
            command.arg("30");
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout { primary: 0, outputs: 2, span: None });
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        assert_eq!(*started.lock().unwrap(), 2);

        let index = host
            .workers
            .iter()
            .position(|w| !w.card)
            .expect("secondary helper");
        let mut worker = host.workers.remove(index);
        let _ = worker.child.kill();
        let _ = worker.child.wait();
        worker.child = Command::new("false").spawn().unwrap();
        let _ = worker.child.wait();
        host.workers.push(worker);
        host.sync(&popup);

        // The primary helper still shows the popup; the dead secondary one is
        // not respawned.
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("first"));
        assert_eq!(*started.lock().unwrap(), 2);
        assert_eq!(host.workers.len(), 1);
        assert!(host.workers[0].card);
        host.stop();
    }

    #[test]
    fn a_primary_helper_that_cannot_start_kills_the_secondary_ones() {
        let started = Arc::new(Mutex::new(Vec::new()));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _, monitor, card| {
            started_in_spawn.lock().unwrap().push((monitor, card));
            if card {
                return Err(io::Error::other("cannot start"));
            }
            let mut command = Command::new("sleep");
            command.arg("30");
            Ok(Worker {
                child: command.spawn()?,
                reminder_id: active.reminder.id.clone(),
                job_path: PathBuf::new(),
                card,
            })
        }));
        set_layout(&mut host, DisplayLayout { primary: 0, outputs: 2, span: None });
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);

        assert_eq!(*started.lock().unwrap(), [(1, false), (0, true)]);
        assert!(host.workers.is_empty());
        assert_eq!(host.failed, ["first"]);
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("first"));
    }

    #[test]
    fn the_primary_connector_is_read_from_the_display_config_reply() {
        use std::str::FromStr;
        use zbus::zvariant::{Dict, Signature, StructureBuilder, Value};

        let signature = |s: &str| Signature::from_str(s).expect("signature");
        let spec = |connector: &str| {
            StructureBuilder::new()
                .add_field(connector.to_string())
                .add_field("Vendor".to_string())
                .add_field("Product".to_string())
                .add_field("Serial".to_string())
                .build()
                .expect("spec")
        };
        let specs = |connectors: &[&str]| {
            let mut specs = Array::new(&signature("(ssss)"));
            for connector in connectors {
                specs
                    .append(Value::Structure(spec(connector)))
                    .expect("spec");
            }
            specs
        };
        let props = || Value::Dict(Dict::new(&signature("s"), &signature("v")));
        let logical = |x: i32, primary: bool, connectors: &[&str]| {
            Value::Structure(
                StructureBuilder::new()
                    .add_field(x)
                    .add_field(0)
                    .add_field(1.0_f64)
                    .add_field(0_u32)
                    .add_field(primary)
                    .add_field(specs(connectors))
                    .append_field(props())
                    .build()
                    .expect("logical monitor"),
            )
        };
        let state = |logicals: &[Value<'static>]| {
            let mut list = Array::new(&signature("(iiduba(ssss)a{sv})"));
            for monitor in logicals {
                list.append(monitor.clone()).expect("logical monitor");
            }
            StructureBuilder::new()
                .add_field(7_u32)
                .add_field(Array::new(&signature("((ssss)a(siiddada{sv})a{sv})")))
                .add_field(list)
                .append_field(props())
                .build()
                .expect("state")
        };

        // The monitor flagged primary, not the first one.
        let reply = state(&[
            logical(0, false, &["HDMI-1"]),
            logical(1920, true, &["DP-1", "DP-2"]),
        ]);
        assert_eq!(connector_of_primary(&reply).as_deref(), Some("DP-1"));

        // No primary flag: nothing to go by.
        let reply = state(&[logical(0, false, &["HDMI-1"])]);
        assert!(connector_of_primary(&reply).is_none());

        // Nothing in the reply: nothing to go by either.
        let empty = StructureBuilder::new()
            .add_field(7_u32)
            .add_field(Array::new(&signature("((ssss)a(siiddada{sv})a{sv})")))
            .add_field(Array::new(&signature("(iiduba(ssss)a{sv})")))
            .build()
            .expect("empty state");
        assert!(connector_of_primary(&empty).is_none());
    }
}
