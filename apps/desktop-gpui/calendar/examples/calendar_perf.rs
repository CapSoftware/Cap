use std::hint::black_box;
use std::time::Instant;

use cap_calendar::ics::{ParseOptions, expand, parse_calendar, parse_calendar_bytes};
use cap_calendar::{Agenda, CalendarEvent, Filter, SourceKind, Tz};
use chrono::{DateTime, Duration, TimeZone, Utc};

fn utc(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

fn median_ns(mut samples: Vec<u128>) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn bench<F, R>(name: &str, warmup: usize, runs: usize, iters: usize, mut f: F)
where
    F: FnMut() -> R,
{
    for _ in 0..warmup {
        black_box(f());
    }
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        for _ in 0..iters {
            black_box(f());
        }
        samples.push(start.elapsed().as_nanos() / iters as u128);
    }
    println!("{name},{}", median_ns(samples));
}

fn wrap_cal(body: &str) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}END:VCALENDAR\r\n")
}

fn build_agenda_events(n: usize) -> Vec<CalendarEvent> {
    let base = Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let start = base + Duration::minutes((i as i64) * 45);
        let all_day = i % 50 == 0;
        let end = if all_day {
            start + Duration::days(1)
        } else {
            start + Duration::minutes(30 + (i % 3) as i64 * 15)
        };
        out.push(CalendarEvent {
            id: format!("ev-{i}"),
            calendar_id: "work".to_string(),
            source: SourceKind::Google,
            title: format!("Meeting {i}"),
            start,
            end,
            all_day,
            ..CalendarEvent::default()
        });
    }
    out
}

fn main() {
    let opts = ParseOptions {
        calendar_id: "bench".to_string(),
        default_zone: Tz::UTC,
        ..ParseOptions::default()
    };
    let window = utc("2026-06-01T00:00:00Z")..utc("2026-06-16T00:00:00Z");

    let events_10k = build_agenda_events(10_000);
    let filter = Filter {
        hide_all_day: false,
        ..Filter::default()
    };
    let agenda = Agenda::new(events_10k.clone(), &filter);
    let mid = events_10k[5_001].start + Duration::minutes(10);
    let mid_date = mid.date_naive();
    assert!(!agenda.current(mid).is_empty());
    assert!(agenda.next(mid).is_some());
    assert!(!agenda.upcoming(mid, Duration::hours(24)).is_empty());
    assert!(!agenda.for_day(mid_date, Tz::America__New_York).is_empty());

    bench("agenda_next_10k", 5, 21, 5_000, || agenda.next(mid));
    bench("agenda_current_10k", 5, 21, 2_000, || agenda.current(mid));
    bench("agenda_upcoming_10k", 5, 21, 2_000, || {
        agenda.upcoming(mid, Duration::hours(24))
    });
    bench("agenda_for_day_utc_10k", 5, 21, 2_000, || {
        agenda.for_day(mid_date, Tz::UTC)
    });
    bench("agenda_for_day_ny_10k", 5, 21, 2_000, || {
        agenda.for_day(mid_date, Tz::America__New_York)
    });
    bench("agenda_new_10k", 2, 9, 1, || {
        Agenda::new(events_10k.clone(), &filter)
    });

    let mut expired_daily = String::new();
    for i in 0..200 {
        expired_daily.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:ed-{i}\r\nSUMMARY:Past Daily {i}\r\nDTSTART:20220101T090000Z\r\nDTEND:20220101T091500Z\r\nRRULE:FREQ=DAILY;COUNT=500\r\nEND:VEVENT\r\n"
        ));
    }
    let expired_daily_cal = parse_calendar(&wrap_cal(&expired_daily), &opts);
    assert!(expand(&expired_daily_cal, window.clone(), &[]).is_empty());
    bench("rrule_expired_count_daily_200", 2, 11, 3, || {
        expand(&expired_daily_cal, window.clone(), &[])
    });

    let mut expired_weekly = String::new();
    for i in 0..200 {
        expired_weekly.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:ew-{i}\r\nSUMMARY:Past MWF {i}\r\nDTSTART:20210104T100000Z\r\nDTEND:20210104T103000Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=400\r\nEND:VEVENT\r\n"
        ));
    }
    let expired_weekly_cal = parse_calendar(&wrap_cal(&expired_weekly), &opts);
    assert!(expand(&expired_weekly_cal, window.clone(), &[]).is_empty());
    bench("rrule_expired_count_weekly_200", 2, 11, 3, || {
        expand(&expired_weekly_cal, window.clone(), &[])
    });

    let mut expired_monthly = String::new();
    for i in 0..200 {
        expired_monthly.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:em-{i}\r\nSUMMARY:Past Monthly {i}\r\nDTSTART:20100112T140000Z\r\nDTEND:20100112T150000Z\r\nRRULE:FREQ=MONTHLY;BYDAY=2TU;COUNT=150\r\nEND:VEVENT\r\n"
        ));
    }
    let expired_monthly_cal = parse_calendar(&wrap_cal(&expired_monthly), &opts);
    assert!(expand(&expired_monthly_cal, window.clone(), &[]).is_empty());
    bench("rrule_expired_count_monthly_200", 2, 11, 3, || {
        expand(&expired_monthly_cal, window.clone(), &[])
    });

    let mut expired_hourly = String::new();
    for i in 0..50 {
        expired_hourly.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:eh-{i}\r\nSUMMARY:Past Hourly {i}\r\nDTSTART:20240101T000000Z\r\nDTEND:20240101T001500Z\r\nRRULE:FREQ=HOURLY;COUNT=2000\r\nEND:VEVENT\r\n"
        ));
    }
    let expired_hourly_cal = parse_calendar(&wrap_cal(&expired_hourly), &opts);
    assert!(expand(&expired_hourly_cal, window.clone(), &[]).is_empty());
    bench("rrule_expired_count_hourly_50", 2, 11, 3, || {
        expand(&expired_hourly_cal, window.clone(), &[])
    });

    let mut expired_until = String::new();
    for i in 0..200 {
        expired_until.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:eu-{i}\r\nSUMMARY:Past Until {i}\r\nDTSTART:20210104T100000Z\r\nDTEND:20210104T103000Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;UNTIL=20251231T235959Z\r\nEND:VEVENT\r\n"
        ));
    }
    let expired_until_cal = parse_calendar(&wrap_cal(&expired_until), &opts);
    assert!(expand(&expired_until_cal, window.clone(), &[]).is_empty());
    bench("rrule_expired_until_weekly_200", 2, 11, 5, || {
        expand(&expired_until_cal, window.clone(), &[])
    });

    let hourly_ics = wrap_cal(
        "BEGIN:VEVENT\r\nUID:hr-1\r\nSUMMARY:Hourly Check\r\nDTSTART:20210101T000000Z\r\nDTEND:20210101T001500Z\r\nRRULE:FREQ=HOURLY;COUNT=50000\r\nEND:VEVENT\r\n",
    );
    let hourly_cal = parse_calendar(&hourly_ics, &opts);
    assert!(!expand(&hourly_cal, window.clone(), &[]).is_empty());
    bench("rrule_hourly_count_50000_expand", 2, 11, 2, || {
        expand(&hourly_cal, window.clone(), &[])
    });

    let mut imp_body = String::new();
    for i in 0..200 {
        imp_body.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:imp-{i}\r\nSUMMARY:Bad {i}\r\nDTSTART:20250101T090000Z\r\nRRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30\r\nEND:VEVENT\r\n"
        ));
    }
    let imp_cal = parse_calendar(&wrap_cal(&imp_body), &opts);
    assert!(expand(&imp_cal, window.clone(), &[]).is_empty());
    bench("rrule_impossible_200_expand", 2, 9, 2, || {
        expand(&imp_cal, window.clone(), &[])
    });

    let mut active_body = String::new();
    let rules = [
        "FREQ=DAILY;COUNT=2500",
        "FREQ=WEEKLY;BYDAY=MO,WE,FR;COUNT=1200",
        "FREQ=WEEKLY;INTERVAL=2;BYDAY=TU,TH",
        "FREQ=MONTHLY;BYDAY=2TU;COUNT=200",
        "FREQ=YEARLY;BYMONTH=6;BYMONTHDAY=10",
    ];
    for i in 0..100 {
        let r = rules[i % rules.len()];
        active_body.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:rec-{i}\r\nSUMMARY:Recurring {i}\r\nDTSTART:20200106T090000Z\r\nDTEND:20200106T093000Z\r\nRRULE:{r}\r\nEND:VEVENT\r\n"
        ));
    }
    let active_cal = parse_calendar(&wrap_cal(&active_body), &opts);
    assert!(!expand(&active_cal, window.clone(), &[]).is_empty());
    bench("rrule_100_active_series_expand", 2, 11, 5, || {
        expand(&active_cal, window.clone(), &[])
    });

    let vt_outlook = wrap_cal(
        "BEGIN:VTIMEZONE\r\nTZID:Customized Time Zone\r\n\
         BEGIN:STANDARD\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=1SU;BYMONTH=11\r\nEND:STANDARD\r\n\
         BEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=2SU;BYMONTH=3\r\nEND:DAYLIGHT\r\n\
         END:VTIMEZONE\r\n",
    );
    bench("vtimezone_outlook_eastern", 3, 15, 20, || {
        parse_calendar(&vt_outlook, &opts)
    });

    let vt_unknown = wrap_cal(
        "BEGIN:VTIMEZONE\r\nTZID:Mars Colony\r\nBEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0317\r\nTZOFFSETTO:+0317\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    );
    bench("vtimezone_unknown_fallback", 3, 15, 20, || {
        parse_calendar(&vt_unknown, &opts)
    });

    let mut e2e_body = String::new();
    e2e_body.push_str(
        "BEGIN:VTIMEZONE\r\nTZID:Customized Time Zone\r\n\
         BEGIN:STANDARD\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=1SU;BYMONTH=11\r\nEND:STANDARD\r\n\
         BEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=2SU;BYMONTH=3\r\nEND:DAYLIGHT\r\n\
         END:VTIMEZONE\r\n",
    );
    e2e_body.push_str(&expired_daily);
    e2e_body.push_str(&expired_weekly);
    e2e_body.push_str(&active_body);
    let e2e_bytes = wrap_cal(&e2e_body).into_bytes();
    bench("e2e_corporate_ics_sync", 2, 11, 3, || {
        let cal = parse_calendar_bytes(&e2e_bytes, &opts);
        expand(&cal, window.clone(), &[])
    });
}
