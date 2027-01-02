use std::collections::{HashMap, HashSet};
use std::ops::Range;

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};

use super::budget::Budget;
use super::{Exclusion, ParsedCalendar, RawEvent, RawPerson};
use crate::link::{
    classify_url, event_meeting_link, find_meeting_link, max_conference_link_bytes,
    max_text_link_bytes,
};
use crate::model::{
    CalendarEvent, EventStatus, MAX_ID_BYTES, MAX_PERSON_BYTES, MAX_TEXT_BYTES, MAX_TITLE_BYTES,
    Person, Response, SourceKind, derive_self_response, is_self_email,
};
use crate::text::html_to_text;

/// Most memory the events of one feed may hold once expanded. One series with
/// huge fields can otherwise repeat them on up to a thousand occurrences.
const EXPANDED_BYTES: usize = 64 * 1024 * 1024;

pub fn expand(
    cal: &ParsedCalendar,
    window: Range<DateTime<Utc>>,
    self_emails: &[String],
) -> Vec<CalendarEvent> {
    expand_with_memory_limit(cal, window, self_emails, EXPANDED_BYTES)
}

fn expand_with_memory_limit(
    cal: &ParsedCalendar,
    window: Range<DateTime<Utc>>,
    self_emails: &[String],
    memory_limit: usize,
) -> Vec<CalendarEvent> {
    if window.start >= window.end {
        return Vec::new();
    }
    let opts = &cal.options;
    let mut budget = cal.budget;
    let mut overrides: HashMap<&str, Vec<&RawEvent>> = HashMap::new();
    let mut masters: Vec<&RawEvent> = Vec::new();
    for event in &cal.events {
        if event.recurrence_id.is_some() {
            overrides.entry(event.uid.as_str()).or_default().push(event);
        } else {
            masters.push(event);
        }
    }
    let builder = Builder {
        calendar_id: &opts.calendar_id,
        self_emails,
    };
    let keep = |status: EventStatus| status != EventStatus::Cancelled || opts.include_cancelled;
    let overlaps =
        |start: DateTime<Utc>, end: DateTime<Utc>| start < window.end && end > window.start;

    let mut out: Vec<CalendarEvent> = Vec::new();
    let mut memory_left = memory_limit;
    if opts.max_instances_per_series > 0 {
        for master in masters {
            let room = opts.max_events.saturating_sub(out.len());
            if room == 0 {
                break;
            }
            if !keep(master.status) {
                continue;
            }
            let master_overrides = overrides.get(master.uid.as_str()).map(Vec::as_slice);
            let recurring = master.is_recurring() || master_overrides.is_some();

            if !master.is_recurring() {
                let start = master.start_utc();
                let end = master.end_for(master.start_wall, start);
                if !overlaps(start, end)
                    || master_overrides.is_some_and(|list| {
                        list.iter().any(|o| {
                            o.recurrence_id
                                .is_some_and(|r| r.timestamp() == start.timestamp())
                        })
                    })
                    || exdate_matches(&master.exdates, master.start_wall, start)
                {
                    continue;
                }
                let template = builder.template(master);
                let weight = template.approx_bytes();
                if weight > memory_left {
                    continue;
                }
                let original = recurring.then_some(start);
                out.push(builder.occurrence(&template, master, start, end, original));
                memory_left -= weight;
                continue;
            }

            let max_bytes = builder.max_template_bytes(master);
            let max_cap = opts.max_instances_per_series.min(room);
            let mut template: Option<(CalendarEvent, usize)> = None;
            let initial_cap = if max_bytes > memory_left {
                let tpl = builder.template(master);
                let weight = tpl.approx_bytes();
                debug_assert!(weight <= max_bytes);
                let fit = max_cap.min(memory_left / weight);
                if fit == 0 {
                    continue;
                }
                template = Some((tpl, weight));
                fit
            } else {
                max_cap
            };

            let replaced: HashSet<i64> = master_overrides
                .map(|list| {
                    list.iter()
                        .filter_map(|o| o.recurrence_id.map(|r| r.timestamp()))
                        .collect()
                })
                .unwrap_or_default();
            let excluded = Excluded::new(master);
            let skip = |wall: NaiveDateTime, start: DateTime<Utc>| {
                replaced.contains(&start.timestamp()) || excluded.contains(wall, start)
            };
            let hits = occurrences(master, &window, initial_cap, &skip, &mut budget, || {
                if let Some((_, weight)) = &template {
                    return max_cap.min(memory_left / *weight);
                }
                let tpl = builder.template(master);
                let weight = tpl.approx_bytes();
                debug_assert!(weight <= max_bytes);
                let fit = max_cap.min(memory_left / weight);
                template = Some((tpl, weight));
                fit
            });
            if let Some((template, weight)) = template {
                for (wall, start) in hits {
                    let end = master.end_for(wall, start);
                    let original = recurring.then_some(start);
                    out.push(builder.occurrence(&template, master, start, end, original));
                    memory_left -= weight;
                }
            }
        }
    }
    let cancelled_series: HashSet<&str> = cal
        .events
        .iter()
        .filter(|e| e.recurrence_id.is_none() && !keep(e.status))
        .map(|e| e.uid.as_str())
        .collect();
    'overrides: for (uid, list) in overrides {
        if cancelled_series.contains(uid) {
            continue;
        }
        for event in list {
            if out.len() >= opts.max_events {
                break 'overrides;
            }
            if !keep(event.status) {
                continue;
            }
            let start = event.start_utc();
            let end = event.end_for(event.start_wall, start);
            if overlaps(start, end) {
                let template = builder.template(event);
                let weight = template.approx_bytes();
                if weight > memory_left {
                    continue;
                }
                memory_left -= weight;
                out.push(builder.occurrence(&template, event, start, end, event.recurrence_id));
            }
        }
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    out.truncate(opts.max_events);
    let mut seen: HashMap<String, usize> = HashMap::new();
    for event in &mut out {
        let count = seen.entry(event.id.clone()).or_insert(0);
        *count += 1;
        if *count > 1 {
            event.id = format!("{}#{}", event.id, count);
        }
    }
    out
}

fn exdate_matches(exdates: &[Exclusion], wall: NaiveDateTime, start: DateTime<Utc>) -> bool {
    exdates.iter().any(|ex| match ex {
        Exclusion::Instant(i) => *i == start,
        Exclusion::Day(d) => *d == wall.date(),
    })
}

struct Excluded {
    instants: HashSet<DateTime<Utc>>,
    days: HashSet<NaiveDate>,
}

impl Excluded {
    fn new(event: &RawEvent) -> Self {
        let mut instants = HashSet::new();
        let mut days = HashSet::new();
        for ex in &event.exdates {
            match ex {
                Exclusion::Instant(i) => {
                    instants.insert(*i);
                }
                Exclusion::Day(d) => {
                    days.insert(*d);
                }
            }
        }
        Self { instants, days }
    }

    fn contains(&self, wall: NaiveDateTime, start: DateTime<Utc>) -> bool {
        (!self.instants.is_empty() && self.instants.contains(&start))
            || (!self.days.is_empty() && self.days.contains(&wall.date()))
    }
}

fn occurrences(
    event: &RawEvent,
    window: &Range<DateTime<Utc>>,
    max_cap: usize,
    skip: &impl Fn(NaiveDateTime, DateTime<Utc>) -> bool,
    budget: &mut Budget,
    on_first_hit: impl FnOnce() -> usize,
) -> Vec<(NaiveDateTime, DateTime<Utc>)> {
    let wanted = |wall: NaiveDateTime, utc: DateTime<Utc>| {
        !skip(wall, utc) && utc < window.end && event.end_for(wall, utc) > window.start
    };
    let start = event.start_utc();
    let mut found = Vec::new();
    let mut cap = max_cap;
    let mut init = Some(on_first_hit);
    let mut ensure_cap = |cap: &mut usize| -> bool {
        if let Some(f) = init.take() {
            *cap = f();
        }
        *cap > 0
    };
    if wanted(event.start_wall, start) {
        if !ensure_cap(&mut cap) {
            return found;
        }
        found.push((event.start_wall, start));
    }
    if let Some(rule) = &event.rule {
        let margin = Duration::days(2);
        let wall_end = event
            .zone
            .from_utc(window.end)
            .checked_add_signed(margin)
            .unwrap_or(NaiveDateTime::MAX);
        let anchor_checked = event
            .zone
            .from_utc(window.start)
            .checked_sub_signed(event.span.upper_bound())
            .and_then(|a| a.checked_sub_signed(margin));
        let ended_before_window =
            anchor_checked.is_some_and(|a| rule.until().is_some_and(|until| until < a));
        if !ended_before_window {
            let anchor = anchor_checked.unwrap_or(event.start_wall);
            let mut in_window = 0usize;
            for wall in rule.walls(event.start_wall, anchor, budget) {
                if wall > wall_end || in_window >= cap {
                    break;
                }
                let utc = event.zone.to_utc(wall);
                if utc == start || !wanted(wall, utc) {
                    continue;
                }
                if !ensure_cap(&mut cap) {
                    return Vec::new();
                }
                if in_window >= cap {
                    break;
                }
                in_window += 1;
                found.push((wall, utc));
            }
        }
    }
    for &r in &event.rdates {
        let wall = event.zone.from_utc(r);
        if wanted(wall, r) {
            if !ensure_cap(&mut cap) {
                return Vec::new();
            }
            found.push((wall, r));
        }
    }
    if found.len() > 1 {
        found.sort_by_key(|(_, utc)| *utc);
        found.dedup_by_key(|(_, utc)| *utc);
    }
    found.truncate(cap);
    found
}

fn occurrence_key(start: DateTime<Utc>, all_day: bool) -> String {
    if all_day {
        start.format("%Y%m%d").to_string()
    } else {
        start.format("%Y%m%dT%H%M%SZ").to_string()
    }
}

struct Builder<'a> {
    calendar_id: &'a str,
    self_emails: &'a [String],
}

impl Builder<'_> {
    fn max_template_bytes(&self, raw: &RawEvent) -> usize {
        let opt_len = |s: &Option<String>| s.as_ref().map_or(0, String::len);
        let link_max = max_conference_link_bytes(&raw.conference).max(max_text_link_bytes(
            [
                &raw.location,
                &raw.description,
                &raw.alt_description,
                &raw.url,
            ]
            .into_iter()
            .filter_map(|text| text.as_deref()),
        ));
        let person_max = MAX_PERSON_BYTES * 2 + 48;
        let has_desc = raw.description.is_some() || raw.alt_description.is_some();
        256usize
            .saturating_add(raw.uid.len().min(MAX_ID_BYTES))
            .saturating_add(self.calendar_id.len())
            .saturating_add(raw.title.len().min(MAX_TITLE_BYTES))
            .saturating_add(opt_len(&raw.location).min(MAX_TEXT_BYTES))
            .saturating_add(if has_desc { MAX_TEXT_BYTES } else { 0 })
            .saturating_add(opt_len(&raw.url).min(MAX_TEXT_BYTES))
            .saturating_add(link_max)
            .saturating_add(if raw.organizer.is_some() {
                person_max
            } else {
                0
            })
            .saturating_add(raw.attendees.len().saturating_mul(person_max))
    }

    fn person(&self, raw: &RawPerson) -> Person {
        Person {
            name: raw.name.clone(),
            email: raw.email.clone(),
            is_self: is_self_email(raw.email.as_deref(), self.self_emails),
            response: raw.response,
        }
    }

    /// Everything about `raw` that every occurrence shares, held to the
    /// event limits, with the series uid as its id. Built once per series.
    fn template(&self, raw: &RawEvent) -> CalendarEvent {
        let organizer = raw.organizer.as_ref().map(|o| self.person(o));
        let mut attendees: Vec<Person> = Vec::with_capacity(raw.attendees.len());
        let mut emails: HashSet<String> = HashSet::with_capacity(raw.attendees.len());
        for person in raw.attendees.iter().map(|a| self.person(a)) {
            let duplicate = person
                .email
                .as_deref()
                .is_some_and(|email| !emails.insert(email.to_ascii_lowercase()));
            if !duplicate {
                attendees.push(person);
            }
        }
        let self_response = derive_self_response(organizer.as_ref(), &attendees, Response::Unknown);
        let link = event_meeting_link(
            &raw.conference,
            raw.location.as_deref(),
            raw.description.as_deref(),
            None,
        )
        .or_else(|| raw.alt_description.as_deref().and_then(find_meeting_link))
        .or_else(|| raw.url.as_deref().and_then(classify_url));
        let description = raw.description.clone().or_else(|| {
            raw.alt_description
                .as_deref()
                .map(html_to_text)
                .filter(|d| !d.trim().is_empty())
        });
        CalendarEvent {
            id: raw.uid.clone(),
            series_id: None,
            calendar_id: self.calendar_id.to_string(),
            source: SourceKind::Ics,
            title: raw.title.clone(),
            start: DateTime::<Utc>::MIN_UTC,
            end: DateTime::<Utc>::MIN_UTC,
            all_day: raw.all_day,
            location: raw.location.clone(),
            description,
            organizer,
            attendees,
            self_response,
            link,
            status: raw.status,
            web_url: raw
                .url
                .clone()
                .filter(|u| u.starts_with("https://") || u.starts_with("http://")),
            free: raw.free,
        }
        .bounded()
    }

    fn occurrence(
        &self,
        template: &CalendarEvent,
        raw: &RawEvent,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        original: Option<DateTime<Utc>>,
    ) -> CalendarEvent {
        // The template's id is the series uid, already held to the id limit.
        let uid = &template.id;
        let id = match original {
            Some(original) => format!("{uid}_{}", occurrence_key(original, raw.all_day)),
            None => uid.clone(),
        };
        CalendarEvent {
            id,
            series_id: original.map(|_| uid.clone()),
            start,
            end,
            ..template.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::ics::{ParseOptions, parse_calendar};

    #[test]
    fn oversized_counted_series_stops_early_without_draining_budget_for_later_small_series() {
        let large_desc = "x".repeat(MAX_TEXT_BYTES);
        let filler_desc = "y".repeat(2_000);
        let feed = format!(
            concat!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n",
                "BEGIN:VEVENT\r\nUID:filler\r\nSUMMARY:Filler\r\n",
                "DTSTART:20260315T090000Z\r\nDTEND:20260315T093000Z\r\n",
                "DESCRIPTION:{filler_desc}\r\nEND:VEVENT\r\n",
                "BEGIN:VEVENT\r\nUID:huge-counted\r\nSUMMARY:Huge Counted\r\n",
                "DTSTART:19800101T090000Z\r\nDTEND:19800101T093000Z\r\n",
                "RRULE:FREQ=HOURLY;COUNT=1000000\r\n",
                "DESCRIPTION:{large_desc}\r\nEND:VEVENT\r\n",
                "BEGIN:VEVENT\r\nUID:small-series\r\nSUMMARY:Small Series\r\n",
                "DTSTART:20260316T100000Z\r\nDTEND:20260316T103000Z\r\n",
                "RRULE:FREQ=DAILY;COUNT=2\r\nEND:VEVENT\r\n",
                "END:VCALENDAR\r\n",
            ),
            filler_desc = filler_desc,
            large_desc = large_desc,
        );
        let cal = parse_calendar(&feed, &ParseOptions::default());
        let win_start = Utc.with_ymd_and_hms(2026, 3, 14, 0, 0, 0).unwrap();
        let win_end = Utc.with_ymd_and_hms(2026, 3, 28, 0, 0, 0).unwrap();

        let filler_weight = expand_with_memory_limit(&cal, win_start..win_end, &[], EXPANDED_BYTES)
            .iter()
            .find(|e| e.title == "Filler")
            .unwrap()
            .approx_bytes();
        let tight_limit = filler_weight + 1_500;
        let events = expand_with_memory_limit(&cal, win_start..win_end, &[], tight_limit);

        let titles: Vec<&str> = events.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, vec!["Filler", "Small Series", "Small Series"]);
    }

    fn expand_daily_series(properties: &str) -> Vec<CalendarEvent> {
        let feed = format!(
            concat!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:series\r\n",
                "DTSTART:20260316T100000Z\r\nDTEND:20260316T103000Z\r\n",
                "RRULE:FREQ=DAILY;COUNT=2\r\n{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            ),
            properties,
        );
        let cal = parse_calendar(&feed, &ParseOptions::default());
        let builder = Builder {
            calendar_id: &cal.options.calendar_id,
            self_emails: &[],
        };
        let raw = &cal.events[0];
        let weight = builder.template(raw).approx_bytes();
        let bound = builder.max_template_bytes(raw);
        assert!(weight <= bound, "{weight} > {bound}");
        let start = Utc.with_ymd_and_hms(2026, 3, 14, 0, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 3, 28, 0, 0, 0).unwrap();
        expand(&cal, start..end, &[])
    }

    #[test]
    fn recurring_event_with_non_ascii_conference_url_expands() {
        let uri = format!("https://example.com/{}", "é".repeat(100));
        let events = expand_daily_series(&format!("CONFERENCE;VALUE=URI;FEATURE=VIDEO:{uri}"));

        assert_eq!(events.len(), 2);
        let expected = format!("https://example.com/{}", "%C3%A9".repeat(100));
        for event in events {
            assert_eq!(event.link.unwrap().url, expected);
        }
    }

    #[test]
    fn template_bound_covers_links_that_grow_when_serialized() {
        let teams_path = "é".repeat(1_000);
        let teams = format!("https://teams.microsoft.com/l/meetup-join/{teams_path}");
        let sources = [
            format!("https://{}example.com/", "㍿.".repeat(1_000)),
            format!("https://{}zoom.us/j/123456789", "㌖.".repeat(1_000)),
            format!("https://zoom.us/j/123456789?utm_a=b&{}", "(".repeat(2_000)),
            format!(
                "https://zoom.us/j/123456789?utm_a=b&{}",
                "%FF".repeat(2_000)
            ),
            format!("msteams:/l/meetup-join/{teams_path}"),
            format!("https://www.google.com/url?q={teams}"),
            teams,
        ];
        for source in &sources {
            for property in ["CONFERENCE;VALUE=URI;FEATURE=VIDEO", "LOCATION", "URL"] {
                let events = expand_daily_series(&format!("{property}:{source}"));
                assert_eq!(events.len(), 2);
                if property.starts_with("CONFERENCE") && source.starts_with("https://") {
                    assert!(events[0].link.is_some(), "{source}");
                }
            }
        }
    }
}
