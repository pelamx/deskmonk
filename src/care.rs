//! What deskMonk keeps between runs besides the plan: the space it freed in total, focus minutes and battery health
//! per day, and the background care settings (weekly cache cleaning, disk-full warning, eye-rest reminders).

use crate::plan::{date, now, today};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

pub const WEEK: u64 = 7 * 86400;
/// The disk-full warning repeats at most this often.
pub const ALERT_EVERY: u64 = 86400;
/// The eye-rest reminder (the 20-20-20 rule: every 20 minutes, look 20 feet away for 20 seconds).
pub const EYE_REST_EVERY: u64 = 20 * 60;

/// File format: one `key=value` per line, unknown keys ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct Care {
    pub weekly_clean: bool,
    pub low_disk_alert: bool,
    pub eye_rest: bool,
    /// When the weekly cleaning last ran (unix seconds).
    pub last_weekly: u64,
    pub last_low_alert: u64,
    /// Everything deskMonk has freed on this computer.
    pub freed_total: u64,
}

impl Default for Care {
    fn default() -> Self {
        Self { weekly_clean: false, low_disk_alert: true, eye_rest: false, last_weekly: 0, last_low_alert: 0, freed_total: 0 }
    }
}

fn path(name: &str) -> Option<PathBuf> {
    Some(crate::config_dir()?.join(name))
}

impl Care {
    pub fn load() -> Self {
        Self::parse(&path("care").and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default())
    }

    fn parse(text: &str) -> Self {
        let mut care = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let (flag, n) = (value == "1", value.parse().unwrap_or(0));
            match key {
                "weekly_clean" => care.weekly_clean = flag,
                "low_disk_alert" => care.low_disk_alert = flag,
                "eye_rest" => care.eye_rest = flag,
                "last_weekly" => care.last_weekly = n,
                "last_low_alert" => care.last_low_alert = n,
                "freed_total" => care.freed_total = n,
                _ => {}
            }
        }
        care
    }

    fn text(&self) -> String {
        let b = |v: bool| if v { "1" } else { "0" };
        format!(
            "weekly_clean={}\nlow_disk_alert={}\neye_rest={}\nlast_weekly={}\nlast_low_alert={}\nfreed_total={}\n",
            b(self.weekly_clean), b(self.low_disk_alert), b(self.eye_rest), self.last_weekly, self.last_low_alert, self.freed_total
        )
    }

    pub fn save(&self) {
        let Some(p) = path("care") else { return };
        let _ = fs::create_dir_all(p.parent().unwrap());
        let _ = fs::write(p, self.text());
    }

    pub fn add_freed(&mut self, bytes: u64) {
        self.freed_total += bytes;
        self.save();
    }

    pub fn weekly_due(&self, now: u64) -> bool {
        self.weekly_clean && now >= self.last_weekly + WEEK
    }

    /// Less than a tenth of the disk free, and no warning in the last day.
    pub fn low_disk_due(&self, free: u64, total: u64, now: u64) -> bool {
        self.low_disk_alert && total > 0 && free.saturating_mul(10) < total && now >= self.last_low_alert + ALERT_EVERY
    }
}

/// A per-day log: "YYYY-MM-DD value" lines, one per day.
fn read_log(name: &str) -> Vec<(String, u64)> {
    let text = path(name).and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once(' ')).filter_map(|(d, v)| Some((d.to_string(), v.parse().ok()?))).collect()
}

/// Adds `value` to the day's entry (`sum`) or replaces it.
fn write_log(name: &str, day: String, value: u64, sum: bool) {
    let Some(p) = path(name) else { return };
    let mut log = read_log(name);
    match log.iter_mut().find(|(d, _)| *d == day) {
        Some(entry) if sum => entry.1 += value,
        Some(entry) => entry.1 = value,
        None => log.push((day, value)),
    }
    let _ = fs::create_dir_all(p.parent().unwrap());
    let _ = fs::write(p, log.iter().map(|(d, v)| format!("{d} {v}\n")).collect::<String>());
}

pub fn record_focus(minutes: u64) {
    write_log("focus", today(), minutes, true);
}

#[derive(Debug, PartialEq)]
pub struct FocusStats {
    pub today: u64,
    /// Days in a row with focus, ending today (or yesterday, while today has none yet).
    pub streak: u32,
    pub total: u64,
}

pub fn focus_stats() -> FocusStats {
    stats_of(&read_log("focus"), now())
}

fn stats_of(log: &[(String, u64)], now: u64) -> FocusStats {
    let days: HashSet<&str> = log.iter().filter(|(_, m)| *m > 0).map(|(d, _)| d.as_str()).collect();
    let today = date(now);
    let start = if days.contains(today.as_str()) { 0 } else { 1 };
    let streak = (start..).take_while(|k| days.contains(date(now - k * 86400).as_str())).count() as u32;
    FocusStats { today: log.iter().filter(|(d, _)| *d == today).map(|(_, m)| m).sum(), streak, total: log.iter().map(|(_, m)| m).sum() }
}

/// Today's battery health in percent of its design capacity.
pub fn record_battery(health: u64) {
    write_log("battery", today(), health, false);
}

/// Battery health per day, oldest first.
pub fn battery_history() -> Vec<(String, u64)> {
    let mut log = read_log("battery");
    log.sort();
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_alerts() {
        let care = Care { weekly_clean: true, low_disk_alert: false, eye_rest: true, last_weekly: 5, last_low_alert: 6, freed_total: 7 };
        assert_eq!(Care::parse(&care.text()), care);
        assert_eq!(Care::parse(""), Care::default());
        assert!(Care::default().low_disk_alert, "the disk warning is on by default");
        let on = Care { low_disk_alert: true, weekly_clean: true, ..Care::default() };
        assert!(on.low_disk_due(9, 100, ALERT_EVERY) && !on.low_disk_due(10, 100, ALERT_EVERY));
        assert!(!Care { last_low_alert: 1, ..on.clone() }.low_disk_due(1, 100, ALERT_EVERY), "once a day at most");
        assert!(on.weekly_due(WEEK) && !Care { last_weekly: 1, ..on }.weekly_due(WEEK));
    }

    #[test]
    fn focus_streaks() {
        let now = 1_800_000_000; // a fixed day, local time
        let day = |k: u64| date(now - k * 86400);
        let log = vec![(day(3), 25), (day(2), 50), (day(1), 25), (day(5), 10)];
        assert_eq!(stats_of(&log, now), FocusStats { today: 0, streak: 3, total: 110 }, "today has none yet: the streak still counts");
        let mut log = log;
        log.push((day(0), 25));
        assert_eq!(stats_of(&log, now).streak, 4);
        assert_eq!(stats_of(&[(day(2), 25)], now).streak, 0, "a gap ends it");
    }
}
