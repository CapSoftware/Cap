use std::borrow::Cow;
use std::sync::{Arc, Weak};

use cap_project::{
    CaptionTrackSegment, ProjectConfiguration, caption_words::caption_display_segment,
};

use super::{
    ActiveCaptionSegment, caption_segment_effective_end, find_active_caption_segment,
    select_caption,
};

#[derive(Default)]
pub(super) struct CaptionLookup {
    // A Weak keeps the allocation's address reserved, even after the project data is dropped.
    project: Weak<ProjectConfiguration>,
    expires: Option<Vec<f64>>,
    filtered: Option<(usize, FilteredCaption)>,
}

enum FilteredCaption {
    Original,
    Edited(CaptionTrackSegment),
    Hidden,
}

impl CaptionLookup {
    pub(super) fn at<'a>(
        &'a mut self,
        project: &'a Arc<ProjectConfiguration>,
        time: f64,
    ) -> Option<ActiveCaptionSegment<'a>> {
        let segments = &project.timeline.as_ref()?.caption_segments;
        let settings = &project.captions.as_ref()?.settings;
        let fade = settings.fade_duration;
        let hide = settings.hides_fillers();
        if segments.len() < 32 {
            if self.expires.is_some() {
                *self = Self::default();
            }
            return find_active_caption_segment(time, segments, fade, hide);
        }

        if !std::ptr::eq(self.project.as_ptr(), Arc::as_ptr(project)) {
            // A preview during an edit may only render this snapshot once.
            *self = Self {
                project: Arc::downgrade(project),
                ..Self::default()
            };
            return find_active_caption_segment(time, segments, fade, hide);
        }
        let expires = self
            .expires
            .get_or_insert_with(|| Self::index(segments, fade));
        if expires.is_empty() || !time.is_finite() {
            return find_active_caption_segment(time, segments, fade, hide);
        }

        let first = expires.partition_point(|end| *end <= time);
        let remaining = &segments[first..];
        let started = remaining.partition_point(|segment| segment.start <= time);
        let candidates = &remaining[..started];
        if hide && let [segment] = candidates {
            if self
                .filtered
                .as_ref()
                .is_none_or(|(index, _)| *index != first)
            {
                let filtered = match caption_display_segment(segment, true) {
                    None => FilteredCaption::Hidden,
                    Some(Cow::Borrowed(_)) => FilteredCaption::Original,
                    Some(Cow::Owned(display)) => FilteredCaption::Edited(display),
                };
                self.filtered = Some((first, filtered));
            }
            let display = match &self.filtered.as_ref()?.1 {
                FilteredCaption::Hidden => return None,
                FilteredCaption::Original => segment,
                FilteredCaption::Edited(display) => display,
            };
            return select_caption(time, candidates, fade, |_| Some(Cow::Borrowed(display)));
        }
        find_active_caption_segment(time, candidates, fade, hide)
    }

    fn index(segments: &[CaptionTrackSegment], default_fade: f32) -> Vec<f64> {
        let mut expires = Vec::with_capacity(segments.len());
        let mut previous_start = f64::NEG_INFINITY;
        let mut latest_end = f64::NEG_INFINITY;
        for segment in segments {
            let end = caption_segment_effective_end(segment);
            let fade = f64::from(segment.fade_duration_override.unwrap_or(default_fade));
            if !segment.start.is_finite()
                || !end.is_finite()
                || !fade.is_finite()
                || segment.start < previous_start
                || end < segment.start
            {
                return Vec::new();
            }
            previous_start = segment.start;
            // Overlaps and per-caption fades can keep an earlier caption alive past a later one.
            latest_end = latest_end.max(end + fade.max(0.0));
            expires.push(latest_end);
        }
        expires
    }
}
