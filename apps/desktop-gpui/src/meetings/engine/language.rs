use cap_project::{CaptionWord, caption_words::reads_as_english};

const SHORT_MS: u64 = 4_000;
const RECENT_MS: u64 = 90_000;

#[derive(Default)]
pub(super) struct RecentSpeech {
    last_english_end_ms: Option<u64>,
    previous_english_end_ms: Option<u64>,
}

impl RecentSpeech {
    pub(super) fn observe_cloud<'a>(
        &mut self,
        detected: Option<&str>,
        end_ms: u64,
        duration_ms: u64,
        mut words: impl ExactSizeIterator<Item = &'a str>,
    ) {
        if detected == Some("en") {
            self.observe(end_ms, duration_ms, words);
        } else if words.next().is_some() {
            *self = Self::default();
        }
    }

    pub(super) fn observe<'a>(
        &mut self,
        end_ms: u64,
        duration_ms: u64,
        words: impl ExactSizeIterator<Item = &'a str>,
    ) {
        // A prompted answer must never extend its own hint.
        if duration_ms <= SHORT_MS || words.len() < 12 {
            return;
        }
        let sample: Vec<_> = words
            .map(|text| CaptionWord {
                text: text.to_owned(),
                start: 0.0,
                end: 0.0,
            })
            .collect();
        if reads_as_english(&sample) {
            self.previous_english_end_ms = self.last_english_end_ms;
            self.last_english_end_ms = Some(end_ms);
        } else {
            *self = Self::default();
        }
    }

    pub(super) fn hint(
        &self,
        requested: &str,
        start_ms: u64,
        duration_ms: u64,
    ) -> Option<&'static str> {
        let age = start_ms.checked_sub(self.last_english_end_ms?)?;
        (requested == "auto" && duration_ms <= SHORT_MS && age <= RECENT_MS).then_some("en")
    }

    pub(super) fn cloud_hint(
        &self,
        requested: &str,
        start_ms: u64,
        duration_ms: u64,
    ) -> Option<&'static str> {
        if duration_ms > 2_500 || start_ms.checked_sub(self.previous_english_end_ms?)? > RECENT_MS {
            return None;
        }
        self.hint(requested, start_ms, duration_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGLISH: [&str; 12] = [
        "I",
        "think",
        "we",
        "should",
        "try",
        "this",
        "and",
        "see",
        "how",
        "it",
        "works",
        "tomorrow.",
    ];

    #[test]
    fn only_recent_unprompted_speech_can_help_a_short_automatic_clip() {
        let mut track = RecentSpeech::default();
        track.observe(8_000, 8_000, ENGLISH[..5].iter().copied());
        assert_eq!(track.hint("auto", 9_000, 900), None);
        track.observe(9_000, 9_000, ENGLISH.into_iter());
        assert_eq!(track.hint("auto", 9_000, 900), Some("en"));
        assert_eq!(track.hint("fr", 9_000, 900), None);
        assert_eq!(track.hint("auto", 9_000, 5_000), None);
        assert_eq!(track.hint("auto", 1_000, 900), None);
        track.observe(70_000, 3_000, ENGLISH.into_iter());
        assert_eq!(track.hint("auto", 100_000, 900), None);
        assert_eq!(track.cloud_hint("auto", 71_000, 900), None);
        track.observe(80_000, 9_000, ENGLISH.into_iter());
        assert_eq!(track.cloud_hint("auto", 81_000, 900), Some("en"));
        assert_eq!(track.cloud_hint("auto", 81_000, 3_000), None);
        assert_eq!(track.cloud_hint("es", 81_000, 900), None);
        assert_eq!(track.cloud_hint("auto", 101_000, 900), None);
    }

    #[test]
    fn a_short_language_switch_resets_hosted_hints() {
        let mut track = RecentSpeech::default();
        for end in [9_000, 18_000] {
            track.observe_cloud(Some("en"), end, 9_000, ENGLISH.into_iter());
        }
        assert_eq!(track.cloud_hint("auto", 20_000, 1_000), Some("en"));
        track.observe_cloud(Some("fr"), 21_000, 1_000, ["Bonjour"].into_iter());
        assert_eq!(track.cloud_hint("auto", 22_000, 1_000), None);
    }

    #[test]
    fn switching_languages_clears_the_hint() {
        let mut track = RecentSpeech::default();
        track.observe(9_000, 9_000, ENGLISH.into_iter());
        let other = [
            "je", "voudrais", "savoir", "si", "vous", "avez", "pu", "terminer", "le", "travail",
            "pour", "demain",
        ];
        track.observe(17_000, 7_000, other.into_iter());
        assert_eq!(track.hint("auto", 18_000, 2_000), None);
    }
}
