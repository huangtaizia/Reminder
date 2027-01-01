use crate::model::{PersistedState, Reminder, SettingsPatch};
use std::fs;
use std::path::{Path, PathBuf};

/// Electron-compatible application data directory.
/// Windows: `%APPDATA%\Reminder`. Linux: `$XDG_CONFIG_HOME/Reminder`
/// (usually `~/.config/Reminder`).
///
/// Unit tests replace it with a private directory for their own thread,
/// so they never read or write the user's state file.
pub fn user_data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = test_user_data_dir() {
        return dir;
    }
    platform_user_data_dir()
}

#[cfg(windows)]
fn platform_user_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Reminder")
}

#[cfg(target_os = "linux")]
fn platform_user_data_dir() -> PathBuf {
    let base = if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg);
        if p.is_absolute() {
            p
        } else {
            home_config_dir()
        }
    } else {
        home_config_dir()
    };
    base.join("Reminder")
}

#[cfg(target_os = "linux")]
fn home_config_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".config"))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_user_data_dir() -> PathBuf {
    PathBuf::from(".").join("Reminder")
}

#[cfg(test)]
thread_local! {
    static TEST_USER_DATA_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Points the store at `dir` for the current thread (`None` restores the
/// platform directory).
#[cfg(test)]
pub(crate) fn test_set_user_data_dir(dir: Option<PathBuf>) {
    TEST_USER_DATA_DIR.with(|slot| *slot.borrow_mut() = dir);
}

#[cfg(test)]
fn test_user_data_dir() -> Option<PathBuf> {
    TEST_USER_DATA_DIR.with(|slot| slot.borrow().clone())
}

pub fn data_dir() -> PathBuf {
    let dir = user_data_dir().join("data");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

fn legacy_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            out.push(exe_dir.join("data").join("state.json"));
        }
    }
    out.push(user_data_dir().join("data").join("state.json"));
    out
}

/// Serializes state read-modify-write cycles between the tray service and
/// the window process (Linux). On other platforms there is one process, so
/// this is a no-op.
struct StateLock {
    #[cfg(target_os = "linux")]
    _file: fs::File,
}

#[cfg(target_os = "linux")]
fn lock_state() -> Option<StateLock> {
    use std::os::unix::io::AsRawFd;
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(dir.join("state.lock"))
        .ok()?;
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc == 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        break;
    }
    Some(StateLock { _file: file })
}

#[cfg(not(target_os = "linux"))]
fn lock_state() -> Option<StateLock> {
    Some(StateLock {})
}

/// State modification stamp used by the tray service and the window process
/// to notice changes made by the other one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn state_stamp() -> Option<(u64, u64, u64)> {
    let meta = fs::metadata(state_path()).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((modified.as_secs(), u64::from(modified.subsec_nanos()), meta.len()))
}

fn read_valid_state(path: &Path) -> Option<PersistedState> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed: PersistedState = serde_json::from_str(&raw).ok()?;
    if parsed.version != 1 {
        return None;
    }
    Some(parsed)
}

/// One-time migration from legacy portable location, mirroring the Electron store.
pub fn migrate_if_needed() {
    let target = state_path();
    if let Some(parsed) = read_valid_state(&target) {
        let _ = parsed;
        return;
    }

    for legacy in legacy_paths() {
        if legacy == target {
            continue;
        }
        let Some(parsed) = read_valid_state(&legacy) else {
            continue;
        };
        let has_data = !parsed.reminders.is_empty()
            || parsed.settings.master_enabled
            || parsed.settings.run_on_startup;
        if !has_data {
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&parsed) {
            let tmp = target.with_file_name(format!(
                "state.json.{}.{}.migrate.tmp",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            if fs::write(&tmp, json).is_ok() && fs::rename(&tmp, &target).is_ok() {
                let bak = legacy.with_extension("json.bak");
                let _ = fs::rename(&legacy, bak);
                break;
            }
        }
    }
}

pub fn read_state() -> PersistedState {
    let _guard = lock_state();
    read_state_locked()
}

fn read_state_locked() -> PersistedState {
    migrate_if_needed();
    read_valid_state(&state_path()).unwrap_or_default()
}

fn write_state_locked(state: &PersistedState) {
    let p = state_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_string_pretty(state) else {
        return;
    };
    // Unique scratch name: two processes may write (the service disables a
    // fired one-shot reminder while the window edits another one).
    let tmp = p.with_file_name(format!(
        "state.json.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    if fs::write(&tmp, json).is_ok() {
        if fs::rename(&tmp, &p).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn write_state(state: &PersistedState) {
    let _guard = lock_state();
    write_state_locked(state);
}

pub fn upsert_reminder(reminder: &Reminder) -> PersistedState {
    let _guard = lock_state();
    let mut state = read_state_locked();
    if let Some(idx) = state.reminders.iter().position(|r| r.id == reminder.id) {
        state.reminders[idx] = reminder.clone();
    } else {
        state.reminders.insert(0, reminder.clone());
    }
    write_state_locked(&state);
    state
}

pub fn delete_reminder(id: &str) -> PersistedState {
    let _guard = lock_state();
    let mut state = read_state_locked();
    state.reminders.retain(|r| r.id != id);
    write_state_locked(&state);
    state
}

pub fn set_settings(patch: &SettingsPatch) -> PersistedState {
    let _guard = lock_state();
    let mut state = read_state_locked();
    state.settings.apply(patch);
    write_state_locked(&state);
    state
}

pub fn reset_all() -> PersistedState {
    let _guard = lock_state();
    let next = PersistedState::default();
    write_state_locked(&next);
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppSettings, FixedRepeat, ReminderConfig, ReminderSchedule};

    /// Points the store at a private directory for the current test thread
    /// and removes it afterwards.
    struct Sandbox(PathBuf);

    impl Drop for Sandbox {
        fn drop(&mut self) {
            test_set_user_data_dir(None);
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sandbox() -> Sandbox {
        let dir = std::env::temp_dir().join(format!(
            "reminder-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        test_set_user_data_dir(Some(dir.clone()));
        Sandbox(dir)
    }

    fn state_json() -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(state_path()).expect("state file")).expect("json")
    }

    fn value(state: &PersistedState) -> serde_json::Value {
        serde_json::to_value(state).unwrap()
    }

    fn reminder(id: &str, schedule: ReminderSchedule) -> Reminder {
        Reminder {
            id: id.to_string(),
            created_at: 1_700_000_000_000,
            enabled: true,
            schedule,
            config: ReminderConfig {
                icon: "bolt".to_string(),
                color: "#7c5cff".to_string(),
                message: format!("message {id}"),
                display_ms: 60_000,
            },
        }
    }

    fn ids(state: &PersistedState) -> Vec<&str> {
        state.reminders.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn a_saved_state_keeps_the_field_names_the_electron_build_reads() {
        let _s = sandbox();
        let state = PersistedState {
            version: 1,
            settings: AppSettings {
                dark_mode: true,
                run_on_startup: true,
                start_minimized: true,
                master_enabled: true,
                last_version: Some("2.0.0".to_string()),
            },
            reminders: vec![
                reminder(
                    "interval",
                    ReminderSchedule::Interval {
                        interval_ms: 3_600_000,
                    },
                ),
                reminder(
                    "once",
                    ReminderSchedule::FixedDaily {
                        hour: 9,
                        minute: 30,
                        repeat: Some(FixedRepeat::Once),
                        once_at: Some(1_800_000_000_000),
                    },
                ),
                reminder(
                    "windowed",
                    ReminderSchedule::WindowedInterval {
                        interval_ms: 1_800_000,
                        start_hour: 8,
                        start_minute: 30,
                        end_hour: 17,
                        end_minute: 0,
                        weekdays: vec![1, 3, 5],
                        repeat: false,
                        once_at: None,
                    },
                ),
            ],
        };
        write_state(&state);
        let json = state_json();

        assert_eq!(json["version"], 1);
        assert_eq!(
            json["reminders"][0]["schedule"],
            serde_json::json!({ "type": "interval", "intervalMs": 3_600_000 })
        );
        assert_eq!(
            json["reminders"][1]["schedule"],
            serde_json::json!({
                "type": "fixedDaily", "hour": 9, "minute": 30,
                "repeat": "once", "onceAt": 1_800_000_000_000_i64
            })
        );
        assert_eq!(
            json["reminders"][2]["schedule"],
            serde_json::json!({
                "type": "windowedInterval", "intervalMs": 1_800_000,
                "startHour": 8, "startMinute": 30, "endHour": 17, "endMinute": 0,
                "weekdays": [1, 3, 5], "repeat": false
            })
        );
        assert_eq!(
            json["reminders"][0]["config"],
            serde_json::json!({
                "icon": "bolt", "color": "#7c5cff", "message": "message interval",
                "displayMs": 60_000
            })
        );
        assert_eq!(json["reminders"][0]["createdAt"], 1_700_000_000_000_i64);
        assert_eq!(json["reminders"][0]["enabled"], true);
        assert_eq!(
            json["settings"],
            serde_json::json!({
                "darkMode": true, "runOnStartup": true, "startMinimized": true,
                "masterEnabled": true, "lastVersion": "2.0.0"
            })
        );
        // Rust-side names never reach the file.
        let raw = fs::read_to_string(state_path()).unwrap();
        for name in ["once_at", "interval_ms", "display_ms", "created_at", "run_on_startup"] {
            assert!(!raw.contains(name), "{name} is written to the file");
        }

        // Reading it back gives the same state.
        assert_eq!(value(&read_state()), value(&state));
    }

    #[test]
    fn empty_optional_fields_are_left_out_of_the_file() {
        let _s = sandbox();
        let state = PersistedState {
            version: 1,
            settings: AppSettings::default(),
            reminders: vec![reminder(
                "daily",
                ReminderSchedule::FixedDaily {
                    hour: 7,
                    minute: 0,
                    repeat: None,
                    once_at: None,
                },
            )],
        };
        write_state(&state);
        let json = state_json();
        assert_eq!(
            json["reminders"][0]["schedule"],
            serde_json::json!({ "type": "fixedDaily", "hour": 7, "minute": 0 })
        );
        assert!(json["settings"].get("lastVersion").is_none());
    }

    #[test]
    fn a_state_written_by_the_electron_build_loads() {
        let _s = sandbox();
        let raw = r##"{
            "version": 1,
            "settings": { "darkMode": true, "masterEnabled": true },
            "reminders": [
                {
                    "id": "no-repeat", "createdAt": 1700000000000,
                    "schedule": { "type": "fixedDaily", "hour": 8, "minute": 15 },
                    "config": { "icon": "bolt", "color": "#ffffff", "message": "Uống nước", "displayMs": 60000 }
                },
                {
                    "id": "off", "createdAt": 1700000000000, "enabled": false,
                    "schedule": { "type": "windowedInterval", "intervalMs": 3600000, "startHour": 9,
                        "startMinute": 0, "endHour": 17, "endMinute": 0, "repeat": true },
                    "config": { "icon": "bell", "color": "#ffffff", "message": "Nghỉ mắt", "displayMs": 120000 }
                }
            ]
        }"##;
        fs::write(state_path(), raw).unwrap();

        let state = read_state();
        assert_eq!(ids(&state), ["no-repeat", "off"]);
        assert!(state.reminders[0].enabled, "enabled defaults to true");
        assert!(!state.reminders[1].enabled);
        assert_eq!(
            state.reminders[0].schedule,
            ReminderSchedule::FixedDaily {
                hour: 8,
                minute: 15,
                repeat: None,
                once_at: None
            }
        );
        assert_eq!(state.reminders[0].config.message, "Uống nước");
        assert!(state.settings.dark_mode && state.settings.master_enabled);
        assert!(!state.settings.run_on_startup);
    }

    #[test]
    fn a_damaged_or_unknown_state_file_falls_back_to_defaults() {
        let _s = sandbox();
        for raw in [
            "",
            "not json",
            r#"{ "version": 2, "settings": {}, "reminders": [] }"#,
            r#"{ "version": 1, "settings": { "darkMode": "yes" }, "reminders": [] }"#,
            r#"{ "version": 1, "reminders": [{ "id": 5 }] }"#,
        ] {
            fs::write(state_path(), raw).unwrap();
            assert_eq!(
                value(&read_state()),
                value(&PersistedState::default()),
                "file: {raw:?}"
            );
        }
    }

    #[test]
    fn upsert_adds_new_reminders_in_front_and_updates_in_place() {
        let _s = sandbox();
        let base = PersistedState {
            version: 1,
            settings: AppSettings::default(),
            reminders: vec![reminder(
                "old",
                ReminderSchedule::Interval {
                    interval_ms: 60_000,
                },
            )],
        };
        write_state(&base);

        let state = upsert_reminder(&reminder(
            "new",
            ReminderSchedule::Interval {
                interval_ms: 120_000,
            },
        ));
        assert_eq!(ids(&state), ["new", "old"]);
        assert_eq!(ids(&read_state()), ["new", "old"]);

        let mut edited = reminder(
            "old",
            ReminderSchedule::Interval {
                interval_ms: 90_000,
            },
        );
        edited.enabled = false;
        let state = upsert_reminder(&edited);
        assert_eq!(ids(&state), ["new", "old"]);
        assert!(!state.reminders[1].enabled);
        assert_eq!(
            state.reminders[1].schedule,
            ReminderSchedule::Interval {
                interval_ms: 90_000
            }
        );

        let state = delete_reminder("new");
        assert_eq!(ids(&state), ["old"]);
        assert_eq!(ids(&read_state()), ["old"]);
    }

    #[test]
    fn a_settings_patch_changes_only_the_fields_it_names() {
        let _s = sandbox();
        write_state(&PersistedState {
            version: 1,
            settings: AppSettings {
                dark_mode: false,
                ..AppSettings::default()
            },
            reminders: vec![],
        });

        let state = set_settings(&SettingsPatch {
            master_enabled: Some(true),
            last_version: Some("2.0.0".to_string()),
            ..SettingsPatch::default()
        });
        assert!(!state.settings.dark_mode, "not in the patch, kept");
        assert!(state.settings.master_enabled);
        assert_eq!(state.settings.last_version.as_deref(), Some("2.0.0"));
        assert!(!state.settings.run_on_startup);
        assert_eq!(value(&read_state()), value(&state));
    }

    #[test]
    fn reset_clears_reminders_and_settings() {
        let _s = sandbox();
        write_state(&PersistedState {
            version: 1,
            settings: AppSettings {
                run_on_startup: true,
                start_minimized: true,
                master_enabled: true,
                last_version: Some("2.0.0".to_string()),
                ..AppSettings::default()
            },
            reminders: vec![reminder(
                "x",
                ReminderSchedule::Interval {
                    interval_ms: 60_000,
                },
            )],
        });

        let state = reset_all();
        assert!(state.reminders.is_empty());
        assert!(state.settings.last_version.is_none());
        assert!(!state.settings.run_on_startup);
        assert!(!state.settings.master_enabled);
        assert_eq!(value(&read_state()), value(&PersistedState::default()));
    }
}
