use crate::doodle::{Doodle, Ink, Stroke};

/// A cloud turning sound into lines of text: Cap Cloud.
pub static CLOUD: Doodle = Doodle {
    view: (120., 104.),
    strokes: &[
        Stroke::ink("M 34 60 L 88 60 C 98 60 106 52 106 43 C 106 34 98.5 27 89.5 27 C 86.5 27 84 27.7 81.8 29 C 79 18.5 69.5 11 58.5 11 C 47 11 37.5 18.8 34.8 29.5 C 25.2 30 17.5 37.4 17.5 46 C 17.5 54 24.8 60 34 60 Z")
            .draw(60, 850),
        Stroke::ink("M 44 39 L 44 45 M 52 33 L 52 51 M 60 37 L 60 47 M 68 31 L 68 53 M 76 38 L 76 46")
            .with_ink(Ink::Accent)
            .width(4.)
            .draw(800, 500),
        Stroke::ink("M 30 76 L 90 76 M 30 89 L 70 89")
            .with_ink(Ink::Soft)
            .width(3.)
            .draw(1200, 450),
    ],
};

/// A laptop doing the listening itself: on this computer.
pub static LAPTOP: Doodle = Doodle {
    view: (120., 104.),
    strokes: &[
        Stroke::ink("M 26 16 L 94 16 Q 100 16 100 22 L 100 70 L 20 70 L 20 22 Q 20 16 26 16 Z")
            .draw(60, 800),
        Stroke::ink("M 8 70 L 112 70 Q 110 82 100 82 L 20 82 Q 10 82 8 70 Z").draw(700, 400),
        Stroke::ink(
            "M 44 37 L 44 43 M 52 31 L 52 49 M 60 35 L 60 45 M 68 29 L 68 51 M 76 36 L 76 44",
        )
        .with_ink(Ink::Accent)
        .width(4.)
        .draw(950, 500),
        Stroke::ink("M 40 60 L 80 60")
            .with_ink(Ink::Soft)
            .width(3.)
            .draw(1300, 300),
    ],
};

/// A calendar page with one day circled.
pub static CALENDAR: Doodle = Doodle {
    view: (120., 104.),
    strokes: &[
        Stroke::ink("M 20 20 L 100 20 Q 108 20 108 28 L 108 88 Q 108 96 100 96 L 20 96 Q 12 96 12 88 L 12 28 Q 12 20 20 20 Z")
            .draw(60, 850),
        Stroke::ink("M 12 38 L 108 38").draw(650, 300),
        Stroke::ink("M 36 10 L 36 28 M 84 10 L 84 28").draw(800, 300),
        Stroke::ink("M 30 54 L 30 54 M 48 54 L 48 54 M 66 54 L 66 54 M 84 54 L 84 54 M 30 69 L 30 69 M 48 69 L 48 69 M 84 69 L 84 69 M 30 84 L 30 84 M 48 84 L 48 84 M 66 84 L 66 84")
            .with_ink(Ink::Soft)
            .width(5.)
            .fade(900, 350),
        Stroke::ink("M 66 59.5 C 73 59.5 77.5 63.5 77.5 69 C 77.5 75 72.5 79 65.5 79 C 59 79 54.5 75 54.5 69 C 54.5 63 59.5 58.5 67.5 59.8")
            .with_ink(Ink::Accent)
            .width(3.5)
            .draw(1200, 450),
        Stroke::ink("M 66 69 L 66 69")
            .with_ink(Ink::Accent)
            .width(5.)
            .pop(1500, 300),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_meeting_doodle_settles_within_two_seconds() {
        for doodle in [&CLOUD, &LAPTOP, &CALENDAR] {
            assert_eq!(doodle.view, (120., 104.));
            assert!(doodle.settled_at() <= 2000);
            assert!(
                doodle
                    .strokes
                    .iter()
                    .all(|stroke| !stroke.march && !stroke.bob && !stroke.pulse),
                "meeting doodles draw on once and then hold still"
            );
        }
    }
}
