use std::{collections::HashMap, sync::Arc};

use cap_project::{CursorClickEvent, CursorEvents, CursorMoveEvent};

use super::CursorEventOrder;

#[derive(Clone, Copy)]
pub(super) struct CompactClick {
    pub time_ms: f64,
    pub cursor_num: u8,
    pub down: bool,
}

pub(super) struct CompactCursor {
    pub times: Vec<f64>,
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    pub ids: Vec<u32>,
    pub id_strings: Vec<String>,
    pub clicks: Vec<CompactClick>,
}

impl CompactCursor {
    pub(super) fn from_cursor(cursor: &CursorEvents, filter_plausible: bool) -> Self {
        let mut id_lookup: HashMap<String, u32> = HashMap::new();
        let mut id_strings = Vec::new();
        let capacity = cursor.moves.len();
        let mut times = Vec::with_capacity(capacity);
        let mut xs = Vec::with_capacity(capacity);
        let mut ys = Vec::with_capacity(capacity);
        let mut ids = Vec::with_capacity(capacity);
        for event in &cursor.moves {
            if filter_plausible && !super::plausible_cursor_time(event.time_ms) {
                continue;
            }
            times.push(event.time_ms);
            xs.push(event.x);
            ys.push(event.y);
            let id = match id_lookup.get(event.cursor_id.as_str()) {
                Some(&id) => id,
                None => {
                    let id = id_strings.len() as u32;
                    id_lookup.insert(event.cursor_id.clone(), id);
                    id_strings.push(event.cursor_id.clone());
                    id
                }
            };
            ids.push(id);
        }
        let mut clicks = Vec::with_capacity(cursor.clicks.len());
        for click in &cursor.clicks {
            if filter_plausible && !super::plausible_cursor_time(click.time_ms) {
                continue;
            }
            clicks.push(CompactClick {
                time_ms: click.time_ms,
                cursor_num: click.cursor_num,
                down: click.down,
            });
        }
        Self {
            times,
            xs,
            ys,
            ids,
            id_strings,
            clicks,
        }
    }

    pub(super) fn to_cursor_events(&self) -> CursorEvents {
        CursorEvents {
            moves: (0..self.times.len())
                .map(|index| CursorMoveEvent {
                    active_modifiers: Vec::new(),
                    cursor_id: self.id_strings[self.ids[index] as usize].clone(),
                    time_ms: self.times[index],
                    x: self.xs[index],
                    y: self.ys[index],
                })
                .collect(),
            clicks: self
                .clicks
                .iter()
                .map(|click| CursorClickEvent {
                    active_modifiers: Vec::new(),
                    cursor_id: String::new(),
                    cursor_num: click.cursor_num,
                    time_ms: click.time_ms,
                    down: click.down,
                })
                .collect(),
        }
    }
}

#[derive(Clone)]
pub(super) enum Source {
    Full(Arc<CursorEvents>),
    Compact(Arc<CompactCursor>),
}

pub(super) trait MoveAccess {
    fn move_len(&self) -> usize;
    fn move_time(&self, index: usize) -> f64;
    fn move_x(&self, index: usize) -> f64;
    fn move_y(&self, index: usize) -> f64;
    fn move_id(&self, index: usize) -> &str;
    #[inline]
    fn move_visibility_break(&self, index: usize) -> bool {
        (self.move_x(index), self.move_y(index)) == CursorMoveEvent::HIDDEN_POSITION
    }
}

impl MoveAccess for [CursorMoveEvent] {
    #[inline]
    fn move_len(&self) -> usize {
        self.len()
    }
    #[inline]
    fn move_time(&self, index: usize) -> f64 {
        self[index].time_ms
    }
    #[inline]
    fn move_x(&self, index: usize) -> f64 {
        self[index].x
    }
    #[inline]
    fn move_y(&self, index: usize) -> f64 {
        self[index].y
    }
    #[inline]
    fn move_id(&self, index: usize) -> &str {
        &self[index].cursor_id
    }
}

impl MoveAccess for CompactCursor {
    #[inline]
    fn move_len(&self) -> usize {
        self.times.len()
    }
    #[inline]
    fn move_time(&self, index: usize) -> f64 {
        self.times[index]
    }
    #[inline]
    fn move_x(&self, index: usize) -> f64 {
        self.xs[index]
    }
    #[inline]
    fn move_y(&self, index: usize) -> f64 {
        self.ys[index]
    }
    #[inline]
    fn move_id(&self, index: usize) -> &str {
        &self.id_strings[self.ids[index] as usize]
    }
}

impl Source {
    pub(super) fn from_arc(cursor: Arc<CursorEvents>) -> Self {
        Self::Full(cursor)
    }

    pub(super) fn from_ref(cursor: &CursorEvents) -> Self {
        Self::Compact(Arc::new(CompactCursor::from_cursor(cursor, false)))
    }

    pub(super) fn move_len(&self) -> usize {
        match self {
            Self::Full(cursor) => cursor.moves.len(),
            Self::Compact(cursor) => cursor.times.len(),
        }
    }

    pub(super) fn click_len(&self) -> usize {
        match self {
            Self::Full(cursor) => cursor.clicks.len(),
            Self::Compact(cursor) => cursor.clicks.len(),
        }
    }

    #[inline]
    pub(super) fn move_time(&self, index: usize) -> f64 {
        match self {
            Self::Full(cursor) => cursor.moves[index].time_ms,
            Self::Compact(cursor) => cursor.times[index],
        }
    }

    #[inline]
    pub(super) fn move_x(&self, index: usize) -> f64 {
        match self {
            Self::Full(cursor) => cursor.moves[index].x,
            Self::Compact(cursor) => cursor.xs[index],
        }
    }

    #[inline]
    pub(super) fn move_y(&self, index: usize) -> f64 {
        match self {
            Self::Full(cursor) => cursor.moves[index].y,
            Self::Compact(cursor) => cursor.ys[index],
        }
    }

    #[inline]
    pub(super) fn move_cursor_id(&self, index: usize) -> &str {
        match self {
            Self::Full(cursor) => &cursor.moves[index].cursor_id,
            Self::Compact(cursor) => &cursor.id_strings[cursor.ids[index] as usize],
        }
    }

    #[inline]
    pub(super) fn move_visibility_break(&self, index: usize) -> bool {
        (self.move_x(index), self.move_y(index)) == CursorMoveEvent::HIDDEN_POSITION
    }

    pub(super) fn click_at(&self, index: usize) -> CompactClick {
        match self {
            Self::Full(cursor) => {
                let click = &cursor.clicks[index];
                CompactClick {
                    time_ms: click.time_ms,
                    cursor_num: click.cursor_num,
                    down: click.down,
                }
            }
            Self::Compact(cursor) => cursor.clicks[index],
        }
    }

    pub(super) fn click_time(&self, index: usize) -> f64 {
        self.click_at(index).time_ms
    }

    pub(super) fn to_cursor_events(&self) -> CursorEvents {
        match self {
            Self::Full(cursor) => (**cursor).clone(),
            Self::Compact(cursor) => cursor.to_cursor_events(),
        }
    }

    pub(super) fn event_order(&self) -> CursorEventOrder {
        let moves = self.move_len();
        let moves_sorted = {
            let mut previous = None;
            let mut sorted = true;
            for index in 0..moves {
                let time = self.move_time(index);
                if let Some(previous) = previous {
                    let ordered = previous <= time;
                    if !ordered {
                        sorted = false;
                        break;
                    }
                }
                previous = Some(time);
            }
            sorted
        };
        let visibility_breaks = (0..moves).any(|index| self.move_visibility_break(index));
        let clicks = self.click_len();
        let clicks_sorted = {
            let mut previous = f64::NEG_INFINITY;
            let mut sorted = true;
            for index in 0..clicks {
                let time = self.click_time(index);
                let ordered = previous <= time;
                if !ordered {
                    sorted = false;
                    break;
                }
                previous = time;
            }
            sorted
        };
        CursorEventOrder {
            moves: moves_sorted,
            clicks: clicks_sorted,
            visibility_breaks,
        }
    }

    pub(super) fn all_plausible(&self) -> bool {
        (0..self.move_len()).all(|index| super::plausible_cursor_time(self.move_time(index)))
            && (0..self.click_len())
                .all(|index| super::plausible_cursor_time(self.click_time(index)))
    }

    pub(super) fn bounded(&self) -> Source {
        if self.all_plausible() {
            self.clone()
        } else {
            match self {
                Self::Full(cursor) => {
                    Self::Compact(Arc::new(CompactCursor::from_cursor(cursor, true)))
                }
                Self::Compact(cursor) => {
                    let mut filtered = CompactCursor {
                        times: Vec::new(),
                        xs: Vec::new(),
                        ys: Vec::new(),
                        ids: Vec::new(),
                        id_strings: cursor.id_strings.clone(),
                        clicks: Vec::new(),
                    };
                    for index in 0..cursor.times.len() {
                        if super::plausible_cursor_time(cursor.times[index]) {
                            filtered.times.push(cursor.times[index]);
                            filtered.xs.push(cursor.xs[index]);
                            filtered.ys.push(cursor.ys[index]);
                            filtered.ids.push(cursor.ids[index]);
                        }
                    }
                    filtered.clicks = cursor
                        .clicks
                        .iter()
                        .copied()
                        .filter(|click| super::plausible_cursor_time(click.time_ms))
                        .collect();
                    Self::Compact(Arc::new(filtered))
                }
            }
        }
    }
}

pub(super) struct IdTable {
    ids: Vec<String>,
    lookup: HashMap<String, u32>,
}

impl IdTable {
    pub(super) fn new() -> Self {
        Self {
            ids: Vec::new(),
            lookup: HashMap::new(),
        }
    }

    pub(super) fn intern(&mut self, id: &str) -> u32 {
        if let Some(&index) = self.lookup.get(id) {
            return index;
        }
        let index = self.ids.len() as u32;
        self.ids.push(id.to_owned());
        self.lookup.insert(id.to_owned(), index);
        index
    }

    pub(super) fn string(&self, index: u32) -> &str {
        &self.ids[index as usize]
    }
}
