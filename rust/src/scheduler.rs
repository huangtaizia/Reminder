use crate::model::{FixedRepeat, Reminder, ReminderSchedule};
use crate::store;
use chrono::{Datelike, Duration, Local, TimeZone};
use std::collections::HashMap;

const ONE_SHOT_GRACE_MS: i64 = 30_000;
const MIN_DELAY_MS: i64 = 60_000;
const MAX_DELAY_MS: i64 = 24 * 60 * 60_000;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn clamp_ms(ms: i64) -> i64 {
    ms.clamp(MIN_DELAY_MS, MAX_DELAY_MS)
}

fn local_at(ms: i64) -> chrono::DateTime<Local> {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Local::now)
}

fn local_midnight_ms(date: chrono::NaiveDate) -> Option<i64> {
    let dt = date.and_hms_opt(0, 0, 0)?;
    dt.and_local_timezone(Local)
        .earliest()
        .map(|d| d.timestamp_millis())
}

/// Absolute timestamp (epoch ms) of the next `hour:minute` strictly after `now_ms`.
fn next_fixed_daily_at(hour: i64, minute: i64, now_ms: i64) -> i64 {
    let h = hour.clamp(0, 23) as u32;
    let m = minute.clamp(0, 59) as u32;
    let now = local_at(now_ms);
    let today = now.date_naive();
    let make = |date: chrono::NaiveDate| -> Option<i64> {
        let dt = date.and_hms_opt(h, m, 0)?;
        dt.and_local_timezone(Local)
            .earliest()
            .map(|d| d.timestamp_millis())
    };
    if let Some(t) = make(today) {
        if t > now_ms {
            return t;
        }
    }
    let tomorrow = today + Duration::days(1);
    make(tomorrow).unwrap_or(now_ms + MAX_DELAY_MS)
}

fn normalize_weekdays(days: &[i64]) -> Vec<i64> {
    let mut v: Vec<i64> = days
        .iter()
        .copied()
        .filter(|d| (0..=6).contains(d))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

fn parse_time_to_minute(hour: i64, minute: i64) -> i64 {
    hour.clamp(0, 23) * 60 + minute.clamp(0, 59)
}

/// Mirrors `nextWindowedCandidateAt` from the Electron scheduler.
fn next_windowed_candidate_at(
    interval_ms: i64,
    start_hour: i64,
    start_minute: i64,
    end_hour: i64,
    end_minute: i64,
    weekdays: &[i64],
    now_ms: i64,
) -> Option<i64> {
    let weekdays = normalize_weekdays(weekdays);
    if weekdays.is_empty() {
        return None;
    }
    let start_minute = parse_time_to_minute(start_hour, start_minute);
    let end_minute = parse_time_to_minute(end_hour, end_minute);
    if start_minute >= end_minute {
        return None;
    }
    let interval_ms = clamp_ms(interval_ms);
    let now = local_at(now_ms);
    let today = now.date_naive();

    for offset in 0..14i64 {
        let date = today + Duration::days(offset);
        let day = date.weekday().num_days_from_sunday() as i64;
        if !weekdays.contains(&day) {
            continue;
        }
        let base = local_midnight_ms(date)?;
        let start_at = base + start_minute * 60_000;
        let end_at = base + end_minute * 60_000;

        if offset == 0 {
            if now_ms < start_at {
                return Some(start_at);
            }
            if now_ms >= end_at {
                continue;
            }
            let elapsed = now_ms - start_at;
            let step = (elapsed + interval_ms - 1) / interval_ms;
            let candidate = start_at + step.max(0) * interval_ms;
            if candidate < end_at {
                return Some(candidate);
            }
            continue;
        }
        return Some(start_at);
    }
    None
}

fn next_candidate_for_schedule(schedule: &ReminderSchedule, now_ms: i64) -> Option<i64> {
    match schedule {
        ReminderSchedule::WindowedInterval {
            interval_ms,
            start_hour,
            start_minute,
            end_hour,
            end_minute,
            weekdays,
            ..
        } => next_windowed_candidate_at(
            *interval_ms,
            *start_hour,
            *start_minute,
            *end_hour,
            *end_minute,
            weekdays,
            now_ms,
        ),
        _ => None,
    }
}

/// Absolute timestamp when the reminder should next fire, or `None` if it should not be scheduled.
fn compute_next_at(reminder: &Reminder, now_ms: i64) -> Option<i64> {
    match &reminder.schedule {
        ReminderSchedule::Interval { interval_ms } => {
            let ms = if *interval_ms <= 0 {
                MIN_DELAY_MS
            } else {
                clamp_ms(*interval_ms)
            };
            Some(now_ms + ms)
        }
        ReminderSchedule::FixedDaily {
            hour,
            minute,
            repeat,
            once_at,
        } => {
            if matches!(repeat, Some(FixedRepeat::Once)) {
                if let Some(at) = once_at {
                    let ms = *at - now_ms;
                    if ms <= 0 {
                        return if ms >= -ONE_SHOT_GRACE_MS {
                            Some(now_ms + 1)
                        } else {
                            None
                        };
                    }
                    return Some(*at);
                }
                let target = next_fixed_daily_at(*hour, *minute, now_ms);
                return Some(now_ms + clamp_ms(target - now_ms));
            }
            let target = next_fixed_daily_at(*hour, *minute, now_ms);
            Some(now_ms + clamp_ms(target - now_ms))
        }
        ReminderSchedule::WindowedInterval {
            interval_ms,
            start_hour,
            start_minute,
            end_hour,
            end_minute,
            weekdays,
            repeat,
            once_at,
        } => {
            if !*repeat {
                if let Some(at) = once_at {
                    let ms = *at - now_ms;
                    if ms <= 0 {
                        return if ms >= -ONE_SHOT_GRACE_MS {
                            Some(now_ms + 1)
                        } else {
                            None
                        };
                    }
                    return Some(*at);
                }
                let fallback = next_windowed_candidate_at(
                    *interval_ms,
                    *start_hour,
                    *start_minute,
                    *end_hour,
                    *end_minute,
                    weekdays,
                    now_ms,
                )?;
                return Some(now_ms + (fallback - now_ms).max(1));
            }
            let next = next_windowed_candidate_at(
                *interval_ms,
                *start_hour,
                *start_minute,
                *end_hour,
                *end_minute,
                weekdays,
                now_ms,
            )?;
            Some(now_ms + (next - now_ms).max(1))
        }
    }
}

fn set_once_at(reminder: &mut Reminder, next_at: i64) {
    match &mut reminder.schedule {
        ReminderSchedule::FixedDaily { once_at, .. } => *once_at = Some(next_at),
        ReminderSchedule::WindowedInterval { once_at, .. } => *once_at = Some(next_at),
        _ => {}
    }
}

fn get_once_at(reminder: &Reminder) -> Option<i64> {
    match &reminder.schedule {
        ReminderSchedule::FixedDaily { once_at, .. } => *once_at,
        ReminderSchedule::WindowedInterval { once_at, .. } => *once_at,
        _ => None,
    }
}

struct Entry {
    reminder: Reminder,
    next_at: i64,
}

pub struct Scheduler {
    entries: HashMap<String, Entry>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn stop_all(&mut self) {
        self.entries.clear();
    }

    pub fn reschedule_all(&mut self, state: &mut crate::model::PersistedState) {
        self.stop_all();
        if !state.settings.master_enabled {
            return;
        }
        let reminders = state.reminders.clone();
        let now = now_ms();
        for r in reminders {
            self.schedule_one(r, state, now);
        }
    }

    fn schedule_one(
        &mut self,
        mut reminder: Reminder,
        state: &mut crate::model::PersistedState,
        now: i64,
    ) {
        if reminder.enabled == false {
            return;
        }

        let mut effective = reminder.clone();

        if effective.is_one_shot() {
            let next_at = if effective.is_fixed_once() {
                let persisted = get_once_at(&effective);
                if let Some(at) = persisted {
                    if at > now {
                        Some(at)
                    } else if let ReminderSchedule::FixedDaily { hour, minute, .. } =
                        &effective.schedule
                    {
                        Some(next_fixed_daily_at(*hour, *minute, now))
                    } else {
                        None
                    }
                } else if let ReminderSchedule::FixedDaily { hour, minute, .. } =
                    &effective.schedule
                {
                    Some(next_fixed_daily_at(*hour, *minute, now))
                } else {
                    None
                }
            } else {
                next_candidate_for_schedule(&effective.schedule, now)
            };

            let Some(next_at) = next_at else {
                return;
            };

            let prev = get_once_at(&effective);
            if prev != Some(next_at) {
                set_once_at(&mut effective, next_at);
                let next_state = store::upsert_reminder(&effective);
                *state = next_state;
            }
            reminder = effective.clone();
        }

        if let Some(next_at) = compute_next_at(&effective, now) {
            self.entries.insert(
                reminder.id.clone(),
                Entry {
                    reminder: effective,
                    next_at,
                },
            );
        }
    }

    /// Fire all due reminders; returns the list of triggered reminders.
    /// `state` is kept in sync with disk when one-shot reminders auto-disable.
    pub fn tick(
        &mut self,
        state: &mut crate::model::PersistedState,
        now: i64,
    ) -> Vec<Reminder> {
        let mut due: Vec<(i64, String)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.next_at <= now)
            .map(|(id, e)| (e.next_at, id.clone()))
            .collect();
        due.sort();

        let mut triggered = Vec::new();
        for (_, id) in due {
            let Some(entry) = self.entries.remove(&id) else {
                continue;
            };
            let reminder = entry.reminder;
            triggered.push(reminder.clone());

            if reminder.is_one_shot() {
                if reminder.enabled {
                    let mut disabled = reminder;
                    disabled.enabled = false;
                    let next_state = store::upsert_reminder(&disabled);
                    *state = next_state;
                }
            } else if let Some(next_at) = compute_next_at(&reminder, now) {
                self.entries.insert(
                    id,
                    Entry {
                        reminder,
                        next_at,
                    },
                );
            }
        }
        triggered
    }

    pub fn next_due_ms(&self) -> Option<i64> {
        self.entries.values().map(|e| e.next_at).min()
    }
}

/// Used by the editor to compute a future `onceAt` fallback.
pub fn next_occurrence_at(hour: i64, minute: i64) -> i64 {
    next_fixed_daily_at(hour, minute, now_ms())
}
