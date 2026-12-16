use std::collections::HashMap;
use std::sync::OnceLock;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, Utc};

use super::budget::Budget;
use super::lexer::Component;
use super::rule::{Recurrence, build_rule};
use super::time::{IcsTime, parse_property};
use crate::tz::{Zone, parse_offset, preferred_zones_slice, resolve_tzid};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneResolution {
    Named,
    MatchedRules,
    FixedStandardOffset,
}

#[derive(Clone, Debug)]
struct Observance {
    daylight: bool,
    start: NaiveDateTime,
    from: FixedOffset,
    to: FixedOffset,
    rule: Option<String>,
    rdates: Vec<NaiveDateTime>,
}

fn observances(comp: &Component) -> Vec<Observance> {
    comp.children
        .iter()
        .filter(|c| c.name == "STANDARD" || c.name == "DAYLIGHT")
        .filter_map(|c| {
            let to = c.prop("TZOFFSETTO").and_then(|p| parse_offset(&p.value))?;
            let from = c
                .prop("TZOFFSETFROM")
                .and_then(|p| parse_offset(&p.value))
                .unwrap_or(to);
            let start = c
                .prop("DTSTART")
                .map(parse_property)
                .and_then(|v| v.into_iter().next())
                .and_then(|t| match t {
                    IcsTime::Floating(n) | IcsTime::Utc(n) | IcsTime::Zoned(n, _) => Some(n),
                    IcsTime::Date(d) => d.and_hms_opt(0, 0, 0),
                })?;
            let rdates = c
                .props_named("RDATE")
                .flat_map(parse_property)
                .filter_map(|t| match t {
                    IcsTime::Floating(n) | IcsTime::Utc(n) | IcsTime::Zoned(n, _) => Some(n),
                    IcsTime::Date(d) => d.and_hms_opt(0, 0, 0),
                })
                .collect();
            Some(Observance {
                daylight: c.name == "DAYLIGHT",
                start,
                from,
                to,
                rule: c.prop("RRULE").map(|p| p.value.clone()),
                rdates,
            })
        })
        .collect()
}

struct Transition {
    at: DateTime<Utc>,
    from: i32,
    to: i32,
}

const ZONE_MATCH_COST: u64 = 5_000;
const INDEX_BASE_YEAR: i32 = 2025;

struct ZoneIndex {
    by_jan_jul: HashMap<(i32, i32), Vec<(usize, chrono_tz::Tz)>>,
}

fn zone_index() -> &'static ZoneIndex {
    static INDEX: OnceLock<ZoneIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let jan = NaiveDate::from_ymd_opt(INDEX_BASE_YEAR, 1, 15)
            .and_then(|d| d.and_hms_opt(12, 0, 0))
            .map(|dt| dt.and_utc())
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let jul = NaiveDate::from_ymd_opt(INDEX_BASE_YEAR, 7, 15)
            .and_then(|d| d.and_hms_opt(12, 0, 0))
            .map(|dt| dt.and_utc())
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let mut by_jan_jul: HashMap<(i32, i32), Vec<(usize, chrono_tz::Tz)>> = HashMap::new();
        for (priority, &tz) in preferred_zones_slice().iter().enumerate() {
            let zone = Zone::Named(tz);
            let key = (zone.offset_seconds_at(jan), zone.offset_seconds_at(jul));
            by_jan_jul.entry(key).or_default().push((priority, tz));
        }
        ZoneIndex { by_jan_jul }
    })
}

fn transitions_for_years(
    obs: &Observance,
    years: [i32; 2],
    budget: &mut Budget,
    out: &mut Vec<Transition>,
) {
    let from_zone = Zone::Fixed(obs.from);
    let from_secs = obs.from.local_minus_utc();
    let to_secs = obs.to.local_minus_utc();
    if let Some(rule) = &obs.rule {
        let Ok(parsed): Result<Recurrence, _> = build_rule(rule, obs.start, from_zone) else {
            return;
        };
        for year in years {
            let Some(year_start) =
                NaiveDate::from_ymd_opt(year, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0))
            else {
                continue;
            };
            for wall in parsed
                .walls(obs.start, year_start, budget)
                .take_while(|w| w.year() <= year)
                .filter(|w| w.year() == year)
                .take(64)
            {
                out.push(Transition {
                    at: from_zone.to_utc(wall),
                    from: from_secs,
                    to: to_secs,
                });
            }
        }
    } else {
        for year in years {
            for &wall in obs
                .rdates
                .iter()
                .chain(std::iter::once(&obs.start))
                .filter(|w| w.year() == year)
            {
                out.push(Transition {
                    at: from_zone.to_utc(wall),
                    from: from_secs,
                    to: to_secs,
                });
            }
        }
    }
}

fn find_matching_zone(
    base_year: i32,
    std_secs: i32,
    dst_offset: Option<i32>,
    has_transitions: bool,
    matches: impl Fn(Zone) -> bool,
) -> Option<chrono_tz::Tz> {
    if base_year != INDEX_BASE_YEAR {
        return preferred_zones_slice()
            .iter()
            .copied()
            .find(|tz| matches(Zone::Named(*tz)));
    }
    let index = zone_index();
    let keys: [(i32, i32); 4] = match (has_transitions, dst_offset) {
        (true, Some(dst)) if dst != std_secs => [
            (std_secs, dst),
            (dst, std_secs),
            (std_secs, std_secs),
            (dst, dst),
        ],
        _ => {
            return index
                .by_jan_jul
                .get(&(std_secs, std_secs))?
                .iter()
                .find(|&&(_, tz)| matches(Zone::Named(tz)))
                .map(|&(_, tz)| tz);
        }
    };
    let mut best: Option<(usize, chrono_tz::Tz)> = None;
    for key in keys {
        let Some(bucket) = index.by_jan_jul.get(&key) else {
            continue;
        };
        for &(priority, tz) in bucket {
            if best.is_some_and(|(best_prio, _)| priority >= best_prio) {
                break;
            }
            if matches(Zone::Named(tz)) {
                best = Some((priority, tz));
                break;
            }
        }
    }
    best.map(|(_, tz)| tz)
}

fn latest(obs: &[Observance], daylight: bool) -> Option<&Observance> {
    obs.iter()
        .filter(|o| o.daylight == daylight)
        .max_by_key(|o| o.start)
}

pub(crate) fn resolve_vtimezone(
    comp: &Component,
    budget: &mut Budget,
) -> Option<(String, Zone, ZoneResolution)> {
    let tzid = comp.prop("TZID")?.value.trim().to_string();
    if tzid.is_empty() {
        return None;
    }
    if let Some(zone @ (Zone::Named(_) | Zone::Utc)) = resolve_tzid(&tzid) {
        return Some((tzid, zone, ZoneResolution::Named));
    }
    let obs = observances(comp);
    let standard = latest(&obs, false).or_else(|| latest(&obs, true))?;
    let std_offset = standard.to;
    let daylight = latest(&obs, true).filter(|d| !std::ptr::eq(*d, standard));
    let base_year = obs
        .iter()
        .map(|o| o.start.year())
        .max()
        .unwrap_or(2025)
        .max(2025);
    let years = [base_year, base_year + 1];
    let mut transitions = Vec::new();
    transitions_for_years(standard, years, budget, &mut transitions);
    if let Some(d) = daylight {
        transitions_for_years(d, years, budget, &mut transitions);
    }
    transitions.retain(|t| t.from != t.to);
    let dst_offset = daylight.map(|d| d.to.local_minus_utc());
    let mut samples = [DateTime::<Utc>::UNIX_EPOCH; 8];
    let mut sample_len = 0usize;
    for y in years {
        for m in [1, 4, 7, 10] {
            if let Some(dt) =
                NaiveDate::from_ymd_opt(y, m, 15).and_then(|d| d.and_hms_opt(12, 0, 0))
            {
                samples[sample_len] = dt.and_utc();
                sample_len += 1;
            }
        }
    }
    let samples = &samples[..sample_len];
    let std_secs = std_offset.local_minus_utc();
    let matches = |zone: Zone| {
        let ok_transitions = transitions.iter().all(|t| {
            zone.offset_seconds_at(t.at - Duration::minutes(1)) == t.from
                && zone.offset_seconds_at(t.at + Duration::minutes(1)) == t.to
        });
        let ok_samples = samples.iter().all(|s| {
            let off = zone.offset_seconds_at(*s);
            if transitions.is_empty() {
                off == std_secs
            } else {
                off == std_secs || Some(off) == dst_offset
            }
        });
        ok_transitions && ok_samples
    };
    if budget.can_afford(ZONE_MATCH_COST) {
        budget.charge(ZONE_MATCH_COST);
        if let Some(tz) = find_matching_zone(
            base_year,
            std_secs,
            dst_offset,
            !transitions.is_empty(),
            matches,
        ) {
            return Some((tzid, Zone::Named(tz), ZoneResolution::MatchedRules));
        }
    }
    Some((
        tzid,
        Zone::Fixed(std_offset),
        ZoneResolution::FixedStandardOffset,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ics::budget::FEED_BUDGET;
    use crate::ics::lexer::lex;
    use chrono_tz::Tz;

    fn resolve(text: &str) -> (Zone, ZoneResolution) {
        let lexed = lex(text);
        let mut budget = Budget::new(FEED_BUDGET);
        let (_, zone, how) = resolve_vtimezone(&lexed.root.children[0], &mut budget).unwrap();
        (zone, how)
    }

    #[test]
    fn matches_outlook_custom_eastern() {
        let (zone, how) = resolve(
            "BEGIN:VTIMEZONE\nTZID:Customized Time Zone\nBEGIN:STANDARD\nDTSTART:16010101T020000\nTZOFFSETFROM:-0400\nTZOFFSETTO:-0500\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=1SU;BYMONTH=11\nEND:STANDARD\nBEGIN:DAYLIGHT\nDTSTART:16010101T020000\nTZOFFSETFROM:-0500\nTZOFFSETTO:-0400\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=2SU;BYMONTH=3\nEND:DAYLIGHT\nEND:VTIMEZONE\n",
        );
        assert_eq!(how, ZoneResolution::MatchedRules);
        assert_eq!(zone, Zone::Named(Tz::America__New_York));
    }

    #[test]
    fn matches_southern_hemisphere_rules() {
        let (zone, how) = resolve(
            "BEGIN:VTIMEZONE\nTZID:(UTC+10:00) Canberra\\, Melbourne\\, Sydney\nBEGIN:STANDARD\nDTSTART:16010101T030000\nTZOFFSETFROM:+1100\nTZOFFSETTO:+1000\nRRULE:FREQ=YEARLY;BYDAY=1SU;BYMONTH=4\nEND:STANDARD\nBEGIN:DAYLIGHT\nDTSTART:16010101T020000\nTZOFFSETFROM:+1000\nTZOFFSETTO:+1100\nRRULE:FREQ=YEARLY;BYDAY=1SU;BYMONTH=10\nEND:DAYLIGHT\nEND:VTIMEZONE\n",
        );
        assert_eq!(how, ZoneResolution::MatchedRules);
        assert_eq!(zone, Zone::Named(Tz::Australia__Sydney));
    }

    #[test]
    fn falls_back_to_fixed_standard_offset() {
        let (zone, how) = resolve(
            "BEGIN:VTIMEZONE\nTZID:Mars Colony\nBEGIN:STANDARD\nDTSTART:19700101T000000\nTZOFFSETFROM:+0317\nTZOFFSETTO:+0317\nEND:STANDARD\nEND:VTIMEZONE\n",
        );
        assert_eq!(how, ZoneResolution::FixedStandardOffset);
        assert_eq!(
            zone,
            FixedOffset::east_opt(3 * 3600 + 17 * 60)
                .map(Zone::Fixed)
                .unwrap()
        );
    }

    #[test]
    fn named_tzid_wins_over_rules() {
        let (zone, how) = resolve(
            "BEGIN:VTIMEZONE\nTZID:Europe/Berlin\nBEGIN:STANDARD\nDTSTART:19701025T030000\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nEND:STANDARD\nEND:VTIMEZONE\n",
        );
        assert_eq!(how, ZoneResolution::Named);
        assert_eq!(zone, Zone::Named(Tz::Europe__Berlin));
    }

    #[test]
    fn matches_zone_without_daylight_saving() {
        let (zone, how) = resolve(
            "BEGIN:VTIMEZONE\nTZID:India\nBEGIN:STANDARD\nDTSTART:16010101T000000\nTZOFFSETFROM:+0530\nTZOFFSETTO:+0530\nEND:STANDARD\nEND:VTIMEZONE\n",
        );
        assert_eq!(how, ZoneResolution::MatchedRules);
        assert_eq!(zone, Zone::Named(Tz::Asia__Kolkata));
    }

    #[test]
    fn indexed_zone_lookup_matches_linear_scan_priority() {
        let samples: Vec<DateTime<Utc>> = [2025, 2026]
            .iter()
            .flat_map(|y| [1, 4, 7, 10].map(|m| (*y, m)))
            .filter_map(|(y, m)| NaiveDate::from_ymd_opt(y, m, 15)?.and_hms_opt(12, 0, 0))
            .map(|n| n.and_utc())
            .collect();
        for (std_secs, dst_secs, has_trans) in [
            (-5 * 3600, Some(-4 * 3600), true),
            (0, Some(3600), true),
            (10 * 3600, Some(11 * 3600), true),
            (5 * 3600 + 1800, None, false),
            (3 * 3600 + 17 * 60, None, false),
        ] {
            let pred = |zone: Zone| {
                samples.iter().all(|s| {
                    let off = zone.offset_seconds_at(*s);
                    if !has_trans {
                        off == std_secs
                    } else {
                        off == std_secs || Some(off) == dst_secs
                    }
                })
            };
            let linear = preferred_zones_slice()
                .iter()
                .copied()
                .find(|tz| pred(Zone::Named(*tz)));
            let indexed = find_matching_zone(INDEX_BASE_YEAR, std_secs, dst_secs, has_trans, pred);
            assert_eq!(indexed, linear);
        }
    }
}
