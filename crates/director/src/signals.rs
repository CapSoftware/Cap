use cap_project::{CursorEvents, KeyboardEvents};
use serde::{Deserialize, Serialize};

use crate::geometry::Rect;

pub const SIGNALS_VERSION: u32 = 1;

const BUCKET: f64 = 0.1;
const PIXEL_DIFF: i16 = 14;
const MIN_CHANGED_PIXELS: usize = 3;
const VISUAL_ACTIVE: f32 = 0.0004;
const CURSOR_ACTIVE: f64 = 0.003;
const DOUBLE_CLICK_SECS: f64 = 0.35;
const TYPING_GAP_SECS: f64 = 1.2;
const CLICK_THEN_TYPE_SECS: f64 = 2.0;
const MAX_LEAD_SECS: f64 = 1.4;
const MIN_TAIL_SECS: f64 = 0.7;
const MAX_TAIL_SECS: f64 = 3.5;
const MIN_IDLE_SECS: f64 = 0.5;
const MIN_PASSIVE_SECS: f64 = 0.8;

const MODIFIER_KEYS: &[&str] = &[
    "Shift", "LShift", "RShift", "Control", "LControl", "RControl", "Alt", "LAlt", "RAlt",
    "Option", "LOption", "ROption", "LMeta", "RMeta", "Meta", "Command", "RCommand", "CapsLock",
    "Fn",
];
const COMMAND_KEYS: &[&str] = &[
    "Control", "LControl", "RControl", "LMeta", "RMeta", "Meta", "Command", "RCommand",
];
const SHIFT_KEYS: &[&str] = &["Shift", "LShift", "RShift"];
const SHIFTED: &[(char, char)] = &[
    ('1', '!'),
    ('2', '@'),
    ('3', '#'),
    ('4', '$'),
    ('5', '%'),
    ('6', '^'),
    ('7', '&'),
    ('8', '*'),
    ('9', '('),
    ('0', ')'),
    ('-', '_'),
    ('=', '+'),
    ('[', '{'),
    (']', '}'),
    ('\\', '|'),
    (';', ':'),
    ('\'', '"'),
    (',', '<'),
    ('.', '>'),
    ('/', '?'),
    ('`', '~'),
];
const LARGE_CHANGE_AREA: f64 = 0.3;
pub const MASK_COLS: usize = 32;
pub const MASK_ROWS: usize = 20;
const MASK_CELL_PIXELS: u16 = 2;
const RESULT_MIN_CELLS: usize = 3;
const RESULT_MIN_DISTANCE: f64 = 0.16;
const GLYPH_CHANGE_AREA: f64 = 0.004;
const DETAIL_EDGE: i16 = 10;
const DETAIL_CELL_EDGES: u16 = 3;

fn shifted(character: char) -> char {
    SHIFTED
        .iter()
        .find(|(plain, _)| *plain == character)
        .map_or_else(|| character.to_ascii_uppercase(), |(_, shifted)| *shifted)
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: f64,
    pub end: f64,
}

impl Span {
    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// One small grayscale frame of the screen track, in recording time.
pub struct GrayFrame {
    pub t: f64,
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// How much of the screen changed since the previous sample, and where.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct VisualSample {
    pub t: f64,
    pub amount: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
    /// Which cells of a `MASK_COLS` by `MASK_ROWS` grid changed, one row of
    /// bits per entry. Empty when nothing did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<u32>,
    /// Which cells of the same grid hold something to look at (edges, text)
    /// rather than flat color, in the frame this sample ends on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detail: Vec<u32>,
}

fn mask_rows(cells: &[u16], threshold: u16) -> Vec<u32> {
    cells
        .chunks(MASK_COLS)
        .map(|row| {
            row.iter().enumerate().fold(0u32, |bits, (col, hits)| {
                if *hits >= threshold {
                    bits | 1 << col
                } else {
                    bits
                }
            })
        })
        .collect()
}

fn detail_mask(frame: &GrayFrame) -> Vec<u32> {
    let (width, height) = (frame.width, frame.height);
    let mut cells = [0u16; MASK_COLS * MASK_ROWS];
    for (y, row) in frame.data.chunks(width).take(height).enumerate() {
        for (x, pair) in row.windows(2).enumerate() {
            if (i16::from(pair[0]) - i16::from(pair[1])).abs() > DETAIL_EDGE {
                let cell = (y * MASK_ROWS / height) * MASK_COLS + x * MASK_COLS / width;
                cells[cell] = cells[cell].saturating_add(1);
            }
        }
    }
    mask_rows(&cells, DETAIL_CELL_EDGES)
}

pub fn visual_samples(frames: &[GrayFrame]) -> Vec<VisualSample> {
    frames
        .windows(2)
        .filter(|pair| {
            pair[0].width == pair[1].width
                && pair[0].height == pair[1].height
                && pair[0].data.len() == pair[1].data.len()
                && pair[0].width > 0
                && pair[0].height > 0
        })
        .map(|pair| {
            let (before, after) = (&pair[0], &pair[1]);
            let (width, height) = (after.width, after.height);
            let mut count = 0usize;
            let mut cells = [0u16; MASK_COLS * MASK_ROWS];
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (width, height, 0usize, 0usize);
            for (index, (a, b)) in before.data.iter().zip(&after.data).enumerate() {
                if (i16::from(*a) - i16::from(*b)).abs() <= PIXEL_DIFF {
                    continue;
                }
                count += 1;
                let (x, y) = (index % width, index / width);
                let cell = (y * MASK_ROWS / height) * MASK_COLS + x * MASK_COLS / width;
                cells[cell] = cells[cell].saturating_add(1);
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
            let rect = (count >= MIN_CHANGED_PIXELS).then(|| {
                Rect::new(
                    min_x as f64 / width as f64,
                    min_y as f64 / height as f64,
                    (max_x + 1 - min_x) as f64 / width as f64,
                    (max_y + 1 - min_y) as f64 / height as f64,
                )
            });
            VisualSample {
                t: after.t,
                amount: if rect.is_some() {
                    count as f32 / (width * height) as f32
                } else {
                    0.0
                },
                mask: if rect.is_some() {
                    mask_rows(&cells, MASK_CELL_PIXELS)
                } else {
                    Vec::new()
                },
                detail: detail_mask(after),
                rect,
            }
        })
        .collect()
}

/// Where an action landed, from the page or the accessibility tree, when the
/// capture recorded it. Optional: without hints the focus comes from what
/// changed on screen around the action.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ElementHint {
    pub t: f64,
    #[serde(default)]
    pub t_end: Option<f64>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    pub rect: Rect,
    #[serde(default)]
    pub containers: Vec<HintContainer>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HintContainer {
    #[serde(flatten)]
    pub rect: Rect,
    #[serde(default)]
    pub hint: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Click {
    pub t: f64,
    pub x: f64,
    pub y: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Typing {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub keys: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MomentKind {
    Click,
    Type,
    /// A key that makes something happen, such as Enter sending a message.
    Press,
    /// The page moving to another part of itself.
    Scroll,
    Change,
    Wander,
}

/// One thing that happened: the approach, the action and the screen settling
/// after it. Times are seconds in the recording.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Moment {
    pub id: u32,
    pub clip: u32,
    pub kind: MomentKind,
    pub start: f64,
    pub end: f64,
    /// When the action starts (the click, the first key) and when it is over
    /// (the same click, the last key).
    pub at: f64,
    pub done: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub focus: Rect,
    /// Where the action itself landed, and where on screen its effect showed
    /// when that was somewhere else (a toggle in a toolbar changing a preview).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<Rect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub containers: Vec<Rect>,
    /// The share of the screen that holds something to look at once the
    /// moment has settled, and the patch of it the focus sits in. A window
    /// that is mostly flat color has a low fill.
    #[serde(default = "full_fill")]
    pub fill: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Rect>,
    pub weight: f32,
}

fn full_fill() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ClipSignals {
    pub clip: u32,
    pub duration: f64,
    pub frame_width: u32,
    pub frame_height: u32,
    pub clicks: Vec<Click>,
    pub typing: Vec<Typing>,
    pub idle: Vec<Span>,
    /// Average lightness of the screen, 0 to 1. Tells a light interface from
    /// a dark one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub luma: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visual: Vec<VisualSample>,
}

impl ClipSignals {
    pub fn frame_aspect(&self) -> f64 {
        f64::from(self.frame_width.max(1)) / f64::from(self.frame_height.max(1))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Signals {
    pub version: u32,
    pub clips: Vec<ClipSignals>,
    pub moments: Vec<Moment>,
}

impl Signals {
    pub fn moment(&self, id: u32) -> Option<&Moment> {
        self.moments.iter().find(|moment| moment.id == id)
    }

    pub fn clip(&self, clip: u32) -> Option<&ClipSignals> {
        self.clips.iter().find(|signals| signals.clip == clip)
    }

    /// The same signals without the per-sample screen track, which a planner
    /// has no use for and which dwarfs everything else.
    pub fn brief(&self) -> Signals {
        let mut brief = self.clone();
        for clip in &mut brief.clips {
            clip.visual.clear();
        }
        brief
    }
}

pub struct SignalInput<'a> {
    pub clip: u32,
    pub duration: f64,
    pub frame_width: u32,
    pub frame_height: u32,
    pub cursor: &'a CursorEvents,
    pub keyboard: &'a KeyboardEvents,
    pub luma: Option<f32>,
    pub visual: &'a [VisualSample],
    pub elements: &'a [ElementHint],
}

pub fn analyze(inputs: &[SignalInput<'_>]) -> Signals {
    let mut clips = Vec::new();
    let mut moments = Vec::new();
    for input in inputs {
        let (clip, mut clip_moments) = analyze_clip(input);
        clips.push(clip);
        moments.append(&mut clip_moments);
    }
    for (index, moment) in moments.iter_mut().enumerate() {
        moment.id = index as u32 + 1;
    }
    Signals {
        version: SIGNALS_VERSION,
        clips,
        moments,
    }
}

fn cursor_at(cursor: &CursorEvents, time_ms: f64) -> Option<(f64, f64)> {
    let index = cursor
        .moves
        .partition_point(|event| event.time_ms <= time_ms);
    let event = if index == 0 {
        cursor.moves.first()?
    } else {
        &cursor.moves[index - 1]
    };
    (event.x.is_finite() && event.y.is_finite())
        .then(|| (event.x.clamp(0.0, 1.0), event.y.clamp(0.0, 1.0)))
}

fn clicks(cursor: &CursorEvents, duration: f64) -> Vec<Click> {
    let mut clicks: Vec<Click> = Vec::new();
    for event in cursor.clicks.iter().filter(|event| event.down) {
        let t = event.time_ms / 1000.0;
        if !t.is_finite() || t < 0.0 || t > duration {
            continue;
        }
        if clicks
            .last()
            .is_some_and(|last| t - last.t < DOUBLE_CLICK_SECS)
        {
            continue;
        }
        let Some((x, y)) = cursor_at(cursor, event.time_ms) else {
            continue;
        };
        clicks.push(Click { t, x, y });
    }
    clicks
}

/// Runs of typing, and the times Enter was pressed to finish one. An Enter
/// that typing carries on from is a line break and stays in the text.
fn typing(keyboard: &KeyboardEvents, duration: f64) -> (Vec<Typing>, Vec<f64>) {
    let mut bursts: Vec<Typing> = Vec::new();
    let mut presses: Vec<f64> = Vec::new();
    let mut trailing_enter: Option<(f64, f64)> = None;
    let mut finish = |mut burst: Typing, trailing: Option<(f64, f64)>, bursts: &mut Vec<Typing>| {
        if let Some((pressed, before)) = trailing {
            burst.text.pop();
            burst.keys = burst.keys.saturating_sub(1);
            burst.end = before;
            presses.push(pressed);
        }
        if burst.keys >= 2 {
            bursts.push(burst);
        }
    };
    let mut commands: Vec<&str> = Vec::new();
    let mut shifts: Vec<&str> = Vec::new();
    let mut current: Option<Typing> = None;
    for event in &keyboard.presses {
        let key = event.key.as_str();
        if SHIFT_KEYS.contains(&key) {
            if event.down {
                shifts.push(key);
            } else {
                shifts.retain(|held| *held != key);
            }
            continue;
        }
        if COMMAND_KEYS.contains(&key) {
            if event.down {
                commands.push(key);
            } else {
                commands.retain(|held| *held != key);
            }
            continue;
        }
        let t = event.time_ms / 1000.0;
        if !event.down || MODIFIER_KEYS.contains(&key) || !t.is_finite() || t < 0.0 || t > duration
        {
            continue;
        }
        if !commands.is_empty() {
            continue;
        }
        let typed = match key {
            "Space" => Some(' '),
            "Enter" | "Return" => Some('\n'),
            "Tab" => Some('\t'),
            "Backspace" | "Delete" => None,
            _ => {
                let mut chars = key.chars();
                match (chars.next(), chars.next()) {
                    (Some(only), None) if shifts.is_empty() => Some(only),
                    (Some(only), None) => Some(shifted(only)),
                    _ => continue,
                }
            }
        };
        if current
            .as_ref()
            .is_some_and(|burst| t - burst.end > TYPING_GAP_SECS)
            && let Some(done) = current.take()
        {
            finish(done, trailing_enter.take(), &mut bursts);
        }
        let burst = current.get_or_insert_with(|| Typing {
            start: t,
            end: t,
            text: String::new(),
            keys: 0,
        });
        trailing_enter = matches!(key, "Enter" | "Return").then_some((t, burst.end));
        burst.end = t;
        burst.keys += 1;
        match typed {
            Some(character) => burst.text.push(character),
            None => {
                burst.text.pop();
            }
        }
    }
    if let Some(done) = current {
        finish(done, trailing_enter, &mut bursts);
    }
    (bursts, presses)
}

struct Activity {
    cursor: Vec<bool>,
    keys: Vec<bool>,
    visual: Vec<bool>,
}

impl Activity {
    fn len(&self) -> usize {
        self.cursor.len()
    }

    fn any(&self, bucket: usize) -> bool {
        self.cursor[bucket] || self.keys[bucket] || self.visual[bucket]
    }
}

fn bucket_of(t: f64, buckets: usize) -> usize {
    ((t / BUCKET).floor().max(0.0) as usize).min(buckets.saturating_sub(1))
}

fn activity(input: &SignalInput<'_>) -> Activity {
    let buckets = ((input.duration / BUCKET).ceil() as usize).max(1);
    let mut cursor = vec![false; buckets];
    let mut keys = vec![false; buckets];
    let mut visual = vec![false; buckets];
    let mut travelled = vec![0.0f64; buckets];
    for pair in input.cursor.moves.windows(2) {
        let t = pair[1].time_ms / 1000.0;
        if !t.is_finite() || t < 0.0 || t > input.duration {
            continue;
        }
        let distance = ((pair[1].x - pair[0].x).powi(2) + (pair[1].y - pair[0].y).powi(2)).sqrt();
        if distance.is_finite() {
            travelled[bucket_of(t, buckets)] += distance;
        }
    }
    for (bucket, distance) in travelled.iter().enumerate() {
        cursor[bucket] = *distance > CURSOR_ACTIVE;
    }
    for event in input.keyboard.presses.iter().filter(|event| event.down) {
        let t = event.time_ms / 1000.0;
        if t.is_finite() && t >= 0.0 && t <= input.duration {
            keys[bucket_of(t, buckets)] = true;
        }
    }
    for sample in input.visual {
        if sample.amount > VISUAL_ACTIVE && sample.t >= 0.0 && sample.t <= input.duration {
            visual[bucket_of(sample.t, buckets)] = true;
        }
    }
    Activity {
        cursor,
        keys,
        visual,
    }
}

enum Action {
    Click(Click),
    Type {
        typing: Typing,
        click: Option<Click>,
    },
    Press(f64),
    Scroll {
        start: f64,
        end: f64,
    },
}

impl Action {
    fn at(&self) -> f64 {
        match self {
            Action::Click(click) => click.t,
            Action::Type { typing, click } => click.map_or(typing.start, |click| click.t),
            Action::Press(pressed) => *pressed,
            Action::Scroll { start, .. } => *start,
        }
    }

    fn done(&self) -> f64 {
        match self {
            Action::Click(click) => click.t,
            Action::Type { typing, .. } => typing.end,
            Action::Press(pressed) => *pressed,
            Action::Scroll { end, .. } => *end,
        }
    }
}

fn actions(
    clicks: &[Click],
    typing: &[Typing],
    presses: &[f64],
    elements: &[ElementHint],
    duration: f64,
) -> Vec<Action> {
    let mut used = vec![false; clicks.len()];
    let mut actions: Vec<Action> = presses
        .iter()
        .map(|pressed| Action::Press(*pressed))
        .collect();
    actions.extend(
        elements
            .iter()
            .filter(|hint| hint.kind.as_deref() == Some("scroll"))
            .filter(|hint| hint.t.is_finite() && hint.t >= 0.0 && hint.t < duration)
            .map(|hint| Action::Scroll {
                start: hint.t,
                end: hint
                    .t_end
                    .filter(|end| end.is_finite() && *end >= hint.t)
                    .unwrap_or(hint.t)
                    .min(duration),
            }),
    );
    for burst in typing {
        let click = clicks
            .iter()
            .enumerate()
            .rev()
            .find(|(_, click)| click.t <= burst.start)
            .filter(|(_, click)| burst.start - click.t <= CLICK_THEN_TYPE_SECS)
            .map(|(index, click)| {
                used[index] = true;
                *click
            });
        actions.push(Action::Type {
            typing: burst.clone(),
            click,
        });
    }
    for (index, click) in clicks.iter().enumerate() {
        let inside_typing = typing
            .iter()
            .any(|burst| click.t > burst.start && click.t < burst.end);
        if !used[index] && !inside_typing {
            actions.push(Action::Click(*click));
        }
    }
    actions.sort_by(|a, b| a.at().total_cmp(&b.at()));
    actions
}

fn walk_back(flags: &[bool], from: f64, floor: f64, gap: f64) -> f64 {
    let mut start = from;
    let mut quiet = 0.0;
    let mut bucket = bucket_of(from, flags.len());
    loop {
        let bucket_start = bucket as f64 * BUCKET;
        if bucket_start < floor || from - bucket_start > MAX_LEAD_SECS {
            break;
        }
        if flags[bucket] {
            start = bucket_start;
            quiet = 0.0;
        } else {
            quiet += BUCKET;
            if quiet > gap {
                break;
            }
        }
        if bucket == 0 {
            break;
        }
        bucket -= 1;
    }
    start.max(floor)
}

fn walk_forward(flags: &[bool], from: f64, ceiling: f64, gap: f64) -> f64 {
    let mut end = from;
    let mut quiet = 0.0;
    let mut bucket = bucket_of(from, flags.len());
    while bucket < flags.len() {
        let bucket_end = (bucket + 1) as f64 * BUCKET;
        if bucket_end > ceiling || bucket_end - from > MAX_TAIL_SECS {
            break;
        }
        if flags[bucket] {
            end = bucket_end;
            quiet = 0.0;
        } else {
            quiet += BUCKET;
            if quiet > gap {
                break;
            }
        }
        bucket += 1;
    }
    end.min(ceiling)
}

fn changed_between(visual: &[VisualSample], start: f64, end: f64) -> Option<Rect> {
    visual
        .iter()
        .filter(|sample| sample.t >= start && sample.t <= end && sample.amount > VISUAL_ACTIVE)
        .filter_map(|sample| sample.rect)
        .reduce(Rect::union)
}

/// Connected patches of set cells as `(cells, box)`.
fn patches(mask: &[u32; MASK_ROWS]) -> Vec<(usize, Rect)> {
    let set = |mask: &[u32; MASK_ROWS], col: usize, row: usize| mask[row] & (1 << col) != 0;
    let mut seen = [0u32; MASK_ROWS];
    let mut found = Vec::new();
    for row in 0..MASK_ROWS {
        for col in 0..MASK_COLS {
            if !set(mask, col, row) || set(&seen, col, row) {
                continue;
            }
            let mut stack = vec![(col, row)];
            seen[row] |= 1 << col;
            let (mut min_c, mut max_c, mut min_r, mut max_r, mut cells) = (col, col, row, row, 0);
            while let Some((c, r)) = stack.pop() {
                cells += 1;
                min_c = min_c.min(c);
                max_c = max_c.max(c);
                min_r = min_r.min(r);
                max_r = max_r.max(r);
                for (dc, dr) in [
                    (-1i32, 0i32),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, 1),
                    (-1, 1),
                    (1, -1),
                ] {
                    let (nc, nr) = (c as i32 + dc, r as i32 + dr);
                    if nc < 0 || nr < 0 || nc >= MASK_COLS as i32 || nr >= MASK_ROWS as i32 {
                        continue;
                    }
                    let (nc, nr) = (nc as usize, nr as usize);
                    if set(mask, nc, nr) && !set(&seen, nc, nr) {
                        seen[nr] |= 1 << nc;
                        stack.push((nc, nr));
                    }
                }
            }
            found.push((
                cells,
                Rect::new(
                    min_c as f64 / MASK_COLS as f64,
                    min_r as f64 / MASK_ROWS as f64,
                    (max_c + 1 - min_c) as f64 / MASK_COLS as f64,
                    (max_r + 1 - min_r) as f64 / MASK_ROWS as f64,
                ),
            ));
        }
    }
    found
}

fn mask_of(rows: &[u32]) -> Option<[u32; MASK_ROWS]> {
    <[u32; MASK_ROWS]>::try_from(rows).ok()
}

/// Where text was written during a run of typing: the small changes a
/// keystroke makes, without the field lighting up or a button waking.
fn written_between(visual: &[VisualSample], start: f64, end: f64) -> Option<Rect> {
    visual
        .iter()
        .filter(|sample| sample.t >= start + 0.15 && sample.t <= end + 0.15)
        .filter_map(|sample| sample.rect)
        .filter(|rect| rect.area() < GLYPH_CHANGE_AREA)
        .reduce(Rect::union)
}

/// The largest patch of screen that changed between two times and is still
/// there once the screen settles, leaving out `ignore` (where the action
/// itself was).
fn largest_effect(
    visual: &[VisualSample],
    start: f64,
    end: f64,
    ignore: Option<&Rect>,
) -> Option<Rect> {
    let mut mask = [0u32; MASK_ROWS];
    for sample in visual
        .iter()
        .filter(|sample| sample.t >= start && sample.t <= end && sample.mask.len() == MASK_ROWS)
    {
        for (row, bits) in mask.iter_mut().zip(&sample.mask) {
            *row |= bits;
        }
    }
    if let Some(after) = visual
        .iter()
        .rev()
        .find(|sample| sample.t <= end + 0.05)
        .and_then(|sample| mask_of(&sample.detail))
    {
        for (row, bits) in mask.iter_mut().zip(after) {
            *row &= bits;
        }
    }
    patches(&mask)
        .into_iter()
        .filter(|(_, rect)| {
            ignore.is_none_or(|ignore| rect.intersection_area(ignore) < rect.area() * 0.5)
        })
        .max_by_key(|(cells, _)| *cells)
        .map(|(_, rect)| rect)
}

/// What a click left on screen: the part of it next to the click, and the
/// largest part of it somewhere else. Only what changed and is still there
/// once the screen settles counts, so a menu that closes is not an effect.
fn effects(
    visual: &[VisualSample],
    start: f64,
    end: f64,
    point: (f64, f64),
) -> (Option<Rect>, Option<Rect>) {
    let mut mask = [0u32; MASK_ROWS];
    for sample in visual
        .iter()
        .filter(|sample| sample.t >= start && sample.t <= end && sample.mask.len() == MASK_ROWS)
    {
        for (row, bits) in mask.iter_mut().zip(&sample.mask) {
            *row |= bits;
        }
    }
    if let Some(after) = visual
        .iter()
        .rev()
        .find(|sample| sample.t <= end + 0.05)
        .and_then(|sample| mask_of(&sample.detail))
    {
        for (row, bits) in mask.iter_mut().zip(after) {
            *row &= bits;
        }
    }
    let distance = |rect: &Rect| {
        let dx = (point.0 - point.0.clamp(rect.x, rect.right())).abs();
        let dy = (point.1 - point.1.clamp(rect.y, rect.bottom())).abs();
        dx.max(dy)
    };
    let found = patches(&mask);
    let near = found
        .iter()
        .filter(|(_, rect)| distance(rect) < RESULT_MIN_DISTANCE)
        .map(|(_, rect)| *rect)
        .reduce(Rect::union);
    let far = found
        .iter()
        .filter(|(cells, rect)| *cells >= RESULT_MIN_CELLS && distance(rect) >= RESULT_MIN_DISTANCE)
        .max_by_key(|(cells, _)| *cells)
        .map(|(_, rect)| *rect);
    (near, far)
}

/// A box pulled in to what there is to look at inside it. Rows and fields
/// are often far wider than their content, and a close-up should frame the
/// content.
fn trim_to_detail(visual: &[VisualSample], time: f64, rect: Rect) -> Rect {
    let Some(mask) = visual
        .iter()
        .rev()
        .find(|sample| sample.t <= time + 0.05)
        .and_then(|sample| mask_of(&sample.detail))
    else {
        return rect;
    };
    let cell = |value: f64, cells: usize| {
        ((value * cells as f64).floor().max(0.0) as usize).min(cells - 1)
    };
    let (first_col, last_col) = (
        cell(rect.x, MASK_COLS),
        cell(rect.right() - 1e-9, MASK_COLS),
    );
    let (first_row, last_row) = (
        cell(rect.y, MASK_ROWS),
        cell(rect.bottom() - 1e-9, MASK_ROWS),
    );
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for (row, bits) in mask.iter().enumerate().take(last_row + 1).skip(first_row) {
        for col in first_col..=last_col {
            if bits & (1 << col) == 0 {
                continue;
            }
            found = Some(match found {
                Some((c0, r0, c1, r1)) => (c0.min(col), r0.min(row), c1.max(col), r1.max(row)),
                None => (col, row, col, row),
            });
        }
    }
    match found {
        Some((c0, r0, c1, r1)) => {
            let content = Rect::new(
                c0 as f64 / MASK_COLS as f64,
                r0 as f64 / MASK_ROWS as f64,
                (c1 + 1 - c0) as f64 / MASK_COLS as f64,
                (r1 + 1 - r0) as f64 / MASK_ROWS as f64,
            );
            let x = content.x.max(rect.x);
            let y = content.y.max(rect.y);
            Rect::new(
                x,
                y,
                content.right().min(rect.right()) - x,
                content.bottom().min(rect.bottom()) - y,
            )
        }
        None => rect,
    }
}

/// How much of the screen holds something to look at once a moment has
/// settled, and the patch of it that the moment's focus sits in.
fn content_at(visual: &[VisualSample], time: f64, focus: &Rect) -> (f32, Option<Rect>) {
    let Some(mask) = visual
        .iter()
        .rev()
        .find(|sample| sample.t <= time + 0.05)
        .and_then(|sample| mask_of(&sample.detail))
    else {
        return (1.0, None);
    };
    let filled: u32 = mask.iter().map(|row| row.count_ones()).sum();
    let fill = filled as f32 / (MASK_COLS * MASK_ROWS) as f32;
    let found = patches(&mask);
    let near = found
        .iter()
        .filter(|(_, rect)| rect.intersection_area(focus) > 0.0)
        .max_by_key(|(cells, _)| *cells)
        .or_else(|| found.iter().max_by_key(|(cells, _)| *cells))
        .map(|(_, rect)| *rect);
    (fill, near)
}

fn hint_for(elements: &[ElementHint], at: f64, done: f64) -> Option<&ElementHint> {
    elements
        .iter()
        .filter(|hint| hint.rect.is_valid())
        .filter(|hint| !matches!(hint.kind.as_deref(), Some("hover" | "appear" | "scroll")))
        .filter(|hint| hint.t <= done + 0.4 && hint.t_end.unwrap_or(hint.t) >= at - 0.4)
        .min_by(|a, b| (a.t - at).abs().total_cmp(&(b.t - at).abs()))
}

fn focus_for(
    point: Option<(f64, f64)>,
    changed: Option<Rect>,
    hint: Option<&ElementHint>,
    frame_aspect: f64,
) -> Rect {
    let mut focus: Option<Rect> = None;
    let mut add = |rect: Rect| {
        focus = Some(focus.map_or(rect, |current| current.union(rect)));
    };
    if let Some((x, y)) = point {
        add(Rect::around(x, y, 0.06, 0.06 * frame_aspect));
    }
    if let Some(hint) = hint {
        add(hint.rect);
    }
    if let Some(changed) = changed
        .filter(|rect| rect.area() < LARGE_CHANGE_AREA || (hint.is_none() && point.is_none()))
    {
        add(changed);
    }
    focus
        .unwrap_or(Rect::FULL)
        .inflate(0.12, 0.12)
        .at_least(0.2, 0.2)
        .clamped()
}

/// Runs of typing with no click between them are one piece of writing, so
/// they share one focus: the whole of what was written.
fn share_typing_focus(moments: &mut [Moment]) {
    let mut first = 0;
    while first < moments.len() {
        if moments[first].kind != MomentKind::Type {
            first += 1;
            continue;
        }
        let mut after = first + 1;
        while after < moments.len()
            && match moments[after].kind {
                MomentKind::Type => moments[after].point.is_none(),
                MomentKind::Change | MomentKind::Wander => true,
                MomentKind::Click | MomentKind::Press | MomentKind::Scroll => false,
            }
        {
            after += 1;
        }
        let whole = moments[first..after]
            .iter()
            .filter(|moment| moment.kind == MomentKind::Type)
            .map(|moment| moment.focus)
            .reduce(Rect::union);
        if let Some(whole) = whole {
            for moment in moments[first..after]
                .iter_mut()
                .filter(|moment| moment.kind == MomentKind::Type)
            {
                moment.focus = whole;
            }
        }
        first = after;
    }
}

/// Runs of `true` as `(first, one past the last)`.
fn runs(flags: impl Iterator<Item = bool>) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut open: Option<usize> = None;
    let mut len = 0;
    for (index, flag) in flags.enumerate() {
        len = index + 1;
        match (flag, open) {
            (true, None) => open = Some(index),
            (false, Some(first)) => {
                runs.push((first, index));
                open = None;
            }
            _ => {}
        }
    }
    if let Some(first) = open {
        runs.push((first, len));
    }
    runs
}

fn analyze_clip(input: &SignalInput<'_>) -> (ClipSignals, Vec<Moment>) {
    let duration = input.duration.max(0.0);
    let clicks = clicks(input.cursor, duration);
    let (typing, presses) = typing(input.keyboard, duration);
    let activity = activity(input);
    let buckets = activity.len();
    let frame_aspect = f64::from(input.frame_width.max(1)) / f64::from(input.frame_height.max(1));
    let actions = actions(&clicks, &typing, &presses, input.elements, duration);

    let mut leads = Vec::with_capacity(actions.len());
    for (index, action) in actions.iter().enumerate() {
        let floor = if index == 0 {
            0.0
        } else {
            actions[index - 1].done() + 0.15
        };
        let floor = floor.min(action.at());
        let lead = walk_back(&activity.cursor, action.at(), floor, 0.3);
        leads.push(lead.min((action.at() - 0.25).max(floor)));
    }

    let mut moments = Vec::new();
    let mut covered = vec![false; buckets];
    let mut written_at: Option<Rect> = None;
    for (index, action) in actions.iter().enumerate() {
        let ceiling = leads.get(index + 1).copied().unwrap_or(duration);
        let done = action.done();
        let settled = walk_forward(&activity.visual, done, ceiling, 0.5);
        let end = settled
            .max((done + MIN_TAIL_SECS).min(ceiling))
            .max(done)
            .min(duration);
        let start = leads[index];
        let changed = changed_between(input.visual, action.at(), end);
        let (kind, point, text) = match action {
            Action::Click(click) => (MomentKind::Click, Some((click.x, click.y)), None),
            Action::Type { typing, click } => (
                MomentKind::Type,
                click.map(|click| (click.x, click.y)),
                Some(typing.text.clone()),
            ),
            Action::Press(_) => (MomentKind::Press, None, None),
            Action::Scroll { .. } => (MomentKind::Scroll, None, None),
        };
        let hint = hint_for(input.elements, action.at(), done);
        let changed_local = changed.filter(|rect| rect.area() < 0.6);
        let (focus, result) = match (action, point) {
            (Action::Click(_), Some(point)) => {
                let (near, far) = effects(input.visual, action.at(), end, point);
                (focus_for(Some(point), near, hint, frame_aspect), far)
            }
            (Action::Type { typing, .. }, _) => {
                let written = written_between(input.visual, typing.start, typing.end);
                let focus = match written {
                    Some(written) => focus_for(None, Some(written), None, frame_aspect),
                    None => focus_for(point, changed_local, hint, frame_aspect),
                };
                written_at = Some(focus);
                (focus, None)
            }
            (Action::Scroll { start, .. }, _) => {
                let landed = input
                    .elements
                    .iter()
                    .find(|hint| hint.kind.as_deref() == Some("scroll") && hint.t == *start)
                    .filter(|hint| hint.rect.is_valid())
                    .map(|hint| trim_to_detail(input.visual, end, hint.rect.clamped()));
                (
                    landed.map_or(Rect::FULL, |rect| rect.at_least(0.4, 0.4).clamped()),
                    None,
                )
            }
            (Action::Press(pressed), _) => {
                let appeared = input
                    .elements
                    .iter()
                    .filter(|hint| hint.kind.as_deref() == Some("appear") && hint.rect.is_valid())
                    .filter(|hint| hint.t >= *pressed && hint.t <= end + 0.3)
                    .map(|hint| trim_to_detail(input.visual, end, hint.rect))
                    .reduce(Rect::union);
                let sent = appeared
                    .or_else(|| {
                        largest_effect(input.visual, *pressed, end, written_at.as_ref())
                            .filter(|rect| rect.area() < LARGE_CHANGE_AREA)
                    })
                    .or_else(|| {
                        written_at.map(|written| {
                            Rect::new(
                                written.x,
                                written.y - written.h * 1.5,
                                written.w.max(0.34),
                                written.h * 2.5,
                            )
                            .clamped()
                        })
                    });
                (
                    focus_for(None, sent.or(changed_local), None, frame_aspect),
                    None,
                )
            }
            _ => (focus_for(point, changed_local, hint, frame_aspect), None),
        };
        let landed = result.and(point).map(|point| {
            let own = hint.map_or(Rect::around(point.0, point.1, 0.0, 0.0), |hint| hint.rect);
            own.union(Rect::around(point.0, point.1, 0.06, 0.06 * frame_aspect))
                .inflate(0.12, 0.12)
                .clamped()
        });
        for flag in covered
            .iter_mut()
            .take(bucket_of(end, buckets) + 1)
            .skip(bucket_of(start, buckets))
        {
            *flag = true;
        }
        let (fill, content) = content_at(input.visual, end, &focus);
        moments.push(Moment {
            id: 0,
            clip: input.clip,
            kind,
            start,
            end,
            at: action.at(),
            done,
            point: point.map(|(x, y)| [x, y]),
            text,
            label: match action {
                Action::Press(_) => Some("Enter".to_string()),
                Action::Scroll { start, .. } => input
                    .elements
                    .iter()
                    .find(|hint| hint.kind.as_deref() == Some("scroll") && hint.t == *start)
                    .and_then(|hint| hint.label.clone()),
                _ => hint.and_then(|hint| hint.label.clone()),
            },
            focus,
            action: landed,
            result: result.map(|rect| rect.inflate(0.06, 0.06).clamped()),
            changed,
            containers: hint
                .map(|hint| {
                    hint.containers
                        .iter()
                        .map(|container| container.rect.clamped())
                        .filter(Rect::is_valid)
                        .collect()
                })
                .unwrap_or_default(),
            fill,
            content,
            weight: 1.0,
        });
    }

    let passive = runs(
        covered
            .iter()
            .enumerate()
            .map(|(bucket, covered)| activity.any(bucket) && !covered),
    );
    for (first, after) in passive {
        let visual = activity.visual[first..after].iter().any(|flag| *flag);
        let start = first as f64 * BUCKET;
        let end = (after as f64 * BUCKET).min(duration);
        if !visual && end - start < MIN_PASSIVE_SECS {
            continue;
        }
        let by_itself = !activity.cursor[first..after].iter().any(|flag| *flag);
        let changed = changed_between(input.visual, start, end);
        let hint = input
            .elements
            .iter()
            .filter(|hint| hint.kind.as_deref() == Some("appear") && hint.rect.is_valid())
            .filter(|hint| hint.t >= start - 0.3 && hint.t <= end + 0.5)
            .min_by(|a, b| (a.t - end).abs().total_cmp(&(b.t - end).abs()));
        let focus = match (hint, changed.filter(|rect| rect.area() < 0.6)) {
            (Some(hint), _) => hint.rect.inflate(0.12, 0.12).at_least(0.2, 0.2).clamped(),
            (None, Some(rect)) => rect.inflate(0.12, 0.12).at_least(0.2, 0.2).clamped(),
            (None, None) => Rect::FULL,
        };
        let (fill, content) = content_at(input.visual, end, &focus);
        moments.push(Moment {
            id: 0,
            clip: input.clip,
            kind: if visual {
                MomentKind::Change
            } else {
                MomentKind::Wander
            },
            start: (start - 0.1).max(0.0),
            end: (end + 0.3).min(duration),
            at: start,
            done: end,
            point: None,
            text: None,
            label: hint.and_then(|hint| hint.label.clone()),
            focus,
            action: None,
            result: None,
            changed,
            containers: hint
                .map(|hint| {
                    hint.containers
                        .iter()
                        .map(|container| container.rect.clamped())
                        .filter(Rect::is_valid)
                        .collect()
                })
                .unwrap_or_default(),
            fill,
            content,
            weight: match (visual, by_itself) {
                (true, true) => 0.6,
                (true, false) => 0.3,
                _ => 0.1,
            },
        });
    }
    moments.sort_by(|a, b| a.start.total_cmp(&b.start));
    share_typing_focus(&mut moments);

    let idle: Vec<Span> = runs((0..buckets).map(|bucket| !activity.any(bucket)))
        .into_iter()
        .map(|(first, after)| Span {
            start: first as f64 * BUCKET,
            end: (after as f64 * BUCKET).min(duration),
        })
        .filter(|span| span.len() >= MIN_IDLE_SECS)
        .collect();

    (
        ClipSignals {
            clip: input.clip,
            duration,
            frame_width: input.frame_width,
            frame_height: input.frame_height,
            clicks,
            typing,
            idle,
            luma: input.luma,
            visual: input.visual.to_vec(),
        },
        moments,
    )
}
