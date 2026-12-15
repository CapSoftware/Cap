use cap_calendar::ics::{ParseOptions, expand, parse_calendar};
use std::{fmt::Write, hint::black_box, time::Instant};

fn main() {
    for active in [60, 3000] {
        measure(active);
    }
}
fn measure(active: usize) {
    let mut feed = String::from("BEGIN:VCALENDAR\r\n");
    for i in 0..3000 {
        let year = if i < active { 2026 } else { 2024 };
        write!(feed, "BEGIN:VEVENT\r\nUID:item-{i}\r\nDTSTART:{year}1205T120000Z\r\nSUMMARY:Planning {i}\r\nATTENDEE:mailto:alex@example.com\r\nDESCRIPTION:Review the roadmap and assign owners. Join https://meet.google.com/abc-defg-hij\r\nEND:VEVENT\r\n").unwrap();
    }
    feed.push_str("END:VCALENDAR\r\n");
    let cal = parse_calendar(&feed, &ParseOptions::default());
    assert_eq!(cal.component_count(), 3000);
    let window = "2026-12-01T00:00:00Z".parse().unwrap().."2026-12-16T00:00:00Z".parse().unwrap();
    let events = expand(&cal, window.clone(), &[]);
    assert_eq!(events.len(), active);
    println!("{}", serde_json::to_string(&events).unwrap());
    let mut samples = [std::time::Duration::ZERO; 11];
    for elapsed in &mut samples {
        let start = Instant::now();
        for _ in 0..10 {
            black_box(expand(black_box(&cal), window.clone(), &[]));
        }
        *elapsed = start.elapsed();
    }
    samples.sort();
    eprintln!("{active} events median {:?}", samples[5] / 10);
}
