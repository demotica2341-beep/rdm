//! When downloads may run, and how fast, by time of day.

use chrono::{Datelike, Local, Timelike};
use serde::{Deserialize, Serialize};

use crate::rate;

const DAY: u16 = 24 * 60;
const NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const ALL_DAYS: u8 = 0x7f;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    /// Download only at these times (or at those of another `Run` rule).
    Run,
    /// Don't download at these times.
    Pause,
    /// At most this many bytes per second, all downloads together.
    Limit(u32),
}

/// One line of the schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub action: Action,
    /// Minutes after midnight. A rule that ends before it starts goes on
    /// past midnight.
    pub from: u16,
    pub to: u16,
    /// Bit 0 is Monday. A rule past midnight belongs to the day it starts.
    pub days: u8,
}

/// What the schedule says right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Now {
    pub hold: bool,
    pub limit: Option<u32>,
}

impl Rule {
    /// `day` counts from Monday = 0.
    fn active(&self, day: u8, minute: u16) -> bool {
        let on = |d: u8| self.days & (1 << d) != 0;
        if self.from < self.to {
            return on(day) && (self.from..self.to).contains(&minute);
        }
        (on(day) && minute >= self.from) || (on((day + 6) % 7) && minute < self.to)
    }

    /// Reads `23:00-07:00`, optionally followed by days: `mon-fri`,
    /// `sat,sun`, `weekdays`, `weekends`, `daily`.
    pub fn parse(action: Action, when: &str) -> Result<Self, String> {
        let mut words = when.split_whitespace();
        let span = words.next().ok_or("Give the times, e.g. 23:00-07:00")?;
        let (a, b) = span
            .split_once('-')
            .ok_or_else(|| format!("`{span}` isn't a time span. Write it like 23:00-07:00"))?;
        let (from, to) = (time(a)?, time(b)? % DAY);
        if from == DAY || from == to {
            return Err(format!("`{span}` starts and ends at the same time"));
        }
        let rest: Vec<&str> = words.collect();
        Ok(Self {
            action,
            from,
            to,
            days: days(&rest.join(","))?,
        })
    }
}

fn time(s: &str) -> Result<u16, String> {
    let bad = || format!("`{s}` isn't a time. Write it like 23:00");
    let (h, m) = s.split_once(':').unwrap_or((s, "0"));
    let (h, m): (u16, u16) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if m > 59 || h * 60 + m > DAY {
        return Err(bad());
    }
    Ok(h * 60 + m)
}

fn days(s: &str) -> Result<u8, String> {
    let s = s.to_ascii_lowercase();
    match s.as_str() {
        "" | "daily" | "every day" => return Ok(ALL_DAYS),
        "weekdays" => return Ok(0b001_1111),
        "weekends" => return Ok(0b110_0000),
        _ => {}
    }
    let day = |d: &str| {
        NAMES
            .iter()
            .position(|n| d.len() >= 3 && d.starts_with(n))
            .ok_or_else(|| format!("`{d}` isn't a day. Use mon, tue, … or weekdays, weekends"))
    };
    let mut mask = 0;
    for part in s.split(',').filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (mut d, end) = (day(a)?, day(b)?);
        loop {
            mask |= 1 << d;
            if d == end {
                break;
            }
            d = (d + 1) % 7;
        }
    }
    Ok(mask)
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.action {
            Action::Run => write!(f, "download only")?,
            Action::Pause => write!(f, "pause")?,
            Action::Limit(b) => write!(f, "at most {}/s", rate::rate_text(b))?,
        }
        let t = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
        write!(f, " {}-{}", t(self.from), t(self.to))?;
        match self.days {
            ALL_DAYS => write!(f, " every day"),
            0b001_1111 => write!(f, " on weekdays"),
            0b110_0000 => write!(f, " on weekends"),
            mask => {
                let on: Vec<&str> = (0..7)
                    .filter(|d| mask & (1 << d) != 0)
                    .map(|d| NAMES[d])
                    .collect();
                write!(f, " on {}", on.join(", "))
            }
        }
    }
}

/// What `rules` say at a given weekday (Monday = 0) and minute of the day.
fn at(rules: &[Rule], day: u8, minute: u16) -> Now {
    let active = |r: &&Rule| r.active(day, minute);
    let has_run = rules.iter().any(|r| r.action == Action::Run);
    let running = rules.iter().filter(active).any(|r| r.action == Action::Run);
    let paused = rules.iter().filter(active).any(|r| r.action == Action::Pause);
    Now {
        hold: paused || (has_run && !running),
        limit: rules
            .iter()
            .filter(active)
            .filter_map(|r| match r.action {
                Action::Limit(b) => Some(b),
                _ => None,
            })
            .min(),
    }
}

/// What `rules` say at this moment, in local time.
pub fn now(rules: &[Rule]) -> Now {
    if rules.is_empty() {
        return Now::default();
    }
    let t = Local::now();
    at(
        rules,
        t.weekday().num_days_from_monday() as u8,
        (t.hour() * 60 + t.minute()) as u16,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: u8 = 0;
    const FRI: u8 = 4;
    const SAT: u8 = 5;

    fn rule(a: Action, s: &str) -> Rule {
        Rule::parse(a, s).unwrap()
    }

    #[test]
    fn a_night_rule_belongs_to_the_day_it_starts() {
        let r = [rule(Action::Run, "23:00-07:00 mon-fri")];
        assert!(at(&r, MON, 22 * 60).hold);
        assert!(!at(&r, MON, 23 * 60).hold);
        assert!(
            !at(&r, SAT, 6 * 60 + 59).hold,
            "Friday's night runs into Saturday"
        );
        assert!(at(&r, SAT, 7 * 60).hold);
        assert!(at(&r, SAT, 23 * 60).hold);
        assert!(at(&r, MON, 60).hold, "Sunday isn't in the rule");
    }

    #[test]
    fn pauses_and_limits_combine() {
        let r = [
            rule(Action::Limit(2 << 20), "9-17 weekdays"),
            rule(Action::Limit(1 << 20), "12:00-13:00"),
            rule(Action::Pause, "18:00-24:00 fri"),
        ];
        assert_eq!(
            at(&r, MON, 10 * 60),
            Now {
                hold: false,
                limit: Some(2 << 20)
            }
        );
        assert_eq!(at(&r, MON, 12 * 60 + 30).limit, Some(1 << 20));
        assert_eq!(at(&r, SAT, 10 * 60), Now::default());
        assert!(at(&r, FRI, 23 * 60 + 59).hold);
        assert!(!at(&r, SAT, 0).hold);
        assert_eq!(at(&[], MON, 0), Now::default());
    }

    #[test]
    fn rules_read_like_they_are_typed() {
        assert_eq!(
            rule(Action::Pause, "09:00-17:00 weekdays").to_string(),
            "pause 09:00-17:00 on weekdays"
        );
        assert_eq!(
            rule(Action::Run, "23-7").to_string(),
            "download only 23:00-07:00 every day"
        );
        assert_eq!(
            rule(Action::Limit(512_000), "8:30-9 sat-mon, wed").to_string(),
            "at most 500K/s 08:30-09:00 on mon, wed, sat, sun"
        );
        for bad in ["", "9", "9-9", "25:00-3", "9:70-10", "9-10 someday", "24:00-0"] {
            assert!(Rule::parse(Action::Pause, bad).is_err(), "{bad}");
        }
    }
}
