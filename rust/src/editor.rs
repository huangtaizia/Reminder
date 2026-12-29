use crate::model::{FixedRepeat, Reminder, ReminderConfig, ReminderInput, ReminderSchedule};
use crate::scheduler::now_ms;
use chrono::{Datelike, Local, NaiveDate, TimeZone};

pub const DEFAULT_MESSAGE: &str = "Thông điệp nhắc nhở";
pub const COLOR: &str = "#3b9eff";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepeatMode {
    Repeat,
    Once,
}

pub fn date_input_value_now() -> String {
    let now = Local::now();
    format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day())
}

pub fn date_input_value_from_ms(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(dt) => format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
        None => date_input_value_now(),
    }
}

pub fn at_date_and_time(date_value: &str, hour: i64, minute: i64) -> Option<i64> {
    let trimmed = date_value.trim();
    let date = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()?;
    let h = hour.clamp(0, 23) as u32;
    let m = minute.clamp(0, 59) as u32;
    let naive = date.and_hms_opt(h, m, 0)?;
    naive.and_local_timezone(Local).earliest().map(|d| d.timestamp_millis())
}

#[derive(Clone, Debug)]
pub struct EditorForm {
    pub message: String,
    pub icon_id: String,
    pub interval_min: i64,
    pub display_min: i64,
    pub start_hour: i64,
    pub start_minute: i64,
    pub end_hour: i64,
    pub end_minute: i64,
    pub weekdays: Vec<i64>,
    pub repeat_mode: RepeatMode,
    pub once_date: String,
    pub dropdown_open: bool,
}

impl EditorForm {
    pub fn new() -> Self {
        Self {
            message: String::new(),
            icon_id: crate::icons::ICONS[0].id.to_string(),
            interval_min: 30,
            display_min: 1,
            start_hour: 9,
            start_minute: 0,
            end_hour: 18,
            end_minute: 0,
            weekdays: vec![1, 2, 3, 4, 5],
            repeat_mode: RepeatMode::Repeat,
            once_date: date_input_value_now(),
            dropdown_open: false,
        }
    }

    pub fn from_reminder(initial: &Reminder) -> Self {
        let mut f = Self::new();
        f.message = initial.config.message.clone();
        let icon_val = initial.config.icon.as_str();
        let matched = crate::icons::ICONS
            .iter()
            .find(|i| i.id == icon_val)
            .map(|i| i.id)
            .or_else(|| crate::icons::resolve_icon_id(icon_val));
        f.icon_id = matched.unwrap_or(crate::icons::ICONS[0].id).to_string();
        f.display_min = (initial.config.display_ms / 60_000).max(1);

        match &initial.schedule {
            ReminderSchedule::Interval { interval_ms } => {
                f.interval_min = (interval_ms / 60_000).max(1);
                f.repeat_mode = RepeatMode::Repeat;
            }
            ReminderSchedule::WindowedInterval {
                interval_ms,
                start_hour,
                start_minute,
                end_hour,
                end_minute,
                weekdays,
                repeat,
                ..
            } => {
                f.interval_min = (interval_ms / 60_000).max(1);
                f.start_hour = (*start_hour).clamp(0, 23);
                f.start_minute = (*start_minute).clamp(0, 59);
                f.end_hour = (*end_hour).clamp(0, 23);
                f.end_minute = (*end_minute).clamp(0, 59);
                f.weekdays = weekdays.iter().copied().filter(|d| (0..=6).contains(d)).collect();
                f.repeat_mode = if *repeat { RepeatMode::Repeat } else { RepeatMode::Once };
            }
            ReminderSchedule::FixedDaily {
                hour,
                minute,
                repeat,
                once_at,
            } => {
                f.start_hour = (*hour).clamp(0, 23);
                f.start_minute = (*minute).clamp(0, 59);
                f.end_hour = (*hour + 1).min(23);
                f.end_minute = *minute;
                f.repeat_mode = if matches!(repeat, Some(FixedRepeat::Once)) {
                    RepeatMode::Once
                } else {
                    RepeatMode::Repeat
                };
                if matches!(repeat, Some(FixedRepeat::Once)) {
                    if let Some(at) = once_at {
                        f.once_date = date_input_value_from_ms(*at);
                    } else {
                        f.once_date = date_input_value_now();
                    }
                } else {
                    f.once_date = date_input_value_now();
                }
            }
        }
        f
    }

    pub fn start_total(&self) -> i64 {
        self.start_hour * 60 + self.start_minute
    }

    pub fn end_total(&self) -> i64 {
        self.end_hour * 60 + self.end_minute
    }

    pub fn time_range_error(&self) -> Option<String> {
        if self.start_total() >= self.end_total() {
            Some("Thời gian kết thúc phải lớn hơn thời gian bắt đầu.".to_string())
        } else {
            None
        }
    }

    pub fn weekdays_error(&self) -> Option<String> {
        if self.weekdays.is_empty() {
            Some("Vui lòng chọn ít nhất một thứ trong tuần.".to_string())
        } else {
            None
        }
    }

    pub fn once_at_ms(&self) -> Option<i64> {
        at_date_and_time(&self.once_date, self.start_hour, self.start_minute)
    }

    pub fn once_date_error(&self) -> Option<String> {
        if self.repeat_mode != RepeatMode::Once {
            return None;
        }
        match self.once_at_ms() {
            Some(at) if at > now_ms() => None,
            _ => Some("Thời điểm chạy 1 lần phải ở tương lai.".to_string()),
        }
    }

    pub fn can_save(&self) -> bool {
        if self.repeat_mode == RepeatMode::Once {
            self.once_date_error().is_none()
        } else {
            self.time_range_error().is_none() && self.weekdays_error().is_none()
        }
    }

    pub fn toggle_weekday(&mut self, day: i64) {
        if let Some(pos) = self.weekdays.iter().position(|d| *d == day) {
            self.weekdays.remove(pos);
        } else {
            self.weekdays.push(day);
            self.weekdays.sort_unstable();
        }
    }

    pub fn set_once_date_today(&mut self) {
        self.once_date = date_input_value_now();
    }

    pub fn display_ms(&self) -> i64 {
        self.display_min.clamp(1, 24 * 60) * 60_000
    }

    pub fn message_or_default(&self) -> String {
        let trimmed = self.message.trim();
        if trimmed.is_empty() {
            DEFAULT_MESSAGE.to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn preview_config(&self) -> ReminderConfig {
        ReminderConfig {
            icon: self.icon_id.clone(),
            color: COLOR.to_string(),
            message: self.message_or_default(),
            display_ms: self.display_ms(),
        }
    }

    pub fn build_input(&self, initial: Option<&Reminder>) -> ReminderInput {
        let schedule = if self.repeat_mode == RepeatMode::Once {
            let h = self.start_hour.clamp(0, 23);
            let m = self.start_minute.clamp(0, 59);
            ReminderSchedule::FixedDaily {
                hour: h,
                minute: m,
                repeat: Some(FixedRepeat::Once),
                once_at: Some(self.once_at_ms().unwrap_or_else(|| crate::scheduler::next_occurrence_at(h, m))),
            }
        } else {
            ReminderSchedule::WindowedInterval {
                interval_ms: self.interval_min.max(1) * 60_000,
                start_hour: self.start_hour.clamp(0, 23),
                start_minute: self.start_minute.clamp(0, 59),
                end_hour: self.end_hour.clamp(0, 23),
                end_minute: self.end_minute.clamp(0, 59),
                weekdays: self.weekdays.clone(),
                repeat: true,
                once_at: None,
            }
        };

        ReminderInput {
            id: initial.map(|r| r.id.clone()),
            created_at: initial.map(|r| r.created_at),
            enabled: Some(initial.map(|r| r.enabled).unwrap_or(true)),
            schedule,
            config: ReminderConfig {
                icon: self.icon_id.clone(),
                color: COLOR.to_string(),
                message: self.message_or_default(),
                display_ms: self.display_ms(),
            },
        }
    }
}
