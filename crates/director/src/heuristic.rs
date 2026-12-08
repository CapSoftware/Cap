use crate::plan::{Beat, BeatSheet, Look, Pace, Shot};
use crate::signals::{Moment, MomentKind, Signals};

const SAME_PLACE_OVERLAP: f64 = 0.6;
const SAME_SHOT_GAP_SECS: f64 = 2.5;
const SELF_DRIVEN_WEIGHT: f32 = 0.6;

/// A beat sheet from the signals alone: every click, every run of typing and
/// everything that appeared on screen by itself, in order, with moments that
/// happen in the same place joined into one shot and everything else cut. No cards, because nothing here knows what the
/// recording is about.
pub fn plan(signals: &Signals) -> BeatSheet {
    let mut groups: Vec<Vec<&Moment>> = Vec::new();
    for moment in signals.moments.iter().filter(|moment| {
        matches!(
            moment.kind,
            MomentKind::Click | MomentKind::Type | MomentKind::Press | MomentKind::Scroll
        ) || (moment.kind == MomentKind::Change && moment.weight >= SELF_DRIVEN_WEIGHT)
    }) {
        let joins = groups.last().is_some_and(|group| {
            let last = group[group.len() - 1];
            last.clip == moment.clip
                && moment.start - last.end <= SAME_SHOT_GAP_SECS
                && last.focus.overlap(&moment.focus) >= SAME_PLACE_OVERLAP
        });
        if joins && let Some(group) = groups.last_mut() {
            group.push(moment);
        } else {
            groups.push(vec![moment]);
        }
    }

    if groups.is_empty() {
        groups = signals
            .moments
            .iter()
            .filter(|moment| moment.kind == MomentKind::Change)
            .map(|moment| vec![moment])
            .collect();
    }

    BeatSheet {
        title: None,
        look: Look::default(),
        beats: groups
            .into_iter()
            .map(|group| Beat::Clip {
                moments: group.iter().map(|moment| moment.id).collect(),
                shot: Shot::Auto,
                focus: None,
                pace: Pace::Auto,
                caption: None,
            })
            .collect(),
    }
}
