use serde::{Deserialize, Serialize};

pub type Id = String;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FixedRepeat {
    Daily,
    Once,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ReminderSchedule {
    #[serde(rename_all = "camelCase")]
    Interval { interval_ms: i64 },
    #[serde(rename_all = "camelCase")]
    FixedDaily {
        hour: i64,
        minute: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<FixedRepeat>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        once_at: Option<i64>,
    },
    #[serde(rename_all = "camelCase")]
    WindowedInterval {
        interval_ms: i64,
        start_hour: i64,
        start_minute: i64,
        end_hour: i64,
        end_minute: i64,
        #[serde(default)]
        weekdays: Vec<i64>,
        #[serde(default)]
        repeat: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        once_at: Option<i64>,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ReminderConfig {
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub message: String,
    pub display_ms: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub id: Id,
    pub created_at: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub schedule: ReminderSchedule,
    pub config: ReminderConfig,
}

fn default_true() -> bool {
    true
}

impl Reminder {
    pub fn is_fixed_once(&self) -> bool {
        matches!(
            &self.schedule,
            ReminderSchedule::FixedDaily {
                repeat: Some(FixedRepeat::Once),
                ..
            }
        )
    }

    pub fn is_windowed_once(&self) -> bool {
        matches!(&self.schedule, ReminderSchedule::WindowedInterval { repeat: false, .. })
    }

    pub fn is_one_shot(&self) -> bool {
        self.is_fixed_once() || self.is_windowed_once()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_true")]
    pub dark_mode: bool,
    #[serde(default)]
    pub run_on_startup: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default)]
    pub master_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_version: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            dark_mode: true,
            run_on_startup: false,
            start_minimized: false,
            master_enabled: false,
            last_version: None,
        }
    }
}

/// Partial settings patch (only present fields are updated).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dark_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_on_startup: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_minimized: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_version: Option<String>,
}

impl AppSettings {
    pub fn apply(&mut self, patch: &SettingsPatch) {
        if let Some(v) = patch.dark_mode {
            self.dark_mode = v;
        }
        if let Some(v) = patch.run_on_startup {
            self.run_on_startup = v;
        }
        if let Some(v) = patch.start_minimized {
            self.start_minimized = v;
        }
        if let Some(v) = patch.master_enabled {
            self.master_enabled = v;
        }
        if let Some(v) = &patch.last_version {
            self.last_version = Some(v.clone());
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PersistedState {
    pub version: i64,
    #[serde(default)]
    pub settings: AppSettings,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: 1,
            settings: AppSettings::default(),
            reminders: Vec::new(),
        }
    }
}

/// Input payload for creating/updating a reminder.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ReminderInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub created_at: Option<i64>,
    #[serde(default)]
    pub enabled: Option<bool>,
    pub schedule: ReminderSchedule,
    pub config: ReminderConfig,
}

// ── Update models ───────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PortableExeAsset {
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct WindowsAssets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portable_exe: Option<PortableExeAsset>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManifest {
    #[serde(default)]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_lines: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<WindowsAssets>,
    /// Human-facing release page (GitHub releases for the GitHub backend).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
}

impl UpdateManifest {
    pub fn note_lines(&self) -> Vec<String> {
        if let Some(lines) = &self.notes_lines {
            if !lines.is_empty() {
                return lines.clone();
            }
        }
        if let Some(notes) = &self.notes {
            if !notes.trim().is_empty() {
                return notes
                    .trim()
                    .split('\n')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        Vec::new()
    }

    /// Download link for a file the user can run after downloading. Only the
    /// Windows build has one (`windows.portableExe.url`); the Linux build is
    /// updated through a package or a manual download from the release page,
    /// so the Windows executable is never offered there.
    pub fn download_url(&self) -> Option<String> {
        if !cfg!(windows) {
            return None;
        }
        self.windows
            .as_ref()
            .and_then(|w| w.portable_exe.as_ref())
            .map(|p| p.url.trim().to_string())
            .filter(|u| !u.is_empty())
    }

    pub fn release_url(&self) -> Option<String> {
        self.release_url
            .as_deref()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
    }
}

#[derive(Clone, Debug)]
pub enum UpdateCheckResult {
    Latest {
        current_version: String,
        latest_version: String,
    },
    Available {
        current_version: String,
        latest_version: String,
        manifest: UpdateManifest,
    },
    Error {
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daily_schedule_needs_no_optional_fields_in_the_file() {
        let json = r#"{"type":"fixedDaily","hour":8,"minute":30}"#;
        let schedule: ReminderSchedule = serde_json::from_str(json).unwrap();
        assert_eq!(
            schedule,
            ReminderSchedule::FixedDaily {
                hour: 8,
                minute: 30,
                repeat: None,
                once_at: None,
            }
        );
        let written = serde_json::to_string(&schedule).unwrap();
        assert_eq!(written, json, "optional fields stay out of the file");
    }

    #[test]
    fn a_missing_enabled_flag_counts_as_enabled() {
        let json = r##"{"id":"a","createdAt":1,"schedule":{"type":"interval","intervalMs":60000},"config":{"icon":"bolt","color":"#fff","message":"Hi","displayMs":60000}}"##;
        let reminder: Reminder = serde_json::from_str(json).unwrap();
        assert!(reminder.enabled);
    }

    #[test]
    fn the_windows_installer_is_only_offered_on_windows() {
        let mut manifest = UpdateManifest::default();
        manifest.windows = Some(WindowsAssets {
            portable_exe: Some(PortableExeAsset {
                url: "https://example.com/Reminder.exe".to_string(),
                sha256: None,
            }),
        });
        if cfg!(windows) {
            assert_eq!(
                manifest.download_url().as_deref(),
                Some("https://example.com/Reminder.exe")
            );
        } else {
            // A Linux user can not run a Windows .exe; only the release
            // page is offered there.
            assert_eq!(manifest.download_url(), None);
        }
    }

    #[test]
    fn blank_release_links_are_ignored() {
        let mut manifest = UpdateManifest::default();
        manifest.release_url = Some("   ".to_string());
        assert_eq!(manifest.release_url(), None);
        manifest.release_url = Some(" https://example.com/release ".to_string());
        assert_eq!(
            manifest.release_url().as_deref(),
            Some("https://example.com/release")
        );
    }

    #[test]
    fn release_notes_prefer_the_line_list_and_drop_blank_lines() {
        let mut manifest = UpdateManifest::default();
        assert!(manifest.note_lines().is_empty());
        manifest.notes = Some("  first \n\n second\n".to_string());
        assert_eq!(manifest.note_lines(), ["first", "second"]);
        manifest.notes_lines = Some(vec!["a".to_string(), "b".to_string()]);
        assert_eq!(manifest.note_lines(), ["a", "b"]);
    }
}
