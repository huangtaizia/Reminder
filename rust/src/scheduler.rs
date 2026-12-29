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

/// Mirrors `nextWindowedCandidateAt` from the Electron scheduler, except
/// that the candidate is always strictly after `now_ms` (the Electron
/// version returns `now_ms` itself when it is exactly on the grid, which
/// then re-arms the same slot 1 ms later).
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
            // Next grid slot strictly after `now`. Landing exactly on a slot
            // counts that slot as reached, so firing on time never re-arms
            // the same slot 1 ms later.
            let step = elapsed / interval_ms + 1;
            let candidate = start_at + step * interval_ms;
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
        self.reschedule_all_at(state, now_ms());
    }

    /// `reschedule_all` at a given instant; the clock is a parameter so the
    /// schedule can be tested against fixed dates.
    fn reschedule_all_at(&mut self, state: &mut crate::model::PersistedState, now: i64) {
        self.stop_all();
        if !state.settings.master_enabled {
            return;
        }
        let reminders = state.reminders.clone();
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

    #[cfg(test)]
    pub(crate) fn next_at_of(&self, id: &str) -> Option<i64> {
        self.entries.get(id).map(|e| e.next_at)
    }
}

/// Used by the editor to compute a future `onceAt` fallback.
pub fn next_occurrence_at(hour: i64, minute: i64) -> i64 {
    next_fixed_daily_at(hour, minute, now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppSettings, PersistedState, ReminderConfig};
    use chrono::TimeZone;
    use std::path::PathBuf;

    /// Points the store at a private directory for the current test thread
    /// and removes it afterwards.
    struct Sandbox(PathBuf);

    impl Drop for Sandbox {
        fn drop(&mut self) {
            store::test_set_user_data_dir(None);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sandbox() -> Sandbox {
        let dir = std::env::temp_dir().join(format!(
            "reminder-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        store::test_set_user_data_dir(Some(dir.clone()));
        Sandbox(dir)
    }

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    /// A wall-clock time in the machine's local zone. The scheduler works in
    /// local time, so the expected values are built the same way. The dates
    /// are in January 2026, away from any daylight-saving change.
    fn local_ms(day: u32, hour: u32, minute: u32) -> i64 {
        Local
            .with_ymd_and_hms(2026, 1, day, hour, minute, 0)
            .earliest()
            .expect("valid local time")
            .timestamp_millis()
    }

    /// Thursday 15 January 2026.
    fn thu(hour: u32, minute: u32) -> i64 {
        local_ms(15, hour, minute)
    }

    /// Friday 16 January 2026.
    fn fri(hour: u32, minute: u32) -> i64 {
        local_ms(16, hour, minute)
    }

    /// Monday 19 January 2026.
    fn mon(hour: u32, minute: u32) -> i64 {
        local_ms(19, hour, minute)
    }

    fn reminder(id: &str, schedule: ReminderSchedule) -> Reminder {
        Reminder {
            id: id.to_string(),
            created_at: 0,
            enabled: true,
            schedule,
            config: ReminderConfig {
                icon: "bolt".to_string(),
                color: "#7c5cff".to_string(),
                message: format!("test {id}"),
                display_ms: 60_000,
            },
        }
    }

    fn interval(interval_ms: i64) -> ReminderSchedule {
        ReminderSchedule::Interval { interval_ms }
    }

    fn daily(hour: i64, minute: i64) -> ReminderSchedule {
        ReminderSchedule::FixedDaily {
            hour,
            minute,
            repeat: Some(FixedRepeat::Daily),
            once_at: None,
        }
    }

    fn once(hour: i64, minute: i64, once_at: Option<i64>) -> ReminderSchedule {
        ReminderSchedule::FixedDaily {
            hour,
            minute,
            repeat: Some(FixedRepeat::Once),
            once_at,
        }
    }

    /// Every day, 09:00–17:00.
    fn windowed(interval_ms: i64, weekdays: &[i64]) -> ReminderSchedule {
        ReminderSchedule::WindowedInterval {
            interval_ms,
            start_hour: 9,
            start_minute: 0,
            end_hour: 17,
            end_minute: 0,
            weekdays: weekdays.to_vec(),
            repeat: true,
            once_at: None,
        }
    }

    const EVERY_DAY: &[i64] = &[0, 1, 2, 3, 4, 5, 6];

    /// Writes `reminders` (master switch on) to the sandbox and schedules
    /// them as of `now`.
    fn scheduled_at(now: i64, reminders: Vec<Reminder>) -> (PersistedState, Scheduler) {
        let mut state = PersistedState {
            version: 1,
            settings: AppSettings {
                master_enabled: true,
                ..AppSettings::default()
            },
            reminders,
        };
        store::write_state(&state);
        let mut scheduler = Scheduler::new();
        scheduler.reschedule_all_at(&mut state, now);
        (state, scheduler)
    }

    /// Same, on Thursday at 10:30 (inside the window of `windowed`).
    fn scheduled(reminders: Vec<Reminder>) -> (PersistedState, Scheduler) {
        scheduled_at(thu(10, 30), reminders)
    }

    fn ids_of(triggered: &[Reminder]) -> Vec<&str> {
        triggered.iter().map(|r| r.id.as_str()).collect()
    }

    fn reminder_of<'a>(state: &'a PersistedState, id: &str) -> &'a Reminder {
        state
            .reminders
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("{id} missing from state"))
    }

    /// 09:00–17:00 on workdays, a single shot at `once_at` (filled in by the
    /// scheduler when `None`).
    fn windowed_once(interval_ms: i64, once_at: Option<i64>) -> ReminderSchedule {
        ReminderSchedule::WindowedInterval {
            interval_ms,
            start_hour: 9,
            start_minute: 0,
            end_hour: 17,
            end_minute: 0,
            weekdays: vec![1, 2, 3, 4, 5],
            repeat: false,
            once_at,
        }
    }

    // ── interval ──

    #[test]
    fn interval_reminder_fires_after_the_interval_and_rearms() {
        let _s = sandbox();
        let now = thu(12, 0);
        let (mut state, mut scheduler) = scheduled_at(now, vec![reminder("i", interval(90 * MIN))]);

        let at = scheduler.next_at_of("i").unwrap();
        assert_eq!(at, now + 90 * MIN);

        assert!(scheduler.tick(&mut state, at - 1).is_empty());
        assert_eq!(ids_of(&scheduler.tick(&mut state, at)), ["i"]);
        assert_eq!(scheduler.next_at_of("i"), Some(at + 90 * MIN));
        assert!(reminder_of(&state, "i").enabled);
    }

    #[test]
    fn interval_below_one_minute_is_raised_to_one_minute() {
        let _s = sandbox();
        let now = thu(12, 0);
        let (_state, scheduler) = scheduled_at(
            now,
            vec![
                reminder("fast", interval(1_000)),
                reminder("zero", interval(0)),
                reminder("negative", interval(-5)),
            ],
        );

        for id in ["fast", "zero", "negative"] {
            assert_eq!(scheduler.next_at_of(id), Some(now + MIN), "{id}");
        }
    }

    // ── fixed time ──

    #[test]
    fn daily_reminder_fires_at_the_next_occurrence_then_the_following_day() {
        let _s = sandbox();
        let (mut state, mut scheduler) = scheduled_at(thu(8, 0), vec![reminder("d", daily(9, 0))]);
        assert_eq!(scheduler.next_at_of("d"), Some(thu(9, 0)));

        assert_eq!(ids_of(&scheduler.tick(&mut state, thu(9, 0))), ["d"]);
        assert_eq!(scheduler.next_at_of("d"), Some(fri(9, 0)));
        assert!(reminder_of(&state, "d").enabled);

        // Scheduled later in the day: the next occurrence is tomorrow.
        let (_state, scheduler) = scheduled_at(thu(12, 0), vec![reminder("d", daily(9, 0))]);
        assert_eq!(scheduler.next_at_of("d"), Some(fri(9, 0)));
    }

    #[test]
    fn once_reminder_fires_at_its_saved_time_and_disables_itself() {
        let _s = sandbox();
        let at = fri(10, 30);
        let (mut state, mut scheduler) =
            scheduled(vec![reminder("o", once(10, 30, Some(at)))]);

        assert_eq!(scheduler.next_at_of("o"), Some(at));
        assert_eq!(reminder_of(&state, "o").schedule, once(10, 30, Some(at)));

        assert_eq!(ids_of(&scheduler.tick(&mut state, at)), ["o"]);
        assert_eq!(scheduler.next_due_ms(), None);
        let saved = reminder_of(&state, "o");
        assert!(!saved.enabled, "a fired one-shot reminder is switched off");
        assert_eq!(saved.schedule, once(10, 30, Some(at)));
        // The switch-off is on disk, not only in memory.
        assert!(!reminder_of(&store::read_state(), "o").enabled);
    }

    #[test]
    fn once_reminder_whose_time_has_passed_moves_to_the_next_occurrence() {
        let _s = sandbox();
        let (state, scheduler) =
            scheduled(vec![reminder("o", once(9, 0, Some(thu(9, 0))))]);

        assert_eq!(scheduler.next_at_of("o"), Some(fri(9, 0)));
        assert_eq!(reminder_of(&state, "o").schedule, once(9, 0, Some(fri(9, 0))));
        // The new time replaces the stale one in the file.
        assert_eq!(
            reminder_of(&store::read_state(), "o").schedule,
            once(9, 0, Some(fri(9, 0)))
        );
        assert!(reminder_of(&state, "o").enabled);
    }

    #[test]
    fn once_reminder_without_a_time_gets_the_next_occurrence() {
        let _s = sandbox();
        let (state, scheduler) = scheduled(vec![reminder("o", once(9, 0, None))]);

        assert_eq!(scheduler.next_at_of("o"), Some(fri(9, 0)));
        assert_eq!(
            reminder_of(&state, "o").schedule,
            once(9, 0, Some(fri(9, 0)))
        );
    }

    // ── windowed interval ──

    #[test]
    fn windowed_reminder_snaps_to_the_interval_grid() {
        let _s = sandbox();
        let (_state, scheduler) = scheduled(vec![reminder("w", windowed(HOUR, EVERY_DAY))]);

        // 10:30 with a 60-minute grid from 09:00: the next slot is 11:00.
        assert_eq!(scheduler.next_at_of("w"), Some(thu(11, 0)));
    }

    #[test]
    fn windowed_reminder_waits_for_the_window_to_open() {
        let _s = sandbox();
        let (mut state, mut scheduler) =
            scheduled_at(thu(7, 0), vec![reminder("w", windowed(HOUR, EVERY_DAY))]);

        assert_eq!(scheduler.next_at_of("w"), Some(thu(9, 0)));
        // Fires when the window opens, then keeps the grid.
        assert_eq!(ids_of(&scheduler.tick(&mut state, thu(9, 0))), ["w"]);
        assert_eq!(scheduler.next_at_of("w"), Some(thu(10, 0)));
    }

    #[test]
    fn windowed_reminder_after_the_window_waits_for_the_next_day() {
        let _s = sandbox();
        let (mut state, mut scheduler) =
            scheduled_at(thu(18, 0), vec![reminder("w", windowed(HOUR, EVERY_DAY))]);

        assert_eq!(scheduler.next_at_of("w"), Some(fri(9, 0)));
        assert!(scheduler.tick(&mut state, thu(23, 59)).is_empty());
    }

    #[test]
    fn windowed_reminder_fires_only_on_the_selected_weekdays() {
        let _s = sandbox();
        let (_state, scheduler) = scheduled(vec![
            reminder("monday", windowed(HOUR, &[1])),
            reminder("friday", windowed(HOUR, &[5])),
            reminder("today", windowed(HOUR, &[4])),
        ]);

        assert_eq!(scheduler.next_at_of("monday"), Some(mon(9, 0)));
        assert_eq!(scheduler.next_at_of("friday"), Some(fri(9, 0)));
        assert_eq!(scheduler.next_at_of("today"), Some(thu(11, 0)));
    }

    #[test]
    fn windowed_reminder_with_no_usable_window_is_never_scheduled() {
        let _s = sandbox();
        let (_state, scheduler) = scheduled(vec![
            reminder("no-days", windowed(HOUR, &[])),
            reminder("bad-days", windowed(HOUR, &[7, -1])),
            reminder(
                "empty-window",
                ReminderSchedule::WindowedInterval {
                    interval_ms: HOUR,
                    start_hour: 9,
                    start_minute: 0,
                    end_hour: 9,
                    end_minute: 0,
                    weekdays: vec![1, 2, 3],
                    repeat: true,
                    once_at: None,
                },
            ),
        ]);

        for id in ["no-days", "bad-days", "empty-window"] {
            assert_eq!(scheduler.next_at_of(id), None, "{id}");
        }
        assert_eq!(scheduler.next_due_ms(), None);
    }

    #[test]
    fn windowed_reminder_firing_on_a_grid_point_is_not_repeated() {
        let _s = sandbox();
        // Scheduled at 10:30: the slot is 11:00.
        let (mut state, mut scheduler) =
            scheduled(vec![reminder("w", windowed(HOUR, EVERY_DAY))]);
        let slot = scheduler.next_at_of("w").unwrap();
        assert_eq!(slot, thu(11, 0));

        // A tick exactly on the slot fires once and re-arms the next slot,
        // not the same slot one millisecond later.
        assert_eq!(ids_of(&scheduler.tick(&mut state, slot)), ["w"]);
        assert_eq!(scheduler.next_at_of("w"), Some(thu(12, 0)));
        assert!(scheduler.tick(&mut state, slot + 1).is_empty());
        assert!(scheduler.tick(&mut state, thu(11, 59)).is_empty());

        // Scheduled exactly on a slot: the first fire is the next slot.
        let (_state, scheduler) = scheduled_at(thu(11, 0), vec![reminder("w", windowed(HOUR, EVERY_DAY))]);
        assert_eq!(scheduler.next_at_of("w"), Some(thu(12, 0)));
    }

    #[test]
    fn windowed_reminder_never_fires_at_the_window_end() {
        let _s = sandbox();
        // The 17:00 grid point is the end of the window, not a slot: the
        // last slot of the day is 16:00.
        let last_slot = |at| scheduled_at(at, vec![reminder("w", windowed(HOUR, EVERY_DAY))]).1.next_at_of("w");
        assert_eq!(last_slot(thu(15, 30)), Some(thu(16, 0)));
        assert_eq!(last_slot(thu(16, 0)), Some(fri(9, 0)));
        assert_eq!(last_slot(thu(16, 30)), Some(fri(9, 0)));
    }

    #[test]
    fn windowed_once_reminder_fires_at_the_next_slot_then_disables_itself() {
        let _s = sandbox();
        let (mut state, mut scheduler) =
            scheduled(vec![reminder("w", windowed_once(30 * MIN, None))]);

        // Thursday 10:30 with a 30-minute grid: the slot is 11:00, which the
        // scheduler saves as the one-shot time.
        assert_eq!(scheduler.next_at_of("w"), Some(thu(11, 0)));
        assert_eq!(
            reminder_of(&state, "w").schedule,
            windowed_once(30 * MIN, Some(thu(11, 0)))
        );

        assert_eq!(ids_of(&scheduler.tick(&mut state, thu(11, 0))), ["w"]);
        assert_eq!(scheduler.next_due_ms(), None);
        assert!(!reminder_of(&state, "w").enabled);
    }

    // ── switches and ordering ──

    #[test]
    fn master_switch_off_or_a_disabled_reminder_schedules_nothing() {
        let _s = sandbox();
        let now = thu(12, 0);
        let mut state = PersistedState {
            version: 1,
            settings: AppSettings::default(), // master_enabled: false
            reminders: vec![reminder("i", interval(MIN))],
        };
        store::write_state(&state);
        let mut scheduler = Scheduler::new();
        scheduler.reschedule_all_at(&mut state, now);
        assert_eq!(scheduler.next_due_ms(), None);
        assert!(scheduler.tick(&mut state, now + HOUR).is_empty());

        let mut off = reminder("off", interval(MIN));
        off.enabled = false;
        let (_state, scheduler) = scheduled(vec![reminder("on", interval(MIN)), off]);
        assert_eq!(scheduler.next_at_of("off"), None);
        assert_eq!(scheduler.next_due_ms(), scheduler.next_at_of("on"));
    }

    #[test]
    fn due_reminders_fire_in_schedule_order_and_only_when_due() {
        let _s = sandbox();
        let now = thu(10, 30);
        let (mut state, mut scheduler) = scheduled_at(
            now,
            vec![
                reminder("late", interval(90 * MIN)),
                reminder("early", interval(MIN)),
                reminder("daily", daily(9, 0)),
            ],
        );
        let early = scheduler.next_at_of("early").unwrap();
        let late = scheduler.next_at_of("late").unwrap();
        assert_eq!(scheduler.next_due_ms(), Some(early));
        assert!(early < late);

        // Nothing is due before the first deadline.
        assert!(scheduler.tick(&mut state, early - 1).is_empty());
        // Both are due by the later one; the earlier one is listed first.
        assert_eq!(ids_of(&scheduler.tick(&mut state, late)), ["early", "late"]);
        assert_eq!(scheduler.next_at_of("early"), Some(late + MIN));
        // The daily reminder stays armed for tomorrow.
        assert_eq!(scheduler.next_at_of("daily"), Some(fri(9, 0)));
    }
}

