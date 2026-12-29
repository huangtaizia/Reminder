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
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::icons::IconSet;
use crate::popup::{self, ActivePopup, PopupJob, PopupState, SharedPopup};
use crate::scheduler::now_ms;

/// Command-line flag that starts this executable as the popup helper.
const WORKER_FLAG: &str = "--popup";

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

    let viewport = popup::popup_viewport_builder(1.0, Some(crate::app::load_window_icon()));
    let options = crate::native_options(viewport);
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
            };
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )
}

/// The popup window of the helper process.
struct PopupWorker {
    popup: SharedPopup,
    icons: Arc<IconSet>,
}

impl eframe::App for PopupWorker {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        crate::app::clear_color()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut popup = self.popup.lock().unwrap_or_else(|e| e.into_inner());
        // Auto-dismiss first, so an expired popup is never painted.
        popup.tick(now_ms());
        if !popup.is_active() {
            close_window(&ctx);
            return;
        }

        popup::popup_frame_setup(&ctx);
        let close = popup::draw_popup(&ctx, ui, &mut popup, &self.icons);
        if close {
            popup.dismiss(now_ms());
        }
        // Fallback: if the popup expired while it was painted, advance as well.
        popup.tick(now_ms());
        if popup.is_active() {
            // Keep the countdown/clock/animations updating.
            ctx.request_repaint();
        } else {
            close_window(&ctx);
        }
    }

    fn on_exit(&mut self) {
        popup::unlock_cursor();
    }
}

/// Close the helper's only window, which ends the process.
fn close_window(ctx: &egui::Context) {
    popup::unlock_cursor();
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

/// A helper process showing one popup.
struct Worker {
    child: Child,
    reminder_id: String,
    job_path: PathBuf,
}

type SpawnWorker = Box<dyn FnMut(&ActivePopup, i64) -> io::Result<Worker>>;

/// Keeps a helper running for the active popup.
pub struct PopupHost {
    worker: Option<Worker>,
    /// Reminders for which starting the helper failed; they are not retried
    /// on every tick.
    failed: Vec<String>,
    spawn: SpawnWorker,
}

impl Default for PopupHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PopupHost {
    pub fn new() -> Self {
        Self::with_spawner(Box::new(spawn_worker))
    }

    fn with_spawner(spawn: SpawnWorker) -> Self {
        Self {
            worker: None,
            failed: Vec::new(),
            spawn,
        }
    }

    /// Call on every logic tick. Starts a helper for the active popup, stops
    /// it when there is nothing left to show, and treats a helper that exited
    /// as a dismissal of the popup it showed.
    pub fn sync(&mut self, popup: &SharedPopup) {
        let mut popup = popup.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(worker) = &mut self.worker {
            match worker.child.try_wait() {
                Ok(None) => {}
                Ok(Some(status)) => {
                    let worker = self.worker.take().expect("worker is running");
                    if !status.success() {
                        eprintln!("Reminder: the popup helper exited with {status}");
                    }
                    // The main window may already have moved on to the next
                    // popup; that one is not dismissed by this helper.
                    let now = now_ms();
                    if shown_id(&popup) == Some(worker.reminder_id.as_str()) {
                        popup.dismiss(now);
                    }
                }
                Err(err) => {
                    self.worker = None;
                    eprintln!("Reminder: the popup helper cannot be waited for: {err}");
                }
            }
        }

        let Some(active) = popup.active.as_ref() else {
            self.stop_worker();
            return;
        };
        if let Some(worker) = &self.worker {
            if worker.reminder_id == active.reminder.id {
                return;
            }
            // The active popup changed under the helper (a preview replaced
            // it): this helper shows a popup that is gone.
            self.stop_worker();
        }
        if self.failed.contains(&active.reminder.id) {
            return;
        }
        let now = now_ms();
        if let Err(err) = (self.spawn)(active, now).map(|worker| self.worker = Some(worker)) {
            self.failed.push(active.reminder.id.clone());
            eprintln!("Reminder: cannot show the popup: {err}");
        }
    }

    /// Stops the helper, e.g. when the app quits.
    pub fn stop(&mut self) {
        self.stop_worker();
    }

    fn stop_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.child.kill();
            let _ = worker.child.wait();
            let _ = std::fs::remove_file(&worker.job_path);
        }
    }
}

impl Drop for PopupHost {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

fn shown_id(popup: &PopupState) -> Option<&str> {
    popup.active.as_ref().map(|a| a.reminder.id.as_str())
}

/// Starts the helper for the active popup.
fn spawn_worker(active: &ActivePopup, now: i64) -> io::Result<Worker> {
    let exe = std::env::current_exe()?;
    let job_path = job_file_path();
    let job = PopupJob::new(active, now);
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
    Ok(Worker {
        child,
        reminder_id: active.reminder.id.clone(),
        job_path,
    })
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

    fn host(kind: Helper) -> (PopupHost, Arc<Mutex<Vec<String>>>) {
        let started = Arc::new(Mutex::new(Vec::new()));
        let started_in_spawn = Arc::clone(&started);
        let host = PopupHost::with_spawner(Box::new(move |active, _| {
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
            })
        }));
        (host, started)
    }

    fn running(host: &mut PopupHost) -> bool {
        host.worker
            .as_mut()
            .is_some_and(|w| matches!(w.child.try_wait(), Ok(None)))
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
        let mut worker = host.worker.take().unwrap();
        let _ = worker.child.kill();
        let _ = worker.child.wait();
        host.worker = Some(worker);
        assert_eq!(*started.lock().unwrap(), ["first"]);

        host.sync(&popup);
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("second"));
        assert!(host.worker.is_some());
        assert_eq!(*started.lock().unwrap(), ["first", "second"]);
    }

    #[test]
    fn a_helper_that_exited_after_the_popup_moved_on_dismisses_nothing() {
        // The first helper exits by itself (late), the following ones stay up.
        let started = Arc::new(Mutex::new(0));
        let started_in_spawn = Arc::clone(&started);
        let mut host = PopupHost::with_spawner(Box::new(move |active, _| {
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
            })
        }));
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        popup.lock().unwrap().show(reminder("second"), 2_000);
        host.sync(&popup);
        // Make sure the first helper has exited.
        let mut worker = host.worker.take().unwrap();
        let _ = worker.child.kill();
        let _ = worker.child.wait();
        host.worker = Some(worker);

        // The main window's timer ends the first popup: the next one gets a
        // helper of its own, and the exit of the old one dismisses nothing.
        popup.lock().unwrap().tick(61_000);
        host.sync(&popup);
        assert_eq!(host.worker.as_ref().unwrap().reminder_id, "second");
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
    fn stopping_the_host_stops_the_helper() {
        let (mut host, _) = host(Helper::Running);
        let popup = SharedPopup::default();
        popup.lock().unwrap().show(reminder("first"), 1_000);
        host.sync(&popup);
        assert!(running(&mut host));
        host.stop();
        assert!(host.worker.is_none());
        // The popup itself is left to the main window.
        assert_eq!(shown_id(&popup.lock().unwrap()), Some("first"));
    }

    #[test]
    fn a_job_keeps_the_remaining_display_time() {
        let mut popup = PopupState::default();
        popup.show(reminder("first"), 1_000);
        let active = popup.active.clone().unwrap();

        let job = PopupJob::new(&active, 1_000);
        assert_eq!(job.display_ms, 60_000);
        assert_eq!(job.config.message, "popup first");

        let job = PopupJob::new(&active, 31_000);
        assert_eq!(job.display_ms, 30_000);
        let state = job.into_popup_state(40_000);
        assert_eq!(state.active.as_ref().unwrap().display_ms, 30_000);
        assert_eq!(state.active.as_ref().unwrap().start_at_ms, 40_000);
        assert_eq!(
            state.active.as_ref().unwrap().reminder.config.message,
            "popup first"
        );
        // Not the main window's reminder: the helper never touches the app data.
        assert_ne!(state.active.as_ref().unwrap().reminder.id, "first");
    }
}
