use std::hint::black_box;
use std::time::Instant;

use cap_calendar::ics::{ParseOptions, expand, parse_calendar};
use chrono::{Duration, TimeZone, Utc};

fn make_multiyear_ics(
    historical_oneoffs: usize,
    ended_series: usize,
    active_events: usize,
) -> String {
    let mut out = String::from(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\n",
    );
    let base = Utc.with_ymd_and_hms(2022, 1, 3, 14, 0, 0).unwrap();
    let html_desc = "<p>Hi team,</p><p>Join our quarterly planning call on <a href=\"https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc123/0?context=%7b%22Tid%22%3a%22123%22%7d\">Microsoft Teams</a> or review the <a href=\"https://docs.example.com/q4-roadmap\">roadmap doc</a> beforehand.</p><ul><li>Metrics review</li><li>Q3 retrospective</li><li>Action items</li></ul>";

    for i in 0..historical_oneoffs {
        let dt = base + Duration::hours((i as i64) * 10);
        let end = dt + Duration::minutes(45);
        out.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:hist-{i}@corp.example\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Project Sync #{i}\r\nLOCATION:Conference Room B / Zoom\r\nX-ALT-DESC;FMTTYPE=text/html:{html_desc}\r\nORGANIZER;CN=Alice Lead:mailto:alice@corp.example\r\nATTENDEE;CN=Bob;PARTSTAT=ACCEPTED:mailto:bob@corp.example\r\nATTENDEE;CN=Carol;PARTSTAT=ACCEPTED:mailto:carol@corp.example\r\nATTENDEE;CN=Dan;PARTSTAT=TENTATIVE:mailto:dan@corp.example\r\nATTENDEE;CN=Me;PARTSTAT=ACCEPTED:mailto:me@corp.example\r\nEND:VEVENT\r\n",
            dt.format("%Y%m%dT%H%M%SZ"),
            end.format("%Y%m%dT%H%M%SZ"),
        ));
    }

    for i in 0..ended_series {
        let dt = base + Duration::days((i as i64) * 3);
        let end = dt + Duration::minutes(30);
        let until = dt + Duration::days(180);
        out.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:ended-{i}@corp.example\r\nDTSTART:{}\r\nDTEND:{}\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR;UNTIL={}\r\nSUMMARY:Old Sprint Standup #{i}\r\nDESCRIPTION:Join Zoom Meeting https://us02web.zoom.us/j/81234567890?pwd=abc\r\nORGANIZER;CN=Alice:mailto:alice@corp.example\r\nATTENDEE;CN=Me;PARTSTAT=ACCEPTED:mailto:me@corp.example\r\nEND:VEVENT\r\n",
            dt.format("%Y%m%dT%H%M%SZ"),
            end.format("%Y%m%dT%H%M%SZ"),
            until.format("%Y%m%dT%H%M%SZ"),
        ));
    }

    let now = Utc.with_ymd_and_hms(2026, 3, 15, 14, 0, 0).unwrap();
    for i in 0..active_events {
        let dt = now + Duration::hours((i as i64) * 8);
        let end = dt + Duration::minutes(30);
        out.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:active-{i}@corp.example\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:Upcoming Meeting #{i}\r\nDESCRIPTION:Join https://meet.google.com/abc-defg-hij\r\nORGANIZER;CN=Alice:mailto:alice@corp.example\r\nATTENDEE;CN=Me;PARTSTAT=ACCEPTED:mailto:me@corp.example\r\nEND:VEVENT\r\n",
            dt.format("%Y%m%dT%H%M%SZ"),
            end.format("%Y%m%dT%H%M%SZ"),
        ));
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

fn measure(label: &str, iters: usize, mut f: impl FnMut()) {
    f();
    let mut times = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = Instant::now();
        f();
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.total_cmp(b));
    println!(
        "{label:<40} median={:8.3} ms  best={:8.3} ms",
        times[times.len() / 2],
        times[0]
    );
}

fn main() {
    let opts = ParseOptions::default();
    let win_start = Utc.with_ymd_and_hms(2026, 3, 14, 0, 0, 0).unwrap();
    let win_end = Utc.with_ymd_and_hms(2026, 3, 28, 0, 0, 0).unwrap();
    let self_emails = vec!["me@corp.example".to_string()];

    let ics_1k = make_multiyear_ics(1_000, 100, 25);
    let parsed_1k = parse_calendar(&ics_1k, &opts);
    let ics_3k = make_multiyear_ics(3_000, 300, 30);
    let parsed_3k = parse_calendar(&ics_3k, &opts);
    let ics_5k = make_multiyear_ics(5_000, 500, 30);
    let parsed_5k = parse_calendar(&ics_5k, &opts);

    measure("expand_1k_hist_100_ended_25_active", 11, || {
        black_box(expand(
            black_box(&parsed_1k),
            win_start..win_end,
            &self_emails,
        ));
    });
    measure("expand_3k_hist_300_ended_30_active", 9, || {
        black_box(expand(
            black_box(&parsed_3k),
            win_start..win_end,
            &self_emails,
        ));
    });
    measure("expand_5k_hist_500_ended_30_active", 7, || {
        black_box(expand(
            black_box(&parsed_5k),
            win_start..win_end,
            &self_emails,
        ));
    });
    measure("parse_plus_expand_3k_multiyear_ics", 7, || {
        let parsed = parse_calendar(black_box(&ics_3k), &opts);
        black_box(expand(&parsed, win_start..win_end, &self_emails));
    });
}
