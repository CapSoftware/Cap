use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::link::Provider;
use crate::model::{CalendarEvent, SourceKind};
use crate::text::normalize_title;

pub const DEFAULT_LEAD: Duration = Duration::seconds(60);
pub const MAX_LEAD: Duration = Duration::minutes(15);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub hide_declined: bool,
    pub hide_all_day: bool,
    pub hide_without_participants: bool,
    pub hidden_calendar_ids: HashSet<String>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            hide_declined: true,
            hide_all_day: true,
            hide_without_participants: false,
            hidden_calendar_ids: HashSet::new(),
        }
    }
}

impl Filter {
    pub fn allows(&self, event: &CalendarEvent) -> bool {
        !event.is_cancelled()
            && !(self.hide_declined && event.is_declined())
            && !(self.hide_all_day && event.all_day)
            && !(self.hide_without_participants && !event.has_participants())
            && !self.hidden_calendar_ids.contains(&event.calendar_id)
    }
}

fn source_rank(source: SourceKind) -> u8 {
    match source {
        SourceKind::Google | SourceKind::Microsoft => 3,
        SourceKind::System => 2,
        SourceKind::Ics => 1,
    }
}

fn richness(e: &CalendarEvent) -> (u8, bool, usize, bool) {
    (
        source_rank(e.source),
        e.link.is_some(),
        e.attendees.len(),
        e.description.is_some(),
    )
}

fn fill_missing(keep: &mut CalendarEvent, other: CalendarEvent) {
    if keep.link.is_none() {
        keep.link = other.link;
    }
    if keep.location.is_none() {
        keep.location = other.location;
    }
    if keep.description.is_none() {
        keep.description = other.description;
    }
    if keep.web_url.is_none() {
        keep.web_url = other.web_url;
    }
    if keep.attendees.is_empty() {
        keep.attendees = other.attendees;
    }
    if keep.organizer.is_none() {
        keep.organizer = other.organizer;
    }
}

#[derive(Hash, PartialEq, Eq)]
enum DedupKey {
    Meeting {
        provider: Provider,
        id: String,
        start: i64,
    },
    Title {
        title: String,
        start: i64,
        all_day: bool,
    },
}

fn push_dedup_keys(e: &CalendarEvent, out: &mut Vec<DedupKey>) {
    out.clear();
    let start = e.start.timestamp();
    if let Some(link) = &e.link
        && let Some(id) = &link.meeting_id
    {
        out.push(DedupKey::Meeting {
            provider: link.provider,
            id: id.to_ascii_lowercase(),
            start,
        });
    }
    let title = normalize_title(&e.title);
    if !title.is_empty() {
        out.push(DedupKey::Title {
            title,
            start,
            all_day: e.all_day,
        });
    }
}

pub fn dedupe(events: Vec<CalendarEvent>) -> Vec<CalendarEvent> {
    let mut unique: Vec<CalendarEvent> = Vec::with_capacity(events.len());
    let mut ids: HashMap<(SourceKind, String, String), usize> =
        HashMap::with_capacity(events.len());
    for event in events {
        let id_key = (event.source, event.calendar_id.clone(), event.id.clone());
        match ids.get(&id_key) {
            Some(&i) => unique[i] = event,
            None => {
                ids.insert(id_key, unique.len());
                unique.push(event);
            }
        }
    }
    let n = unique.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut owner: HashMap<DedupKey, usize> = HashMap::with_capacity(n * 2);
    let mut keys = Vec::with_capacity(2);
    let mut had_union = false;
    for (i, event) in unique.iter().enumerate() {
        push_dedup_keys(event, &mut keys);
        for key in keys.drain(..) {
            match owner.get(&key) {
                Some(&j) => {
                    if union(&mut parent, i, j) {
                        had_union = true;
                    }
                }
                None => {
                    owner.insert(key, i);
                }
            }
        }
    }
    if !had_union {
        unique.sort_by(compare_events);
        return unique;
    }
    let mut counts = vec![0usize; n];
    for i in 0..n {
        let r = root(&mut parent, i);
        counts[r] += 1;
    }
    let mut out: Vec<CalendarEvent> = Vec::with_capacity(n);
    let mut multi: HashMap<usize, Vec<CalendarEvent>> = HashMap::new();
    for (i, event) in unique.into_iter().enumerate() {
        let r = root(&mut parent, i);
        if counts[r] == 1 {
            out.push(event);
        } else {
            multi
                .entry(r)
                .or_insert_with(|| Vec::with_capacity(counts[r]))
                .push(event);
        }
    }
    for group in multi.into_values() {
        if let Some(merged) = merge_group(group) {
            out.push(merged);
        }
    }
    out.sort_by(compare_events);
    out
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn union(parent: &mut [usize], a: usize, b: usize) -> bool {
    let (a, b) = (root(parent, a), root(parent, b));
    if a != b {
        parent[a.max(b)] = a.min(b);
        true
    } else {
        false
    }
}

fn source_order(source: SourceKind) -> u8 {
    match source {
        SourceKind::Google => 0,
        SourceKind::Microsoft => 1,
        SourceKind::System => 2,
        SourceKind::Ics => 3,
    }
}

fn merge_group(mut group: Vec<CalendarEvent>) -> Option<CalendarEvent> {
    group.sort_by(|a, b| {
        richness(b)
            .cmp(&richness(a))
            .then_with(|| source_order(a.source).cmp(&source_order(b.source)))
            .then_with(|| a.calendar_id.cmp(&b.calendar_id))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut members = group.into_iter();
    let mut keep = members.next()?;
    for other in members {
        fill_missing(&mut keep, other);
    }
    Some(keep)
}

fn preference(e: &CalendarEvent) -> (bool, usize) {
    (e.link.is_some(), e.other_participants())
}

fn compare_events(a: &CalendarEvent, b: &CalendarEvent) -> Ordering {
    a.start
        .cmp(&b.start)
        .then_with(|| preference(b).cmp(&preference(a)))
        .then_with(|| a.end.cmp(&b.end))
        .then_with(|| a.title.cmp(&b.title))
        .then_with(|| a.id.cmp(&b.id))
        .then_with(|| a.calendar_id.cmp(&b.calendar_id))
        .then_with(|| source_order(a.source).cmp(&source_order(b.source)))
}

fn effective_end(e: &CalendarEvent) -> DateTime<Utc> {
    if e.end > e.start {
        e.end
    } else {
        e.start
            .checked_add_signed(Duration::minutes(1))
            .unwrap_or(e.start)
    }
}

fn fire_time(e: &CalendarEvent, lead: Duration) -> DateTime<Utc> {
    e.start.checked_sub_signed(lead).unwrap_or(e.start)
}

#[derive(Clone, Debug, Default)]
pub struct Agenda {
    events: Vec<CalendarEvent>,
    timed_indices: Vec<usize>,
    timed_starts: Vec<DateTime<Utc>>,
    timed_ends: Vec<DateTime<Utc>>,
    timed_prefix_max_end: Vec<DateTime<Utc>>,
    all_day_indices: Vec<usize>,
    all_day_starts: Vec<NaiveDate>,
    all_day_prefix_max_end: Vec<NaiveDate>,
}

impl PartialEq for Agenda {
    fn eq(&self, other: &Self) -> bool {
        self.events == other.events
    }
}

impl Agenda {
    /// `events` are every source's own copies, not yet deduped: a hidden
    /// calendar drops only its copy, so a meeting also on a shown calendar
    /// stays. The other filters judge the merged meeting, which knows the
    /// most about it (a decline, its guests).
    pub fn new(events: Vec<CalendarEvent>, filter: &Filter) -> Self {
        let shown = events
            .into_iter()
            .filter(|e| !filter.hidden_calendar_ids.contains(&e.calendar_id))
            .collect();
        let events: Vec<CalendarEvent> = dedupe(shown)
            .into_iter()
            .filter(|e| filter.allows(e))
            .collect();
        let mut timed_indices = Vec::with_capacity(events.len());
        let mut timed_starts = Vec::with_capacity(events.len());
        let mut timed_ends = Vec::with_capacity(events.len());
        let mut timed_prefix_max_end: Vec<DateTime<Utc>> = Vec::with_capacity(events.len());
        let mut all_day_indices = Vec::new();
        let mut all_day_starts = Vec::new();
        let mut all_day_prefix_max_end: Vec<NaiveDate> = Vec::new();
        for (idx, event) in events.iter().enumerate() {
            if event.all_day {
                let first = event.start.date_naive();
                let last = event.end.date_naive().max(first);
                let max_end = all_day_prefix_max_end
                    .last()
                    .copied()
                    .map_or(last, |prev| prev.max(last));
                all_day_indices.push(idx);
                all_day_starts.push(first);
                all_day_prefix_max_end.push(max_end);
            } else {
                let end = effective_end(event);
                let max_end = timed_prefix_max_end
                    .last()
                    .copied()
                    .map_or(end, |prev| prev.max(end));
                timed_indices.push(idx);
                timed_starts.push(event.start);
                timed_ends.push(end);
                timed_prefix_max_end.push(max_end);
            }
        }
        Self {
            events,
            timed_indices,
            timed_starts,
            timed_ends,
            timed_prefix_max_end,
            all_day_indices,
            all_day_starts,
            all_day_prefix_max_end,
        }
    }

    pub fn events(&self) -> &[CalendarEvent] {
        &self.events
    }

    pub fn current(&self, now: DateTime<Utc>) -> Vec<&CalendarEvent> {
        let hi = self.timed_starts.partition_point(|&start| start <= now);
        let lo = self.timed_prefix_max_end[..hi].partition_point(|&max_end| max_end <= now);
        let mut out = Vec::with_capacity(hi - lo);
        for (&idx, &end) in self.timed_indices[lo..hi]
            .iter()
            .zip(&self.timed_ends[lo..hi])
        {
            if now < end {
                out.push(&self.events[idx]);
            }
        }
        if out.len() > 1 {
            out.sort_by(|a, b| {
                b.start
                    .cmp(&a.start)
                    .then_with(|| preference(b).cmp(&preference(a)))
            });
        }
        out
    }

    pub fn next(&self, now: DateTime<Utc>) -> Option<&CalendarEvent> {
        let pos = self.timed_starts.partition_point(|&start| start <= now);
        self.timed_indices.get(pos).map(|&idx| &self.events[idx])
    }

    pub fn upcoming(&self, now: DateTime<Utc>, horizon: Duration) -> Vec<&CalendarEvent> {
        let until = now
            .checked_add_signed(horizon)
            .unwrap_or(DateTime::<Utc>::MAX_UTC);
        let hi = self.timed_starts.partition_point(|&start| start < until);
        let lo = self.timed_prefix_max_end[..hi].partition_point(|&max_end| max_end <= now);
        let mut out = Vec::with_capacity(hi - lo);
        for (&idx, &end) in self.timed_indices[lo..hi]
            .iter()
            .zip(&self.timed_ends[lo..hi])
        {
            if end > now {
                out.push(&self.events[idx]);
            }
        }
        out
    }

    pub fn for_day(&self, date: NaiveDate, tz: Tz) -> Vec<&CalendarEvent> {
        let day_start = local_midnight(date, tz);
        let day_end = date
            .succ_opt()
            .map_or(DateTime::<Utc>::MAX_UTC, |d| local_midnight(d, tz));
        let t_hi = self.timed_starts.partition_point(|&start| start < day_end);
        let t_lo =
            self.timed_prefix_max_end[..t_hi].partition_point(|&max_end| max_end <= day_start);
        let a_hi = self.all_day_starts.partition_point(|&first| first <= date);
        let a_lo = self.all_day_prefix_max_end[..a_hi].partition_point(|&max_end| max_end < date);
        let timed_slice = &self.timed_indices[t_lo..t_hi];
        let timed_ends = &self.timed_ends[t_lo..t_hi];
        let all_day_slice = &self.all_day_indices[a_lo..a_hi];
        let mut out = Vec::with_capacity(timed_slice.len() + all_day_slice.len());
        let mut ti = 0;
        let mut ai = 0;
        while ti < timed_slice.len() || ai < all_day_slice.len() {
            let take_timed = match (timed_slice.get(ti), all_day_slice.get(ai)) {
                (Some(&t_idx), Some(&a_idx)) => t_idx < a_idx,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if take_timed {
                if timed_ends[ti] > day_start {
                    out.push(&self.events[timed_slice[ti]]);
                }
                ti += 1;
            } else {
                let event = &self.events[all_day_slice[ai]];
                ai += 1;
                let first = event.start.date_naive();
                let last = event.end.date_naive();
                if first <= date && (date < last || (first == last && first == date)) {
                    out.push(event);
                }
            }
        }
        out
    }
}

fn local_midnight(date: NaiveDate, tz: Tz) -> DateTime<Utc> {
    let naive = date.and_time(NaiveTime::MIN);
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| crate::tz::Zone::Named(tz).to_utc(naive))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reminder {
    pub key: String,
    pub fire_at: DateTime<Utc>,
    pub event: CalendarEvent,
}

pub fn reminder_key(event: &CalendarEvent) -> String {
    format!(
        "{}|{}|{}",
        event.calendar_id,
        event.id,
        event.start.timestamp()
    )
}

fn remindable(e: &CalendarEvent) -> bool {
    !e.all_day && !e.is_cancelled() && !e.is_declined()
}

fn clamp_lead(lead: Duration) -> Duration {
    lead.clamp(Duration::zero(), MAX_LEAD)
}

pub fn due_reminders(
    events: &[CalendarEvent],
    now: DateTime<Utc>,
    lead: Duration,
    already_notified: &HashSet<String>,
) -> Vec<Reminder> {
    let lead = clamp_lead(lead);
    let mut out: Vec<Reminder> = events
        .iter()
        .filter(|e| remindable(e))
        .filter(|e| fire_time(e, lead) <= now && now < effective_end(e))
        .filter_map(|e| {
            let key = reminder_key(e);
            (!already_notified.contains(&key)).then(|| Reminder {
                key,
                fire_at: fire_time(e, lead),
                event: e.clone(),
            })
        })
        .collect();
    out.sort_by(|a, b| compare_events(&a.event, &b.event));
    out.dedup_by(|a, b| a.key == b.key);
    out
}

pub fn next_wake(
    events: &[CalendarEvent],
    now: DateTime<Utc>,
    lead: Duration,
) -> Option<DateTime<Utc>> {
    let lead = clamp_lead(lead);
    events
        .iter()
        .filter(|e| remindable(e))
        .map(|e| fire_time(e, lead))
        .filter(|fire| *fire > now)
        .min()
}
