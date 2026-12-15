use cap_calendar::{classify_url, find_meeting_link};
use std::{hint::black_box, time::Instant};

fn main() {
    let notes =
        "Review the roadmap, check open questions and assign owners for next week. ".repeat(8);
    let url = "https://meet.google.com/abc-defg-hij";
    let invite = format!("{notes} Join: {url}");
    let expected = classify_url(url).unwrap();
    for (text, link) in [(&notes, None), (&invite, Some(expected))] {
        assert_eq!(find_meeting_link(text), link);
        let mut samples = [std::time::Duration::ZERO; 11];
        for elapsed in &mut samples {
            let start = Instant::now();
            for _ in 0..5000 {
                let _ = black_box(find_meeting_link(black_box(text)));
            }
            *elapsed = start.elapsed();
        }
        samples.sort();
        println!(
            "link present {} median {:?}",
            link.is_some(),
            samples[5] / 5000
        );
    }
}
