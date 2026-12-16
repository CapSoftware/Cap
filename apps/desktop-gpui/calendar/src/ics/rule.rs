use chrono::{
    Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Weekday,
};
use rrule::{Frequency, RRule, RRuleSet, RRuleSetIter, Unvalidated};

use super::budget::Budget;
use super::time::{IcsTime, parse_one};
use crate::tz::Zone;

const RRULE_LOOP_LIMIT: u64 = 100_000;
const RRULE_MAX_YEAR: i32 = 10_000;
const MAX_TIMES_PER_DAY: usize = 96;
const YIELD_COST: u64 = 8;
const MAX_CE_DAY_9999_12_31: i64 = 3_652_059;

const KNOWN_PARTS: [&str; 13] = [
    "FREQ",
    "INTERVAL",
    "COUNT",
    "BYSECOND",
    "BYMINUTE",
    "BYHOUR",
    "BYDAY",
    "BYMONTHDAY",
    "BYYEARDAY",
    "BYWEEKNO",
    "BYMONTH",
    "BYSETPOS",
    "WKST",
];

fn as_wall(dt: NaiveDateTime) -> chrono::DateTime<rrule::Tz> {
    rrule::Tz::UTC.from_utc_datetime(&dt)
}

#[derive(Clone, Copy, Debug)]
enum YearlySpec {
    MonthDay(i8),
    NthWeekday { nth: i8, weekday: Weekday },
}

#[derive(Clone, Copy, Debug)]
enum FastRule {
    Hourly {
        interval: i64,
    },
    Daily {
        interval: i64,
        byday_mask: u8,
    },
    Weekly {
        interval: i64,
        week_start: Weekday,
        byday_mask: u8,
    },
    MonthlyDay {
        interval: i64,
        day: i8,
    },
    MonthlyNthWeekday {
        interval: i64,
        nth: i8,
        weekday: Weekday,
    },
    Yearly {
        interval: i64,
        month: u32,
        spec: YearlySpec,
    },
    Impossible,
}

#[derive(Clone, Debug)]
enum Engine {
    Fast(FastRule),
    RRule(Box<RRule>),
}

#[derive(Clone, Debug)]
pub(crate) struct Recurrence {
    engine: Engine,
    until: Option<NaiveDateTime>,
    count: Option<u32>,
    freq: Frequency,
    interval: i64,
    week_start: Weekday,
    period_cost: u64,
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn max_days_in_month(month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => 0,
    }
}

fn weekday_bit(wd: Weekday) -> u8 {
    1u8 << wd.num_days_from_monday()
}

fn weekday_bit_from_ce(ce_days: i64) -> u8 {
    1u8 << ((ce_days - 1).rem_euclid(7) as u8)
}

fn date_from_ce(ce_days: i64) -> Option<NaiveDate> {
    if !(1..=MAX_CE_DAY_9999_12_31).contains(&ce_days) {
        return None;
    }
    i32::try_from(ce_days)
        .ok()
        .and_then(NaiveDate::from_num_days_from_ce_opt)
}

fn month_day_date(year: i32, month: u32, day: i8) -> Option<NaiveDate> {
    if !(1..10_000).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let dim = days_in_month(year, month) as i32;
    let resolved = if day > 0 {
        i32::from(day)
    } else {
        dim + 1 + i32::from(day)
    };
    if !(1..=dim).contains(&resolved) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, resolved as u32)
}

fn nth_weekday_in_month(year: i32, month: u32, nth: i8, wd: Weekday) -> Option<NaiveDate> {
    if !(1..10_000).contains(&year) || !(1..=12).contains(&month) || nth == 0 {
        return None;
    }
    let dim = days_in_month(year, month) as i32;
    let target = wd.num_days_from_monday() as i32;
    let day = if nth > 0 {
        let first_wd = NaiveDate::from_ymd_opt(year, month, 1)?
            .weekday()
            .num_days_from_monday() as i32;
        let offset = (target - first_wd).rem_euclid(7);
        1 + offset + (i32::from(nth) - 1) * 7
    } else {
        let last_wd = NaiveDate::from_ymd_opt(year, month, dim as u32)?
            .weekday()
            .num_days_from_monday() as i32;
        let offset = (last_wd - target).rem_euclid(7);
        dim - offset + (i32::from(nth) + 1) * 7
    };
    if !(1..=dim).contains(&day) {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day as u32)
}

fn parse_weekday(s: &str) -> Option<Weekday> {
    match s {
        "MO" => Some(Weekday::Mon),
        "TU" => Some(Weekday::Tue),
        "WE" => Some(Weekday::Wed),
        "TH" => Some(Weekday::Thu),
        "FR" => Some(Weekday::Fri),
        "SA" => Some(Weekday::Sat),
        "SU" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_byday_item(s: &str) -> Option<(Option<i8>, Weekday)> {
    let s = s.trim();
    if s.len() < 2 {
        return None;
    }
    let (prefix, wd_str) = s.split_at(s.len() - 2);
    let wd = parse_weekday(wd_str)?;
    if prefix.is_empty() {
        return Some((None, wd));
    }
    let nth: i8 = prefix.parse().ok()?;
    if nth == 0 || !(-53..=53).contains(&nth) {
        return None;
    }
    Some((Some(nth), wd))
}

fn ym_to_year_month(total_months: i64) -> Option<(i32, u32)> {
    let year = i32::try_from(total_months.div_euclid(12)).ok()?;
    let month = u32::try_from(total_months.rem_euclid(12) + 1).ok()?;
    if !(1..10_000).contains(&year) {
        return None;
    }
    Some((year, month))
}

impl Recurrence {
    fn period_index(&self, wall: NaiveDateTime) -> i64 {
        match self.freq {
            Frequency::Yearly => i64::from(wall.year()),
            Frequency::Monthly => i64::from(wall.year()) * 12 + i64::from(wall.month0()),
            Frequency::Weekly => week_start_of(wall.date(), self.week_start)
                .num_days_from_ce()
                .div_euclid(7)
                .into(),
            Frequency::Daily => wall.date().num_days_from_ce().into(),
            _ => i64::from(wall.date().num_days_from_ce()) * 24 + i64::from(wall.time().hour()),
        }
    }

    fn period_start(&self, index: i64) -> Option<NaiveDateTime> {
        let midnight = |date: NaiveDate| date.and_time(NaiveTime::MIN);
        match self.freq {
            Frequency::Yearly => {
                NaiveDate::from_ymd_opt(i32::try_from(index).ok()?, 1, 1).map(midnight)
            }
            Frequency::Monthly => {
                let year = i32::try_from(index.div_euclid(12)).ok()?;
                let month = u32::try_from(index.rem_euclid(12) + 1).ok()?;
                NaiveDate::from_ymd_opt(year, month, 1).map(midnight)
            }
            Frequency::Weekly => {
                let last_day = index.checked_mul(7)?.checked_add(6)?;
                NaiveDate::from_num_days_from_ce_opt(i32::try_from(last_day).ok()?)
                    .map(|d| midnight(week_start_of(d, self.week_start)))
            }
            Frequency::Daily => {
                NaiveDate::from_num_days_from_ce_opt(i32::try_from(index).ok()?).map(midnight)
            }
            _ => {
                let day = i32::try_from(index.div_euclid(24)).ok()?;
                let hour = u32::try_from(index.rem_euclid(24)).ok()?;
                NaiveDate::from_num_days_from_ce_opt(day)?.and_hms_opt(hour, 0, 0)
            }
        }
    }

    fn periods_between(&self, from: NaiveDateTime, to: NaiveDateTime) -> u64 {
        let steps = (self.period_index(to) - self.period_index(from)).max(0) / self.interval;
        u64::try_from(steps).unwrap_or(0).max(1)
    }

    fn worst_call(&self, position: NaiveDateTime) -> u64 {
        let loops = match self.freq {
            Frequency::Yearly => {
                let years = i64::from(RRULE_MAX_YEAR - position.year()).max(0) / self.interval;
                u64::try_from(years + 1).unwrap_or(1).min(RRULE_LOOP_LIMIT)
            }
            _ => RRULE_LOOP_LIMIT,
        };
        loops.saturating_mul(self.period_cost)
    }

    fn fast_forward(&self, dtstart_wall: NaiveDateTime, anchor: NaiveDateTime) -> NaiveDateTime {
        if self.count.is_some() || anchor <= dtstart_wall {
            return dtstart_wall;
        }
        let first = self.period_index(dtstart_wall);
        let skip = (self.period_index(anchor) - first).div_euclid(self.interval);
        if skip < 1 {
            return dtstart_wall;
        }
        skip.checked_mul(self.interval)
            .and_then(|offset| first.checked_add(offset))
            .and_then(|index| self.period_start(index))
            .filter(|start| *start > dtstart_wall && *start <= anchor)
            .unwrap_or(dtstart_wall)
    }

    pub fn walls<'a>(
        &'a self,
        dtstart_wall: NaiveDateTime,
        anchor: NaiveDateTime,
        budget: &'a mut Budget,
    ) -> Walls<'a> {
        if self.until.is_some_and(|until| anchor > until) {
            return Walls {
                inner: WallsInner::Fast(FastState::Impossible),
                rec: self,
                budget,
                position: anchor,
                yielded: 0,
                pending_skip_cost: 0,
                done: true,
            };
        }
        match &self.engine {
            Engine::Fast(fast) => {
                let (state, position, yielded, done) =
                    FastState::init(*fast, dtstart_wall, anchor, self.count);
                let pending_skip_cost = if self.count.is_some() {
                    u64::from(yielded).saturating_mul(self.period_cost)
                } else {
                    0
                };
                Walls {
                    inner: WallsInner::Fast(state),
                    rec: self,
                    budget,
                    position,
                    yielded,
                    pending_skip_cost,
                    done,
                }
            }
            Engine::RRule(rule) => {
                let start = self.fast_forward(dtstart_wall, anchor);
                let set = RRuleSet::new(as_wall(start))
                    .rrule((**rule).clone())
                    .limit();
                Walls {
                    inner: WallsInner::RRule(Box::new((&set).into_iter())),
                    rec: self,
                    budget,
                    position: start,
                    yielded: 0,
                    pending_skip_cost: 0,
                    done: false,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum FastState {
    Hourly {
        interval: i64,
        minute: u32,
        second: u32,
        hour_index: i64,
    },
    Daily {
        time: NaiveTime,
        interval: i64,
        byday_mask: u8,
        day: i64,
    },
    Weekly {
        time: NaiveTime,
        interval: i64,
        byday_mask: u8,
        week_start_day: i64,
        day_in_week: i64,
        start_day: i64,
    },
    Monthly {
        time: NaiveTime,
        interval: i64,
        spec: MonthlySpec,
        month_index: i64,
        start_date: NaiveDate,
    },
    Yearly {
        time: NaiveTime,
        interval: i64,
        month: u32,
        spec: YearlySpec,
        year: i32,
        start_date: NaiveDate,
    },
    Impossible,
}

#[derive(Clone, Copy, Debug)]
enum MonthlySpec {
    Day(i8),
    NthWeekday { nth: i8, weekday: Weekday },
}

impl FastState {
    fn init(
        rule: FastRule,
        dtstart_wall: NaiveDateTime,
        anchor: NaiveDateTime,
        count: Option<u32>,
    ) -> (Self, NaiveDateTime, u32, bool) {
        let start_date = dtstart_wall.date();
        let start_time = dtstart_wall.time();
        let start_day = i64::from(start_date.num_days_from_ce());
        let target = anchor.max(dtstart_wall);
        let min_day =
            i64::from(target.date().num_days_from_ce()) + i64::from(start_time < target.time());
        match rule {
            FastRule::Impossible => (Self::Impossible, dtstart_wall, 0, false),
            FastRule::Hourly { interval } => {
                let start_hour = start_day * 24 + i64::from(start_time.hour());
                let min_sub_sec = start_time.minute() * 60 + start_time.second();
                let target_sub_sec = target.time().minute() * 60 + target.time().second();
                let min_hour = i64::from(target.date().num_days_from_ce()) * 24
                    + i64::from(target.time().hour())
                    + i64::from(min_sub_sec < target_sub_sec);
                let k = if min_hour <= start_hour {
                    0
                } else {
                    (min_hour - start_hour + interval - 1) / interval
                };
                if let Some(c) = count
                    && k >= i64::from(c)
                {
                    return (
                        Self::Hourly {
                            interval,
                            minute: start_time.minute(),
                            second: start_time.second(),
                            hour_index: (MAX_CE_DAY_9999_12_31 + 1) * 24,
                        },
                        target,
                        c,
                        true,
                    );
                }
                let hour_index = start_hour.saturating_add(k.saturating_mul(interval));
                let max_hour = MAX_CE_DAY_9999_12_31 * 24 + 23;
                let pos = date_from_ce(hour_index.div_euclid(24))
                    .and_then(|d| {
                        d.and_hms_opt(
                            hour_index.rem_euclid(24) as u32,
                            start_time.minute(),
                            start_time.second(),
                        )
                    })
                    .unwrap_or(target);
                (
                    Self::Hourly {
                        interval,
                        minute: start_time.minute(),
                        second: start_time.second(),
                        hour_index,
                    },
                    pos,
                    u32::try_from(k).unwrap_or(u32::MAX),
                    hour_index > max_hour,
                )
            }
            FastRule::Daily {
                interval,
                byday_mask,
            } => {
                if byday_mask == 0x7f {
                    let k = if min_day <= start_day {
                        0
                    } else {
                        (min_day - start_day + interval - 1) / interval
                    };
                    if let Some(c) = count
                        && k >= i64::from(c)
                    {
                        return (
                            Self::Daily {
                                time: start_time,
                                interval,
                                byday_mask,
                                day: MAX_CE_DAY_9999_12_31 + 1,
                            },
                            target,
                            c,
                            true,
                        );
                    }
                    let day = start_day.saturating_add(k.saturating_mul(interval));
                    let pos = date_from_ce(day).map_or(target, |d| d.and_time(start_time));
                    (
                        Self::Daily {
                            time: start_time,
                            interval,
                            byday_mask,
                            day,
                        },
                        pos,
                        u32::try_from(k).unwrap_or(u32::MAX),
                        day > MAX_CE_DAY_9999_12_31,
                    )
                } else {
                    let steps_to_min = if min_day <= start_day {
                        0
                    } else {
                        (min_day - start_day + interval - 1) / interval
                    };
                    let mut per_cycle = 0i64;
                    for s in 0..7i64 {
                        let d = start_day + s * interval;
                        if (byday_mask & weekday_bit_from_ce(d)) != 0 {
                            per_cycle += 1;
                        }
                    }
                    if per_cycle == 0 {
                        return (Self::Impossible, dtstart_wall, 0, false);
                    }
                    let full_cycles = steps_to_min / 7;
                    let rem_steps = steps_to_min % 7;
                    let mut rem_hits = 0i64;
                    for s in 0..rem_steps {
                        let d = start_day + (full_cycles * 7 + s) * interval;
                        if (byday_mask & weekday_bit_from_ce(d)) != 0 {
                            rem_hits += 1;
                        }
                    }
                    let skipped = full_cycles
                        .saturating_mul(per_cycle)
                        .saturating_add(rem_hits);
                    if let Some(c) = count
                        && skipped >= i64::from(c)
                    {
                        return (
                            Self::Daily {
                                time: start_time,
                                interval,
                                byday_mask,
                                day: MAX_CE_DAY_9999_12_31 + 1,
                            },
                            target,
                            c,
                            true,
                        );
                    }
                    let day = start_day.saturating_add(steps_to_min.saturating_mul(interval));
                    let pos = date_from_ce(day).map_or(target, |d| d.and_time(start_time));
                    (
                        Self::Daily {
                            time: start_time,
                            interval,
                            byday_mask,
                            day,
                        },
                        pos,
                        u32::try_from(skipped).unwrap_or(u32::MAX),
                        day > MAX_CE_DAY_9999_12_31,
                    )
                }
            }
            FastRule::Weekly {
                interval,
                week_start,
                byday_mask,
            } => {
                let w0_day = i64::from(week_start_of(start_date, week_start).num_days_from_ce());
                let per_week = i64::from(byday_mask.count_ones());
                let (week_start_day, day_in_week, skipped) = if min_day <= start_day {
                    (w0_day, start_day - w0_day, 0i64)
                } else {
                    let mut w0_hits = 0i64;
                    for d in start_day..w0_day + 7 {
                        if (byday_mask & weekday_bit_from_ce(d)) != 0 {
                            w0_hits += 1;
                        }
                    }
                    let raw_week = (min_day - w0_day) / 7;
                    let w_step = raw_week / interval;
                    if raw_week % interval != 0 {
                        let next_w = w_step + 1;
                        let skipped = w0_hits.saturating_add((next_w - 1).saturating_mul(per_week));
                        (
                            w0_day
                                .saturating_add(next_w.saturating_mul(interval).saturating_mul(7)),
                            0,
                            skipped,
                        )
                    } else if w_step == 0 {
                        let mut before = 0i64;
                        for d in start_day..min_day {
                            if (byday_mask & weekday_bit_from_ce(d)) != 0 {
                                before += 1;
                            }
                        }
                        (w0_day, min_day - w0_day, before)
                    } else {
                        let cur_w_start = w0_day
                            .saturating_add(w_step.saturating_mul(interval).saturating_mul(7));
                        let mut before_in_w = 0i64;
                        for d in cur_w_start..min_day {
                            if (byday_mask & weekday_bit_from_ce(d)) != 0 {
                                before_in_w += 1;
                            }
                        }
                        let skipped = w0_hits
                            .saturating_add((w_step - 1).saturating_mul(per_week))
                            .saturating_add(before_in_w);
                        (cur_w_start, min_day - cur_w_start, skipped)
                    }
                };
                if let Some(c) = count
                    && skipped >= i64::from(c)
                {
                    return (
                        Self::Weekly {
                            time: start_time,
                            interval,
                            byday_mask,
                            week_start_day: MAX_CE_DAY_9999_12_31 + 1,
                            day_in_week: 0,
                            start_day,
                        },
                        target,
                        c,
                        true,
                    );
                }
                let pos = date_from_ce(week_start_day + day_in_week)
                    .map_or(target, |d| d.and_time(start_time));
                (
                    Self::Weekly {
                        time: start_time,
                        interval,
                        byday_mask,
                        week_start_day,
                        day_in_week,
                        start_day,
                    },
                    pos,
                    u32::try_from(skipped).unwrap_or(u32::MAX),
                    week_start_day > MAX_CE_DAY_9999_12_31,
                )
            }
            FastRule::MonthlyDay { interval, day } => {
                let spec = MonthlySpec::Day(day);
                let guaranteed_every_month = (1..=28).contains(&day) || (-28..=-1).contains(&day);
                Self::init_monthly(
                    start_date,
                    start_time,
                    target,
                    interval,
                    spec,
                    guaranteed_every_month,
                    count,
                )
            }
            FastRule::MonthlyNthWeekday {
                interval,
                nth,
                weekday,
            } => {
                let spec = MonthlySpec::NthWeekday { nth, weekday };
                let guaranteed_every_month = (-4..=-1).contains(&nth) || (1..=4).contains(&nth);
                Self::init_monthly(
                    start_date,
                    start_time,
                    target,
                    interval,
                    spec,
                    guaranteed_every_month,
                    count,
                )
            }
            FastRule::Yearly {
                interval,
                month,
                spec,
            } => {
                let guaranteed_every_year = match spec {
                    YearlySpec::MonthDay(d) => !(month == 2 && d.unsigned_abs() == 29),
                    YearlySpec::NthWeekday { nth, .. } => {
                        (-4..=-1).contains(&nth) || (1..=4).contains(&nth)
                    }
                };
                let start_year = start_date.year();
                let target_year = target.year();
                let mut year = start_year;
                let mut skipped = 0i64;
                if target_year > start_year && (guaranteed_every_year || count.is_none()) {
                    let steps = (i64::from(target_year) - i64::from(start_year)) / interval;
                    if steps > 0 {
                        if count.is_some() {
                            let y0_hit = Self::eval_yearly(start_year, month, spec)
                                .is_some_and(|d| d >= start_date);
                            skipped = i64::from(y0_hit) + (steps - 1);
                        }
                        year = i32::try_from(
                            i64::from(start_year).saturating_add(steps.saturating_mul(interval)),
                        )
                        .unwrap_or(RRULE_MAX_YEAR);
                    }
                } else if target_year > start_year {
                    let mut y = start_year;
                    while y < target_year && y < RRULE_MAX_YEAR {
                        if let Some(d) = Self::eval_yearly(y, month, spec)
                            && d >= start_date
                        {
                            skipped += 1;
                            if let Some(c) = count
                                && skipped >= i64::from(c)
                            {
                                return (
                                    Self::Yearly {
                                        time: start_time,
                                        interval,
                                        month,
                                        spec,
                                        year: RRULE_MAX_YEAR,
                                        start_date,
                                    },
                                    target,
                                    c,
                                    true,
                                );
                            }
                        }
                        y = i32::try_from(i64::from(y).saturating_add(interval))
                            .unwrap_or(RRULE_MAX_YEAR);
                    }
                    year = y;
                }
                while year < RRULE_MAX_YEAR {
                    if let Some(d) = Self::eval_yearly(year, month, spec)
                        && d >= start_date
                    {
                        let dt = d.and_time(start_time);
                        if dt < target {
                            skipped += 1;
                            year = i32::try_from(i64::from(year).saturating_add(interval))
                                .unwrap_or(RRULE_MAX_YEAR);
                            continue;
                        }
                        break;
                    }
                    year = i32::try_from(i64::from(year).saturating_add(interval))
                        .unwrap_or(RRULE_MAX_YEAR);
                }
                if let Some(c) = count
                    && skipped >= i64::from(c)
                {
                    return (
                        Self::Yearly {
                            time: start_time,
                            interval,
                            month,
                            spec,
                            year: RRULE_MAX_YEAR,
                            start_date,
                        },
                        target,
                        c,
                        true,
                    );
                }
                let pos = NaiveDate::from_ymd_opt(year.min(9999), 1, 1)
                    .map_or(target, |d| d.and_time(start_time));
                (
                    Self::Yearly {
                        time: start_time,
                        interval,
                        month,
                        spec,
                        year,
                        start_date,
                    },
                    pos,
                    u32::try_from(skipped).unwrap_or(u32::MAX),
                    year >= RRULE_MAX_YEAR,
                )
            }
        }
    }

    fn init_monthly(
        start_date: NaiveDate,
        start_time: NaiveTime,
        target: NaiveDateTime,
        interval: i64,
        spec: MonthlySpec,
        guaranteed_every_month: bool,
        count: Option<u32>,
    ) -> (Self, NaiveDateTime, u32, bool) {
        let start_ym = i64::from(start_date.year()) * 12 + i64::from(start_date.month0());
        let target_ym = i64::from(target.year()) * 12 + i64::from(target.month0());
        let mut month_index = start_ym;
        let mut skipped = 0i64;
        if target_ym > start_ym && (guaranteed_every_month || count.is_none()) {
            let steps = (target_ym - start_ym) / interval;
            if steps > 0 {
                if count.is_some() {
                    let m0_hit =
                        Self::eval_monthly(start_ym, spec).is_some_and(|d| d >= start_date);
                    skipped = i64::from(m0_hit) + (steps - 1);
                }
                month_index = start_ym.saturating_add(steps.saturating_mul(interval));
            }
        } else if target_ym > start_ym {
            let mut m = start_ym;
            while m < target_ym {
                let Some(d) = Self::eval_monthly(m, spec) else {
                    if ym_to_year_month(m).is_none() {
                        break;
                    }
                    m = m.saturating_add(interval);
                    continue;
                };
                if d >= start_date {
                    skipped += 1;
                    if let Some(c) = count
                        && skipped >= i64::from(c)
                    {
                        return (
                            Self::Monthly {
                                time: start_time,
                                interval,
                                spec,
                                month_index: i64::from(RRULE_MAX_YEAR) * 12,
                                start_date,
                            },
                            target,
                            c,
                            true,
                        );
                    }
                }
                m = m.saturating_add(interval);
            }
            month_index = m;
        }
        while let Some((y, mo)) = ym_to_year_month(month_index) {
            if let Some(d) = Self::eval_monthly_ym(y, mo, spec)
                && d >= start_date
            {
                let dt = d.and_time(start_time);
                if dt < target {
                    skipped += 1;
                    month_index = month_index.saturating_add(interval);
                    continue;
                }
                break;
            }
            month_index = month_index.saturating_add(interval);
        }
        if let Some(c) = count
            && skipped >= i64::from(c)
        {
            return (
                Self::Monthly {
                    time: start_time,
                    interval,
                    spec,
                    month_index: i64::from(RRULE_MAX_YEAR) * 12,
                    start_date,
                },
                target,
                c,
                true,
            );
        }
        let exhausted = ym_to_year_month(month_index).is_none();
        let pos = ym_to_year_month(month_index)
            .and_then(|(y, mo)| NaiveDate::from_ymd_opt(y, mo, 1))
            .map_or(target, |d| d.and_time(start_time));
        (
            Self::Monthly {
                time: start_time,
                interval,
                spec,
                month_index,
                start_date,
            },
            pos,
            u32::try_from(skipped).unwrap_or(u32::MAX),
            exhausted,
        )
    }

    fn eval_monthly_ym(year: i32, month: u32, spec: MonthlySpec) -> Option<NaiveDate> {
        match spec {
            MonthlySpec::Day(day) => month_day_date(year, month, day),
            MonthlySpec::NthWeekday { nth, weekday } => {
                nth_weekday_in_month(year, month, nth, weekday)
            }
        }
    }

    fn eval_monthly(total_months: i64, spec: MonthlySpec) -> Option<NaiveDate> {
        let (y, m) = ym_to_year_month(total_months)?;
        Self::eval_monthly_ym(y, m, spec)
    }

    fn eval_yearly(year: i32, month: u32, spec: YearlySpec) -> Option<NaiveDate> {
        match spec {
            YearlySpec::MonthDay(day) => month_day_date(year, month, day),
            YearlySpec::NthWeekday { nth, weekday } => {
                nth_weekday_in_month(year, month, nth, weekday)
            }
        }
    }

    fn next(&mut self) -> Option<NaiveDateTime> {
        match self {
            Self::Impossible => None,
            Self::Hourly {
                interval,
                minute,
                second,
                hour_index,
            } => {
                let day = hour_index.div_euclid(24);
                let hour = hour_index.rem_euclid(24) as u32;
                let d = date_from_ce(day)?;
                *hour_index = hour_index.saturating_add(*interval);
                d.and_hms_opt(hour, *minute, *second)
            }
            Self::Daily {
                time,
                interval,
                byday_mask,
                day,
            } => {
                if *byday_mask == 0x7f {
                    let d = date_from_ce(*day)?;
                    *day = day.saturating_add(*interval);
                    Some(d.and_time(*time))
                } else {
                    for _ in 0..7 {
                        let d = date_from_ce(*day)?;
                        let cur = *day;
                        *day = day.saturating_add(*interval);
                        if (*byday_mask & weekday_bit_from_ce(cur)) != 0 {
                            return Some(d.and_time(*time));
                        }
                    }
                    None
                }
            }
            Self::Weekly {
                time,
                interval,
                byday_mask,
                week_start_day,
                day_in_week,
                start_day,
            } => loop {
                if *week_start_day > MAX_CE_DAY_9999_12_31 {
                    return None;
                }
                while *day_in_week < 7 {
                    let cur = *week_start_day + *day_in_week;
                    *day_in_week += 1;
                    if cur >= *start_day && (*byday_mask & weekday_bit_from_ce(cur)) != 0 {
                        let d = date_from_ce(cur)?;
                        return Some(d.and_time(*time));
                    }
                }
                *week_start_day = week_start_day.saturating_add(interval.saturating_mul(7));
                *day_in_week = 0;
            },
            Self::Monthly {
                time,
                interval,
                spec,
                month_index,
                start_date,
            } => {
                while let Some((y, m)) = ym_to_year_month(*month_index) {
                    *month_index = month_index.saturating_add(*interval);
                    if let Some(d) = Self::eval_monthly_ym(y, m, *spec)
                        && d >= *start_date
                    {
                        return Some(d.and_time(*time));
                    }
                }
                None
            }
            Self::Yearly {
                time,
                interval,
                month,
                spec,
                year,
                start_date,
            } => {
                while *year < RRULE_MAX_YEAR {
                    let y = *year;
                    *year = i32::try_from(i64::from(*year).saturating_add(*interval))
                        .unwrap_or(RRULE_MAX_YEAR);
                    if let Some(d) = Self::eval_yearly(y, *month, *spec)
                        && d >= *start_date
                    {
                        return Some(d.and_time(*time));
                    }
                }
                None
            }
        }
    }
}

fn week_start_of(date: NaiveDate, week_start: Weekday) -> NaiveDate {
    let back = (7 + date.weekday().num_days_from_monday() - week_start.num_days_from_monday()) % 7;
    date.checked_sub_signed(Duration::days(i64::from(back)))
        .unwrap_or(date)
}

enum WallsInner {
    Fast(FastState),
    RRule(Box<RRuleSetIter>),
}

pub(crate) struct Walls<'a> {
    inner: WallsInner,
    rec: &'a Recurrence,
    budget: &'a mut Budget,
    position: NaiveDateTime,
    yielded: u32,
    pending_skip_cost: u64,
    done: bool,
}

impl Iterator for Walls<'_> {
    type Item = NaiveDateTime;

    fn next(&mut self) -> Option<NaiveDateTime> {
        if self.done {
            return None;
        }
        if self.pending_skip_cost > 0 {
            let cost = self.pending_skip_cost;
            self.pending_skip_cost = 0;
            if !self.budget.can_afford(cost) {
                self.budget.charge(u64::MAX);
                self.done = true;
                return None;
            }
            self.budget.charge(cost);
        }
        if let Some(limit) = self.rec.count
            && self.yielded >= limit
        {
            self.done = true;
            return None;
        }
        if !self.budget.can_afford(self.rec.worst_call(self.position)) {
            self.budget.charge(u64::MAX);
            self.done = true;
            return None;
        }
        let next = match &mut self.inner {
            WallsInner::Fast(state) => state.next(),
            WallsInner::RRule(iter) => iter.next().map(|dt| dt.naive_utc()),
        };
        let Some(next) = next else {
            let finished_by_count = self.rec.count.is_some_and(|c| self.yielded >= c);
            self.budget.charge(if finished_by_count {
                1
            } else {
                self.rec.worst_call(self.position)
            });
            self.done = true;
            return None;
        };
        let periods = self.rec.periods_between(self.position, next);
        self.budget.charge(
            periods
                .saturating_mul(self.rec.period_cost)
                .saturating_add(YIELD_COST),
        );
        self.position = next;
        self.yielded = self.yielded.saturating_add(1);
        if self.rec.until.is_some_and(|until| next > until) {
            self.done = true;
            return None;
        }
        Some(next)
    }
}

fn times_per_day(rule: &RRule) -> usize {
    let minutes_seconds = rule.get_by_minute().len().max(1) * rule.get_by_second().len().max(1);
    match rule.get_freq() {
        Frequency::Hourly => {
            let interval = usize::from(rule.get_interval().max(1));
            let hours = if rule.get_by_hour().is_empty() {
                24usize.div_ceil(interval)
            } else {
                rule.get_by_hour().len().min(24usize.div_ceil(interval))
            };
            hours * minutes_seconds
        }
        _ => rule.get_by_hour().len().max(1) * minutes_seconds,
    }
}

fn period_cost(freq: Frequency, times_per_day: usize) -> u64 {
    let (base, days) = match freq {
        Frequency::Yearly => (16, 366),
        Frequency::Monthly => (2, 31),
        Frequency::Weekly => (1, 7),
        Frequency::Hourly => (2, 1),
        _ => (1, 1),
    };
    base + days * times_per_day as u64 / 32
}

fn try_build_fast(
    freq_str: &str,
    interval_str: Option<&str>,
    count_str: Option<&str>,
    wkst_str: Option<&str>,
    byday_str: Option<&str>,
    bymonth_str: Option<&str>,
    bymonthday_str: Option<&str>,
    has_other_by: bool,
    dtstart_wall: NaiveDateTime,
    until: Option<NaiveDateTime>,
) -> Option<Recurrence> {
    if has_other_by || !(1..10_000).contains(&dtstart_wall.year()) {
        return None;
    }
    let freq = match freq_str {
        "YEARLY" => Frequency::Yearly,
        "MONTHLY" => Frequency::Monthly,
        "WEEKLY" => Frequency::Weekly,
        "DAILY" => Frequency::Daily,
        "HOURLY" => Frequency::Hourly,
        _ => return None,
    };
    let interval: u16 = match interval_str {
        Some(s) => s.parse().ok()?,
        None => 1,
    };
    if interval == 0 {
        return None;
    }
    let count: Option<u32> = match count_str {
        Some(s) => {
            let c: u32 = s.parse().ok()?;
            if c == 0 {
                return None;
            }
            Some(c)
        }
        None => None,
    };
    let week_start = match wkst_str {
        Some(s) => parse_weekday(s)?,
        None => Weekday::Mon,
    };

    let bymonth: Option<u32> = match bymonth_str {
        Some(s) => {
            if s.contains(',') {
                return None;
            }
            let m: u32 = s.trim().parse().ok()?;
            if !(1..=12).contains(&m) {
                return None;
            }
            Some(m)
        }
        None => None,
    };
    let bymonthday: Option<i8> = match bymonthday_str {
        Some(s) => {
            if s.contains(',') {
                return None;
            }
            let d: i8 = s.trim().parse().ok()?;
            if d == 0 || !(-31..=31).contains(&d) {
                return None;
            }
            Some(d)
        }
        None => None,
    };

    if let (Some(m), Some(d)) = (bymonth, bymonthday)
        && u32::from(d.unsigned_abs()) > max_days_in_month(m)
        && byday_str.is_none()
    {
        let times = if freq == Frequency::Hourly {
            24usize.div_ceil(usize::from(interval))
        } else {
            1
        };
        if times > MAX_TIMES_PER_DAY {
            return None;
        }
        return Some(Recurrence {
            engine: Engine::Fast(FastRule::Impossible),
            until,
            count,
            freq,
            interval: i64::from(interval),
            week_start,
            period_cost: period_cost(freq, times),
        });
    }

    if freq == Frequency::Hourly {
        if bymonth.is_some() || bymonthday.is_some() || byday_str.is_some() {
            return None;
        }
        let times = 24usize.div_ceil(usize::from(interval));
        if times > MAX_TIMES_PER_DAY {
            return None;
        }
        return Some(Recurrence {
            engine: Engine::Fast(FastRule::Hourly {
                interval: i64::from(interval),
            }),
            until,
            count,
            freq,
            interval: i64::from(interval),
            week_start,
            period_cost: period_cost(freq, times),
        });
    }

    let fast = match freq {
        Frequency::Daily => {
            if bymonth.is_some() || bymonthday.is_some() {
                return None;
            }
            let byday_mask = match byday_str {
                None => 0x7f,
                Some(s) => {
                    let mut mask = 0u8;
                    for item in s.split(',') {
                        let (nth, wd) = parse_byday_item(item)?;
                        if nth.is_some() {
                            return None;
                        }
                        mask |= weekday_bit(wd);
                    }
                    if mask == 0 {
                        return None;
                    }
                    mask
                }
            };
            FastRule::Daily {
                interval: i64::from(interval),
                byday_mask,
            }
        }
        Frequency::Weekly => {
            if bymonth.is_some() || bymonthday.is_some() {
                return None;
            }
            let byday_mask = match byday_str {
                None => weekday_bit(dtstart_wall.date().weekday()),
                Some(s) => {
                    let mut mask = 0u8;
                    for item in s.split(',') {
                        let (nth, wd) = parse_byday_item(item)?;
                        if nth.is_some() {
                            return None;
                        }
                        mask |= weekday_bit(wd);
                    }
                    if mask == 0 {
                        return None;
                    }
                    mask
                }
            };
            FastRule::Weekly {
                interval: i64::from(interval),
                week_start,
                byday_mask,
            }
        }
        Frequency::Monthly => {
            if bymonth.is_some() {
                return None;
            }
            match (byday_str, bymonthday) {
                (None, day_opt) => FastRule::MonthlyDay {
                    interval: i64::from(interval),
                    day: day_opt.unwrap_or(dtstart_wall.date().day() as i8),
                },
                (Some(s), None) if !s.contains(',') => {
                    let (Some(nth), weekday) = parse_byday_item(s)? else {
                        return None;
                    };
                    if !(-5..=5).contains(&nth) {
                        return None;
                    }
                    FastRule::MonthlyNthWeekday {
                        interval: i64::from(interval),
                        nth,
                        weekday,
                    }
                }
                _ => return None,
            }
        }
        Frequency::Yearly => match (bymonth, bymonthday, byday_str) {
            (None, None, None) | (Some(_), _, None) => {
                let month = bymonth.unwrap_or(dtstart_wall.date().month());
                let day = bymonthday.unwrap_or(dtstart_wall.date().day() as i8);
                if u32::from(day.unsigned_abs()) > max_days_in_month(month) {
                    FastRule::Impossible
                } else {
                    FastRule::Yearly {
                        interval: i64::from(interval),
                        month,
                        spec: YearlySpec::MonthDay(day),
                    }
                }
            }
            (Some(month), None, Some(s)) if !s.contains(',') => {
                let (Some(nth), weekday) = parse_byday_item(s)? else {
                    return None;
                };
                if !(-5..=5).contains(&nth) {
                    return None;
                }
                FastRule::Yearly {
                    interval: i64::from(interval),
                    month,
                    spec: YearlySpec::NthWeekday { nth, weekday },
                }
            }
            _ => return None,
        },
        _ => return None,
    };

    Some(Recurrence {
        engine: Engine::Fast(fast),
        until,
        count,
        freq,
        interval: i64::from(interval),
        week_start,
        period_cost: period_cost(freq, 1),
    })
}

fn known_part_index(key: &str) -> Option<usize> {
    for (idx, &known) in KNOWN_PARTS.iter().enumerate() {
        if key.eq_ignore_ascii_case(known) {
            return Some(idx);
        }
    }
    None
}

pub(crate) fn build_rule(
    value: &str,
    dtstart_wall: NaiveDateTime,
    zone: Zone,
) -> Result<Recurrence, String> {
    // rrule 0.14 slices BYDAY values by byte offset and panics on non-ASCII input.
    if !value.is_ascii() {
        return Err("RRULE contains non-ASCII characters".to_string());
    }
    let mut seen_mask: u16 = 0;
    let mut raw_parts: [Option<&str>; 13] = [None; 13];
    let mut until_raw: Option<&str> = None;
    for part in value.split(';') {
        let Some((key_raw, val_raw)) = part.split_once('=') else {
            continue;
        };
        let key = key_raw.trim();
        let val = val_raw.trim();
        if val.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("UNTIL") {
            until_raw = Some(val);
            continue;
        }
        let Some(idx) = known_part_index(key) else {
            continue;
        };
        let bit = 1u16 << idx;
        if (seen_mask & bit) != 0 {
            continue;
        }
        match idx {
            0 => {
                if val.eq_ignore_ascii_case("MINUTELY") || val.eq_ignore_ascii_case("SECONDLY") {
                    return Err(format!(
                        "FREQ={} is not a meeting cadence",
                        val.to_ascii_uppercase()
                    ));
                }
            }
            1 => {
                if val.parse::<u32>().is_ok_and(|n| n == 0) {
                    continue;
                }
            }
            2 => {
                if val.parse::<u32>().is_ok_and(|n| n == 0) {
                    return Err("COUNT=0".to_string());
                }
            }
            _ => {}
        }
        seen_mask |= bit;
        raw_parts[idx] = Some(val);
    }
    let Some(freq_raw) = raw_parts[0] else {
        return Err(format!("RRULE without FREQ: {value}"));
    };
    let until = match until_raw {
        Some(until) => {
            let wall = match parse_one(until, None, false) {
                Some(IcsTime::Date(date)) => {
                    date.and_time(NaiveTime::from_hms_opt(23, 59, 59).unwrap_or_default())
                }
                Some(IcsTime::Utc(naive)) => zone.from_utc(naive.and_utc()),
                Some(IcsTime::Floating(naive) | IcsTime::Zoned(naive, _)) => naive,
                None => return Err(format!("bad UNTIL: {}", until.to_ascii_uppercase())),
            };
            if wall < dtstart_wall {
                return Err("UNTIL before DTSTART".to_string());
            }
            Some(wall)
        }
        None => None,
    };

    let has_other_by =
        (seen_mask & ((1 << 3) | (1 << 4) | (1 << 5) | (1 << 8) | (1 << 9) | (1 << 11))) != 0;
    if !has_other_by {
        let upper_or_borrowed = |s: &str, buf: &mut [u8; 64]| -> Option<usize> {
            if s.len() > buf.len() {
                return None;
            }
            for (dst, &src) in buf.iter_mut().zip(s.as_bytes()) {
                *dst = src.to_ascii_uppercase();
            }
            Some(s.len())
        };
        let mut freq_buf = [0u8; 64];
        let mut wkst_buf = [0u8; 64];
        let mut byday_buf = [0u8; 64];
        let freq_up = upper_or_borrowed(freq_raw, &mut freq_buf)
            .and_then(|n| std::str::from_utf8(&freq_buf[..n]).ok());
        let wkst_up = match raw_parts[12] {
            Some(s) => upper_or_borrowed(s, &mut wkst_buf)
                .and_then(|n| std::str::from_utf8(&wkst_buf[..n]).ok())
                .map(Some),
            None => Some(None),
        };
        let byday_up = match raw_parts[6] {
            Some(s) => upper_or_borrowed(s, &mut byday_buf)
                .and_then(|n| std::str::from_utf8(&byday_buf[..n]).ok())
                .map(Some),
            None => Some(None),
        };
        if let (Some(f), Some(w), Some(bd)) = (freq_up, wkst_up, byday_up)
            && let Some(rec) = try_build_fast(
                f,
                raw_parts[1],
                raw_parts[2],
                w,
                bd,
                raw_parts[10],
                raw_parts[7],
                false,
                dtstart_wall,
                until,
            )
        {
            return Ok(rec);
        }
    }

    let mut joined = String::with_capacity(value.len());
    for (idx, val) in raw_parts.iter().enumerate() {
        let Some(val) = val else {
            continue;
        };
        if !joined.is_empty() {
            joined.push(';');
        }
        joined.push_str(KNOWN_PARTS[idx]);
        joined.push('=');
        for b in val.bytes() {
            joined.push(b.to_ascii_uppercase() as char);
        }
    }
    let rule: RRule<Unvalidated> = joined
        .parse()
        .map_err(|e: rrule::RRuleError| e.to_string())?;
    let rule = rule
        .validate(as_wall(dtstart_wall))
        .map_err(|e| e.to_string())?;
    let times = times_per_day(&rule);
    if times > MAX_TIMES_PER_DAY {
        return Err(format!(
            "{times} occurrences a day is not a meeting cadence"
        ));
    }
    let freq = rule.get_freq();
    Ok(Recurrence {
        count: rule.get_count(),
        interval: i64::from(rule.get_interval().max(1)),
        week_start: rule.get_week_start(),
        period_cost: period_cost(freq, times),
        freq,
        until,
        engine: Engine::RRule(Box::new(rule)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ics::budget::FEED_BUDGET;

    fn wall(y: i32, m: u32, d: u32, h: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .and_then(|d| d.and_hms_opt(h, 0, 0))
            .unwrap()
    }

    fn all(rule: &Recurrence, start: NaiveDateTime) -> Vec<NaiveDateTime> {
        let mut budget = Budget::new(FEED_BUDGET);
        rule.walls(start, start, &mut budget).collect()
    }

    #[test]
    fn rebuilds_messy_rules() {
        let start = wall(2026, 1, 5, 9);
        let rule = build_rule(
            "freq=weekly;;byday=MO,WE;X-NAME=foo;INTERVAL=0;WKST=SU;",
            start,
            Zone::Utc,
        )
        .unwrap();
        let mut budget = Budget::new(FEED_BUDGET);
        let got: Vec<_> = rule.walls(start, start, &mut budget).take(3).collect();
        assert_eq!(got, vec![start, wall(2026, 1, 7, 9), wall(2026, 1, 12, 9)]);
    }

    #[test]
    fn until_in_utc_is_converted_to_wall_clock() {
        let start = wall(2026, 3, 2, 9);
        let ny = Zone::Named(chrono_tz::Tz::America__New_York);
        let rule = build_rule("FREQ=DAILY;UNTIL=20260304T140000Z", start, ny).unwrap();
        assert_eq!(all(&rule, start).len(), 3);
    }

    #[test]
    fn rejects_bad_rules() {
        let start = wall(2026, 1, 5, 9);
        assert!(build_rule("BYDAY=MO", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=SOMETIMES", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=DAILY;UNTIL=20200101T000000Z", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=DAILY;COUNT=0", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=MONTHLY;BYMONTHDAY=40", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=DAILY;UNTIL=nope", start, Zone::Utc).is_err());
    }

    #[test]
    fn sub_hourly_cadences_are_not_rules() {
        let start = wall(2026, 1, 5, 9);
        assert!(build_rule("FREQ=SECONDLY", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=MINUTELY;INTERVAL=30", start, Zone::Utc).is_err());
        assert!(build_rule("FREQ=HOURLY;BYMINUTE=0,5,10,15,20", start, Zone::Utc).is_err());
        assert!(
            build_rule(
                "FREQ=DAILY;BYHOUR=0,1,2,3,4,5,6,7,8,9,10,11;BYMINUTE=0,5,10,15,20,25,30,35,40",
                start,
                Zone::Utc
            )
            .is_err()
        );
        assert!(build_rule("FREQ=HOURLY;INTERVAL=2;BYMINUTE=0,30", start, Zone::Utc).is_ok());
        assert!(
            build_rule(
                "FREQ=DAILY;BYHOUR=9,10,11,12;BYMINUTE=0,15,30,45",
                start,
                Zone::Utc
            )
            .is_ok()
        );
    }

    fn naive_window(
        rule: &Recurrence,
        start: NaiveDateTime,
        from: NaiveDateTime,
        to: NaiveDateTime,
    ) -> Vec<NaiveDateTime> {
        let mut budget = Budget::new(u64::MAX / 2);
        rule.walls(start, start, &mut budget)
            .skip_while(|w| *w < from)
            .take_while(|w| *w <= to)
            .collect()
    }

    fn fast_window(
        rule: &Recurrence,
        start: NaiveDateTime,
        from: NaiveDateTime,
        to: NaiveDateTime,
    ) -> (Vec<NaiveDateTime>, u64) {
        let mut budget = Budget::new(FEED_BUDGET);
        let got = rule
            .walls(start, from, &mut budget)
            .skip_while(|w| *w < from)
            .take_while(|w| *w <= to)
            .collect();
        (got, FEED_BUDGET - budget.left())
    }

    #[test]
    fn fast_forward_matches_naive_stepping() {
        let rules = [
            "FREQ=YEARLY",
            "FREQ=YEARLY;INTERVAL=3",
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29",
            "FREQ=YEARLY;BYMONTH=3,11;BYDAY=2SU",
            "FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU;BYHOUR=1,3",
            "FREQ=YEARLY;BYWEEKNO=1,20,53;BYDAY=MO",
            "FREQ=YEARLY;BYYEARDAY=1,100,-1",
            "FREQ=YEARLY;INTERVAL=2;BYMONTH=1,7;BYDAY=FR;BYSETPOS=-1",
            "FREQ=MONTHLY",
            "FREQ=MONTHLY;INTERVAL=5",
            "FREQ=MONTHLY;BYMONTHDAY=31",
            "FREQ=MONTHLY;BYMONTHDAY=-1,15",
            "FREQ=MONTHLY;BYDAY=FR;BYMONTHDAY=13",
            "FREQ=MONTHLY;INTERVAL=2;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=1,-1",
            "FREQ=MONTHLY;BYDAY=-2TH;BYMONTH=1,4,7,10",
            "FREQ=WEEKLY",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH",
            "FREQ=WEEKLY;INTERVAL=3;BYDAY=SU,SA;WKST=SU",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=TU;WKST=WE",
            "FREQ=WEEKLY;INTERVAL=4;BYDAY=MO,FR;BYHOUR=9,15;BYMINUTE=0,30",
            "FREQ=WEEKLY;BYMONTH=6,12;BYDAY=WE",
            "FREQ=DAILY",
            "FREQ=DAILY;INTERVAL=3",
            "FREQ=DAILY;INTERVAL=10;BYDAY=MO,WE,FR",
            "FREQ=DAILY;BYMONTH=2;BYMONTHDAY=28,29",
            "FREQ=DAILY;BYHOUR=8,12,17;BYMINUTE=15",
            "FREQ=DAILY;INTERVAL=2;BYDAY=TU,TH;BYSETPOS=1",
            "FREQ=HOURLY",
            "FREQ=HOURLY;INTERVAL=5",
            "FREQ=HOURLY;INTERVAL=7;BYHOUR=9,10,11,12,13,14,15,16,17",
            "FREQ=HOURLY;INTERVAL=3;BYDAY=MO,TU,WE,TH,FR;BYMINUTE=0,30",
            "FREQ=HOURLY;INTERVAL=25",
        ];
        let starts = [
            wall(2019, 1, 1, 0),
            NaiveDate::from_ymd_opt(2020, 2, 29)
                .and_then(|d| d.and_hms_opt(23, 45, 10))
                .unwrap(),
            wall(2021, 7, 18, 13),
            wall(2022, 12, 31, 9),
        ];
        let anchors = [
            wall(2026, 1, 1, 0),
            NaiveDate::from_ymd_opt(2026, 3, 29)
                .and_then(|d| d.and_hms_opt(5, 17, 0))
                .unwrap(),
            wall(2026, 11, 2, 23),
        ];
        let mut cases = 0;
        let mut empty = 0;
        for text in rules {
            for start in starts {
                let rule = build_rule(text, start, Zone::Utc).unwrap();
                let span = match rule.freq {
                    Frequency::Yearly => Duration::days(366 * 9),
                    Frequency::Monthly => Duration::days(400),
                    Frequency::Weekly => Duration::days(120),
                    _ => Duration::days(21),
                };
                for from in anchors {
                    let to = from + span;
                    let naive = naive_window(&rule, start, from, to);
                    let (fast, cost) = fast_window(&rule, start, from, to);
                    assert_eq!(fast, naive, "{text} from {start} window {from}..{to}");
                    empty += usize::from(naive.is_empty());
                    assert!(
                        cost <= 2 * naive.len() as u64 * rule.period_cost + 50_000,
                        "{text} from {start}: cost {cost} for {} walls",
                        naive.len()
                    );
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, rules.len() * starts.len() * anchors.len());
        assert!(empty * 10 < cases, "{empty} of {cases} windows were empty");
    }

    #[test]
    fn hourly_series_from_years_ago_reaches_the_window() {
        let start = wall(2015, 1, 1, 9);
        let rule = build_rule("FREQ=HOURLY", start, Zone::Utc).unwrap();
        let from = wall(2026, 9, 1, 0);
        let (got, cost) = fast_window(&rule, start, from, wall(2026, 9, 1, 23));
        assert_eq!(got.len(), 24);
        assert_eq!(got[0], from);
        assert!(cost < 1_000, "{cost}");
    }

    #[test]
    fn counted_rules_step_from_the_start_and_stay_exact() {
        let start = wall(2025, 1, 6, 9);
        let rule = build_rule("FREQ=WEEKLY;COUNT=60", start, Zone::Utc).unwrap();
        let (got, _) = fast_window(&rule, start, wall(2026, 2, 1, 0), wall(2026, 12, 31, 0));
        assert_eq!(got.len(), 4);
        assert_eq!(got.last(), Some(&wall(2026, 2, 23, 9)));
    }

    #[test]
    fn rules_without_occurrences_are_bounded_by_the_budget() {
        let start = wall(2000, 1, 1, 0);
        let rule = build_rule("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30", start, Zone::Utc).unwrap();
        let mut budget = Budget::new(FEED_BUDGET);
        assert_eq!(rule.walls(start, start, &mut budget).count(), 0);
        assert!(budget.left() < FEED_BUDGET);
        let mut empty = Budget::new(10);
        let rule = build_rule("FREQ=DAILY", start, Zone::Utc).unwrap();
        assert_eq!(rule.walls(start, start, &mut empty).next(), None);
        assert_eq!(empty.left(), 0);
    }

    #[test]
    fn fast_rules_match_rrule_reference_with_count_and_until() {
        let specs = [
            "FREQ=HOURLY;INTERVAL=3;COUNT=40",
            "FREQ=DAILY;COUNT=250",
            "FREQ=DAILY;INTERVAL=3;COUNT=120",
            "FREQ=DAILY;BYDAY=MO,WE,FR;COUNT=180",
            "FREQ=DAILY;INTERVAL=2;BYDAY=MO,TU,WE,TH,FR;COUNT=90",
            "FREQ=WEEKLY;COUNT=80",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH;COUNT=60",
            "FREQ=WEEKLY;INTERVAL=3;BYDAY=SU,SA;WKST=SU;COUNT=45",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,FR;WKST=WE;COUNT=50",
            "FREQ=MONTHLY;COUNT=40",
            "FREQ=MONTHLY;INTERVAL=2;BYMONTHDAY=15;COUNT=30",
            "FREQ=MONTHLY;BYMONTHDAY=31;COUNT=18",
            "FREQ=MONTHLY;BYMONTHDAY=-1;COUNT=24",
            "FREQ=MONTHLY;BYDAY=2TU;COUNT=36",
            "FREQ=MONTHLY;INTERVAL=2;BYDAY=-1FR;COUNT=24",
            "FREQ=MONTHLY;BYDAY=5MO;COUNT=10",
            "FREQ=YEARLY;COUNT=10",
            "FREQ=YEARLY;BYMONTH=3;COUNT=6",
            "FREQ=YEARLY;INTERVAL=2;BYMONTH=6;BYMONTHDAY=15;COUNT=8",
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29;COUNT=4",
            "FREQ=YEARLY;BYMONTH=3;BYDAY=2SU;COUNT=10",
            "FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU;COUNT=10",
            "FREQ=DAILY;UNTIL=20250601T000000Z",
            "FREQ=WEEKLY;BYDAY=MO,WE,FR;UNTIL=20260401T000000Z",
        ];
        let starts = [
            wall(2020, 1, 1, 9),
            NaiveDate::from_ymd_opt(2020, 2, 29)
                .and_then(|d| d.and_hms_opt(14, 30, 0))
                .unwrap(),
            wall(2024, 1, 31, 10),
        ];
        let anchors = [
            wall(2020, 1, 1, 0),
            wall(2024, 6, 15, 12),
            wall(2026, 3, 1, 0),
        ];
        for text in specs {
            for start in starts {
                let rec = build_rule(text, start, Zone::Utc).unwrap();
                assert!(
                    matches!(rec.engine, Engine::Fast(_)),
                    "expected fast engine for {text}"
                );
                let ref_rule: RRule<Unvalidated> = text
                    .split(';')
                    .filter(|p| !p.starts_with("UNTIL="))
                    .collect::<Vec<_>>()
                    .join(";")
                    .parse()
                    .unwrap();
                let ref_rule = ref_rule.validate(as_wall(start)).unwrap();
                let ref_set = RRuleSet::new(as_wall(start)).rrule(ref_rule).limit();
                let all_ref: Vec<NaiveDateTime> = (&ref_set)
                    .into_iter()
                    .map(|dt| dt.naive_utc())
                    .take_while(|w| rec.until.is_none_or(|u| *w <= u))
                    .take(2500)
                    .collect();
                for anchor in anchors {
                    let expected: Vec<NaiveDateTime> =
                        all_ref.iter().copied().filter(|w| *w >= anchor).collect();
                    let mut budget = Budget::new(FEED_BUDGET);
                    let got: Vec<NaiveDateTime> =
                        rec.walls(start, anchor, &mut budget).take(2500).collect();
                    assert_eq!(got, expected, "{text} start={start} anchor={anchor}");
                }
            }
        }
    }

    #[test]
    fn yearly_bymonthday_without_bymonth_falls_back_to_rrule() {
        let start = wall(2025, 1, 15, 9);
        for spec in [
            "FREQ=YEARLY;BYMONTHDAY=15;COUNT=12",
            "FREQ=YEARLY;BYMONTHDAY=-1;COUNT=12",
        ] {
            let rec = build_rule(spec, start, Zone::Utc).unwrap();
            assert!(
                matches!(rec.engine, Engine::RRule(_)),
                "expected rrule fallback for {spec}"
            );
            let mut budget = Budget::new(FEED_BUDGET);
            let got: Vec<NaiveDateTime> = rec.walls(start, start, &mut budget).collect();
            assert_eq!(got.len(), 12, "{spec} should expand across all 12 months");
            let months: Vec<u32> = got.iter().map(|dt| dt.month()).collect();
            assert_eq!(months, (1..=12).collect::<Vec<_>>(), "{spec}");
        }
    }
}
