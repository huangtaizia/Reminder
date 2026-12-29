use crate::model::{PersistedState, Reminder, SettingsPatch};
use std::fs;
use std::path::{Path, PathBuf};

/// Electron-compatible application data directory.
/// Windows: `%APPDATA%\Reminder`. Linux: `$XDG_CONFIG_HOME/Reminder`
/// (usually `~/.config/Reminder`).
#[cfg(windows)]
pub fn user_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Reminder")
}

#[cfg(target_os = "linux")]
pub fn user_data_dir() -> PathBuf {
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
pub fn user_data_dir() -> PathBuf {
    PathBuf::from(".").join("Reminder")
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
            let tmp = target.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() && fs::rename(&tmp, &target).is_ok() {
                let bak = legacy.with_extension("json.bak");
                let _ = fs::rename(&legacy, bak);
                break;
            }
        }
    }
}

pub fn read_state() -> PersistedState {
    migrate_if_needed();
    read_valid_state(&state_path()).unwrap_or_default()
}

pub fn write_state(state: &PersistedState) {
    let p = state_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_string_pretty(state) else {
        return;
    };
    let tmp = PathBuf::from(format!("{}.tmp", p.display()));
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
}

pub fn upsert_reminder(reminder: &Reminder) -> PersistedState {
    let mut state = read_state();
    if let Some(idx) = state.reminders.iter().position(|r| r.id == reminder.id) {
        state.reminders[idx] = reminder.clone();
    } else {
        state.reminders.insert(0, reminder.clone());
    }
    write_state(&state);
    state
}

pub fn delete_reminder(id: &str) -> PersistedState {
    let mut state = read_state();
    state.reminders.retain(|r| r.id != id);
    write_state(&state);
    state
}

pub fn set_settings(patch: &SettingsPatch) -> PersistedState {
    let mut state = read_state();
    state.settings.apply(patch);
    write_state(&state);
    state
}

pub fn reset_all() -> PersistedState {
    let next = PersistedState::default();
    write_state(&next);
    next
}
