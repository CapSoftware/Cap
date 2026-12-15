use crate::{ProjectConfiguration, TimelineConfiguration, TimelineSegment};
use std::sync::Arc;

const HISTORY_LIMIT: usize = 100;

#[derive(Debug, Clone)]
pub struct ProjectHistory {
    entries: Vec<Arc<ProjectConfiguration>>,
    count: usize,
    paused: u32,
    dirty: bool,
    recorded: usize,
    newest_follows: bool,
}

impl ProjectHistory {
    pub fn new(initial: ProjectConfiguration) -> Self {
        Self {
            entries: vec![Arc::new(initial)],
            count: 0,
            paused: 0,
            dirty: false,
            recorded: 1,
            newest_follows: false,
        }
    }

    pub fn record(&mut self, config: &ProjectConfiguration) {
        if self.paused > 0 {
            self.dirty = true;
            return;
        }
        let new_length = self.entries.len() - self.count;
        self.entries.truncate(new_length);
        if self.entries.len() >= HISTORY_LIMIT {
            let excess = self.entries.len() - HISTORY_LIMIT + 1;
            self.entries.drain(0..excess);
        }
        self.entries.push(Arc::new(config.clone()));
        self.newest_follows = self.count == 0;
        self.count = 0;
        self.recorded += 1;
    }

    pub fn amend_all(&mut self, mut change: impl FnMut(&mut ProjectConfiguration)) {
        for entry in &mut self.entries {
            change(Arc::make_mut(entry));
        }
    }

    #[doc(hidden)]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn is_paused(&self) -> bool {
        self.paused > 0
    }

    pub fn fold_into_previous(&mut self) {
        if self.count == 0 && self.entries.len() >= 3 {
            let previous = self.entries.len() - 2;
            self.entries.remove(previous);
        }
    }

    pub fn step(&self) -> usize {
        self.recorded
    }

    pub fn fold_step_after(&mut self, step: usize) -> bool {
        if self.recorded != step + 1 || !self.newest_follows {
            return false;
        }
        let entries = self.entries.len();
        self.fold_into_previous();
        let folded = self.entries.len() < entries;
        if folded {
            self.newest_follows = false;
        }
        folded
    }

    pub fn pause(&mut self) {
        self.paused += 1;
    }

    pub fn resume(&mut self, config: &ProjectConfiguration) {
        self.paused = self.paused.saturating_sub(1);
        if self.paused == 0 && std::mem::take(&mut self.dirty) {
            let current = &self.entries[self.entries.len() - self.count - 1];
            if current.as_ref() == config {
                return;
            }
            self.record(config);
        }
    }

    pub fn removed_takes(&self, timeline: &TimelineConfiguration) -> Vec<TimelineSegment> {
        let mut seen: std::collections::HashSet<u32> = timeline
            .segments
            .iter()
            .map(|segment| segment.recording_clip)
            .collect();
        let mut found = Vec::new();
        let current = self.entries.len() - self.count;
        for entry in self.entries[..current].iter().rev() {
            let Some(past) = entry.timeline.as_ref() else {
                continue;
            };
            for segment in &past.segments {
                if seen.insert(segment.recording_clip) {
                    found.push(segment.clone());
                }
            }
        }
        found
    }

    pub fn can_undo(&self) -> bool {
        self.entries.len() - self.count > 1
    }

    pub fn can_redo(&self) -> bool {
        self.count > 0
    }

    pub fn is_untouched(&self) -> bool {
        self.entries.len() == 1 && self.paused == 0 && !self.dirty
    }

    pub fn undo(&mut self) -> Option<&ProjectConfiguration> {
        if !self.can_undo() {
            return None;
        }
        self.count += 1;
        self.entries
            .get(self.entries.len() - self.count - 1)
            .map(Arc::as_ref)
    }

    pub fn redo(&mut self) -> Option<&ProjectConfiguration> {
        if !self.can_redo() {
            return None;
        }
        self.count -= 1;
        self.entries
            .get(self.entries.len() - self.count - 1)
            .map(Arc::as_ref)
    }

    #[doc(hidden)]
    pub fn depth(&self) -> usize {
        self.entries.len()
    }
}
