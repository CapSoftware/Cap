pub fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

pub fn calculate_playback_speed(
    maximum_scroll: f32,
    word_count: usize,
    words_per_minute: u32,
) -> f32 {
    let duration_seconds = (word_count.max(1) as f32 / words_per_minute.max(1) as f32) * 60.;
    maximum_scroll.max(0.) / duration_seconds.max(1.)
}

pub fn advance_playback_position(
    position: f32,
    maximum_scroll: f32,
    pixels_per_second: f32,
    elapsed_seconds: f32,
) -> f32 {
    (position.max(0.) + pixels_per_second.max(0.) * elapsed_seconds.max(0.))
        .min(maximum_scroll.max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_words_in_pasted_scripts() {
        assert_eq!(count_words("  One   two\nthree "), 3);
        assert_eq!(count_words(" "), 0);
        assert_eq!(count_words(""), 0);
        assert_eq!(count_words("中文\u{3000}👋\u{a0}hello\u{200b}world"), 3);
        assert_eq!(count_words("\t\n\u{3000}\u{a0}"), 0);
    }

    #[test]
    fn calculates_a_positive_scroll_speed_from_reading_duration() {
        assert_eq!(calculate_playback_speed(600., 300, 150), 5.);
        assert_eq!(calculate_playback_speed(-10., 300, 150), 0.);
    }

    #[test]
    fn retains_sub_pixel_movement_across_animation_frames() {
        let mut position = 0.;
        for _ in 0..60 {
            position = advance_playback_position(position, 100., 10., 1. / 60.);
        }
        assert!((position - 10.).abs() < 0.01, "position was {position}");
    }

    #[test]
    fn playback_is_bounded_at_both_ends() {
        assert_eq!(calculate_playback_speed(120., 3, 350), 120.);
        assert_eq!(advance_playback_position(90., 100., 1000., 1.), 100.);
        assert_eq!(advance_playback_position(-5., 100., 0., 1.), 0.);
    }
}
