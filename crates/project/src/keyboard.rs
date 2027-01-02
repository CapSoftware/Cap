use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::Path;

pub const KEYBOARD_EVENTS_FILE_NAME: &str = "keyboard.bin";
pub const LEGACY_KEYBOARD_EVENTS_FILE_NAME: &str = "keyboard.json";
const KEYBOARD_EVENTS_MAGIC: &[u8; 6] = b"CPKB01";

#[cfg(test)]
mod projection_tests;

#[derive(Serialize, Deserialize, Clone, Type, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyPressEvent {
    pub key: String,
    pub key_code: String,
    pub time_ms: f64,
    pub down: bool,
}

impl PartialOrd for KeyPressEvent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        self.time_ms.partial_cmp(&other.time_ms)
    }
}

#[derive(Default, Serialize, Deserialize, Debug, Clone, Type)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardEvents {
    pub presses: Vec<KeyPressEvent>,
}

impl KeyboardEvents {
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let bytes =
            std::fs::read(path).map_err(|e| format!("Failed to open keyboard events file: {e}"))?;
        Self::from_bytes(&bytes, path)
    }

    pub fn from_bytes(bytes: &[u8], source_path: &Path) -> Result<Self, String> {
        let config = bincode::config::standard();

        if let Some(payload) = bytes.strip_prefix(KEYBOARD_EVENTS_MAGIC) {
            return bincode::serde::decode_from_slice::<Self, _>(payload, config)
                .map(|(events, _)| events)
                .map_err(|e| format!("Failed to parse keyboard events binary payload: {e}"));
        }

        if source_path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension == "bin")
            && let Ok((events, _)) = bincode::serde::decode_from_slice::<Self, _>(bytes, config)
        {
            return Ok(events);
        }

        serde_json::from_slice(bytes)
            .map_err(|e| format!("Failed to parse keyboard events legacy JSON: {e}"))
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let mut bytes = KEYBOARD_EVENTS_MAGIC.to_vec();
        bincode::serde::encode_into_std_write(self, &mut bytes, bincode::config::standard())
            .map_err(|e| format!("Failed to serialize keyboard events: {e}"))?;
        Ok(bytes)
    }

    pub fn write_to_file(&self, path: &Path) -> Result<(), String> {
        std::fs::write(path, self.to_bytes()?)
            .map_err(|e| format!("Failed to write keyboard events file: {e}"))
    }
}

const MODIFIER_KEYS: &[&str] = &[
    "LShift", "RShift", "LControl", "RControl", "LAlt", "RAlt", "LOption", "ROption", "LMeta",
    "RMeta", "Meta", "Command", "RCommand",
];

const SPECIAL_KEY_SYMBOLS: &[(&str, &str)] = &[
    ("Enter", "⏎"),
    ("Return", "⏎"),
    ("Tab", "⇥"),
    ("Backspace", "⌫"),
    ("Delete", "⌦"),
    ("Escape", "⎋"),
    ("Space", "␣"),
    ("Up", "↑"),
    ("Down", "↓"),
    ("Left", "←"),
    ("Right", "→"),
    ("Home", "⇱"),
    ("End", "⇲"),
    ("PageUp", "⇞"),
    ("PageDown", "⇟"),
];

/// Key presses made by hand in the editor, rather than recorded, carry ids
/// with this prefix so regenerating from a recording keeps them.
pub const MANUAL_KEYBOARD_PREFIX: &str = "kb-manual-";

pub fn is_manual_keyboard_segment(segment: &KeyboardTrackSegment) -> bool {
    segment.id.starts_with(MANUAL_KEYBOARD_PREFIX)
}

/// The text a hand-made key press shows, from what was typed for it. A
/// shortcut can be written in words, joined by `+` or spaces, as in
/// `cmd+shift+p` or `ctrl k`, and becomes its keys' symbols; a named key on
/// its own (`enter`, `tab`, `esc`, ...) becomes its symbol; anything else is
/// typed text and shows as written.
pub fn manual_key_text(input: &str) -> String {
    let input = input.trim();
    let modifier = |word: &str| -> Option<char> {
        match word.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "win" | "windows" | "⌘" => Some('⌘'),
            "ctrl" | "control" | "⌃" => Some('⌃'),
            "alt" | "opt" | "option" | "⌥" => Some('⌥'),
            "shift" | "⇧" => Some('⇧'),
            _ => None,
        }
    };
    let named = |word: &str| -> Option<char> {
        match word.to_ascii_lowercase().as_str() {
            "enter" | "return" => Some('⏎'),
            "tab" => Some('⇥'),
            "esc" | "escape" => Some('⎋'),
            "space" => Some('␣'),
            "backspace" => Some('⌫'),
            "delete" | "del" => Some('⌦'),
            "up" => Some('↑'),
            "down" => Some('↓'),
            "left" => Some('←'),
            "right" => Some('→'),
            _ => None,
        }
    };
    let words: Vec<&str> = if input.contains('+') {
        input.split('+').map(str::trim).collect()
    } else {
        input.split_whitespace().collect()
    };
    // Without a `+`, the last word must name one key, so a phrase such as
    // "super cool" or "alt text" stays typed text.
    let one_key = |word: &str| {
        modifier(word).is_some()
            || named(word).is_some()
            || word.chars().count() == 1
            || word
                .strip_prefix(['F', 'f'])
                .and_then(|number| number.parse::<u8>().ok())
                .is_some_and(|number| (1..=24).contains(&number))
    };
    let shortcut = words.len() > 1
        && words[..words.len() - 1]
            .iter()
            .all(|word| modifier(word).is_some())
        && (input.contains('+') || one_key(words[words.len() - 1]));
    if shortcut {
        let last = words[words.len() - 1];
        let mut text: String = words[..words.len() - 1]
            .iter()
            .filter_map(|word| modifier(word))
            .collect();
        match (modifier(last), named(last)) {
            (Some(symbol), _) | (None, Some(symbol)) => text.push(symbol),
            _ => text.extend(last.chars().flat_map(char::to_uppercase)),
        }
        return text;
    }
    if words.len() == 1
        && let Some(symbol) = named(words[0])
    {
        return symbol.to_string();
    }
    input.to_string()
}

/// One key press of a run the composer lays out: its text, where it starts
/// after the first, and how long it stays up, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct ManualKeyRun {
    pub text: String,
    pub offset: f64,
    pub length: f64,
}

/// Lays `text` out as the key presses that show it, back to back. A
/// shortcut is always one; typed text is one long key (`sentence`), a key
/// per word typed out letter by letter (`words`), or a key per keystroke
/// (`keys`), each held a beat before the next, the last held to be read.
pub fn manual_key_runs(text: &str, split: &str) -> Vec<ManualKeyRun> {
    // Long enough to read before the next word types in over it.
    const WORD_HOLD: f64 = 0.55;
    const KEY_HOLD: f64 = 0.16;
    let shortcut = is_manual_shortcut_text(text);
    let pieces: Vec<String> = match split {
        _ if shortcut => vec![text.to_string()],
        "keys" => typed_characters(text)
            .into_iter()
            .map(|piece| {
                if piece == " " {
                    "␣".to_string()
                } else {
                    piece
                }
            })
            .collect(),
        "sentence" => vec![text.to_string()],
        _ => text.split_whitespace().map(str::to_string).collect(),
    };
    let count = pieces.len();
    let mut offset = 0.0;
    pieces
        .into_iter()
        .enumerate()
        .filter(|(_, piece)| !piece.is_empty())
        .map(|(index, piece)| {
            let keys = manual_key_presses(&piece);
            let length = if index + 1 == count {
                manual_key_length(&keys)
            } else {
                let typing = keys.iter().map(|key| key.time_offset).fold(0.0, f64::max) / 1000.0;
                typing + if split == "keys" { KEY_HOLD } else { WORD_HOLD }
            };
            let run = ManualKeyRun {
                text: piece,
                offset,
                length,
            };
            offset += length;
            run
        })
        .collect()
}

/// Any modifier makes hand-made text a shortcut, Shift too: `shift+tab` is
/// struck together, never split into keys of its own.
fn is_manual_shortcut_text(text: &str) -> bool {
    text.contains(['⌘', '⌥', '⌃', '⇧'])
}

/// Whether `segment` is a shortcut made by hand. Recorded text is never read
/// this way: there Shift before a letter is a capital typed.
pub fn is_manual_shortcut_segment(segment: &KeyboardTrackSegment) -> bool {
    is_manual_keyboard_segment(segment) && is_manual_shortcut_text(&segment.display_text)
}

/// Whether the keys of `segment` are presses of one combination rather than
/// characters typed one by one. A key made by hand is one only as a
/// shortcut. A recorded one is a shortcut struck once or again, or one key
/// struck again whose label is not that character repeated; several letters
/// typed with a modifier held are still one key per character.
fn is_one_combination(segment: &KeyboardTrackSegment) -> bool {
    if is_manual_keyboard_segment(segment) {
        return is_manual_shortcut_text(&segment.display_text);
    }
    let one_key = segment.keys.len() > 1
        && segment
            .keys
            .iter()
            .all(|key| key.key == segment.keys[0].key);
    let key_per_character = segment.display_text.chars().count() == segment.keys.len();
    if segment.display_text.contains(['⌃', '⌥', '⌘']) {
        let struck = segment
            .keys
            .iter()
            .filter(|key| !is_modifier_key(&key.key))
            .count();
        return one_key || !key_per_character || struck <= 1;
    }
    if !one_key {
        return false;
    }
    let mut chars = segment.display_text.chars();
    let first = chars.next();
    !(key_per_character && chars.all(|c| Some(c) == first))
}

/// `text` as the characters a reader sees, so an accent, a skin tone, a flag
/// or a joined emoji never becomes a key of its own.
pub fn typed_characters(text: &str) -> Vec<String> {
    let extends_previous = |c: char| {
        matches!(
            c as u32,
            0x0300..=0x036F
                | 0x1AB0..=0x1AFF
                | 0x1DC0..=0x1DFF
                | 0x20D0..=0x20FF
                | 0xFE20..=0xFE2F
                | 0x200D
                | 0xFE00..=0xFE0F
                | 0x1F3FB..=0x1F3FF
                | 0xE0020..=0xE007F
                | 0xE0100..=0xE01EF
        )
    };
    let mut pieces: Vec<String> = Vec::new();
    let mut after_joiner = false;
    let mut half_flag = false;
    for c in text.chars().filter(|c| !c.is_control()) {
        let regional = ('\u{1F1E6}'..='\u{1F1FF}').contains(&c);
        let pairs_flag = regional && half_flag;
        match pieces.last_mut() {
            Some(last) if after_joiner || pairs_flag || extends_previous(c) => last.push(c),
            _ => pieces.push(c.to_string()),
        }
        after_joiner = c == '\u{200D}';
        half_flag = regional && !pairs_flag;
    }
    pieces
}

/// How long a hand-made key press stays up: long enough to strike its last
/// key and then be read, and never shorter than a glance.
pub fn manual_key_length(keys: &[KeyPressDisplay]) -> f64 {
    const READ_SECS: f64 = 1.1;
    const MIN_SECS: f64 = 1.2;
    let last = keys
        .iter()
        .map(|key| key.time_offset)
        .fold(0.0_f64, f64::max);
    (last / 1000.0 + READ_SECS).max(MIN_SECS)
}

/// The keys a hand-made key press strikes, from its text: a shortcut's
/// modifiers go down together with its key a beat behind, and typed text
/// one key after another at a typist's pace. Offsets are milliseconds from
/// the segment's start, as recorded keys carry them.
pub fn manual_key_presses(display_text: &str) -> Vec<KeyPressDisplay> {
    const TYPING_GAP_MS: f64 = 110.0;
    const SHORTCUT_KEY_MS: f64 = 70.0;
    let key_name = |c: char| -> String {
        match c {
            '⌘' => "Meta".into(),
            '⌥' => "LAlt".into(),
            '⇧' => "LShift".into(),
            '⌃' => "LControl".into(),
            ' ' | '␣' => "Space".into(),
            other => SPECIAL_KEY_SYMBOLS
                .iter()
                .find(|(_, symbol)| symbol.chars().eq(std::iter::once(other)))
                .map(|(key, _)| (*key).to_string())
                .unwrap_or_else(|| other.to_uppercase().collect()),
        }
    };
    let shortcut = is_manual_shortcut_text(display_text);
    let chars: Vec<char> = display_text.chars().filter(|c| !c.is_control()).collect();
    // A shortcut's key after its modifiers is one key even when its name
    // takes several characters, as F5 does, and strikes once.
    let modifiers = chars
        .iter()
        .take_while(|c| matches!(c, '⌘' | '⌥' | '⇧' | '⌃'))
        .count();
    let tail: String = chars[modifiers..].iter().collect();
    let keys: Vec<String> = if shortcut && is_function_key_name(&tail) {
        chars[..modifiers]
            .iter()
            .map(|c| key_name(*c))
            .chain(std::iter::once(tail))
            .collect()
    } else {
        chars.iter().map(|c| key_name(*c)).collect()
    };
    let mut offset = 0.0;
    keys.into_iter()
        .map(|key| {
            let time_offset = if shortcut {
                if is_modifier_key(&key) {
                    0.0
                } else {
                    SHORTCUT_KEY_MS
                }
            } else {
                let at = offset;
                offset += TYPING_GAP_MS;
                at
            };
            KeyPressDisplay { key, time_offset }
        })
        .collect()
}

fn is_function_key_name(name: &str) -> bool {
    name.strip_prefix('F')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=24).contains(&number))
}

pub(crate) fn is_modifier_key(key: &str) -> bool {
    MODIFIER_KEYS.contains(&key)
}

fn special_key_symbol(key: &str) -> Option<&'static str> {
    SPECIAL_KEY_SYMBOLS
        .iter()
        .find(|&&(k, _)| k == key)
        .map(|&(_, symbol)| symbol)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Modifiers {
    control: bool,
    option: bool,
    shift: bool,
    command: bool,
}

impl Modifiers {
    fn from_keys(keys: &[impl AsRef<str>]) -> Self {
        let has = |names: &[&str]| keys.iter().any(|key| names.contains(&key.as_ref()));
        Self {
            control: has(&["LControl", "RControl"]),
            option: has(&["LAlt", "RAlt", "LOption", "ROption"]),
            shift: has(&["LShift", "RShift"]),
            command: has(&["LMeta", "RMeta", "Meta", "Command", "RCommand"]),
        }
    }

    fn shift_only(self) -> bool {
        self.shift && !self.control && !self.option && !self.command
    }

    fn prefix(self) -> String {
        let mut prefix = String::new();
        if self.control {
            prefix.push('⌃');
        }
        if self.option {
            prefix.push('⌥');
        }
        if self.shift {
            prefix.push('⇧');
        }
        if self.command {
            prefix.push('⌘');
        }
        prefix
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct KeyPressDisplay {
    pub key: String,
    pub time_offset: f64,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardTrackSegment {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub display_text: String,
    #[serde(default)]
    pub keys: Vec<KeyPressDisplay>,
    #[serde(default)]
    pub fade_duration_override: Option<f32>,
    #[serde(default)]
    pub position_override: Option<String>,
    #[serde(default)]
    pub color_override: Option<String>,
    #[serde(default)]
    pub background_color_override: Option<String>,
    #[serde(default)]
    pub font_size_override: Option<u32>,
    #[serde(default)]
    pub uppercase_override: Option<bool>,
}

impl KeyboardTrackSegment {
    pub fn remap_times(&mut self, map: impl Fn(f64) -> f64) {
        let old_start = self.start;
        let new_start = map(old_start);
        for key in &mut self.keys {
            key.time_offset =
                ((map(old_start + key.time_offset / 1000.0) - new_start) * 1000.0).max(0.0);
        }
        self.start = new_start;
        self.end = map(self.end).max(new_start);
    }

    #[inline]
    pub fn ripple_delete(&mut self, cut_start: f64, cut_end: f64, shift: f64) -> bool {
        if self.end <= cut_start {
            return true;
        }
        if self.start >= cut_start && self.end <= cut_end {
            return false;
        }
        self.rebase_after_cut(cut_start, cut_end, shift)
    }

    fn rebase_after_cut(&mut self, cut_start: f64, cut_end: f64, shift: f64) -> bool {
        let old_start = self.start;
        let retained = |key: &KeyPressDisplay| {
            let time = old_start + key.time_offset / 1000.0;
            time < cut_start || time >= cut_end
        };
        let removes_keys = !self.keys.iter().all(retained);
        // A shortcut is one combination, not typed text: a cut through some
        // of its presses keeps its label. Shortcut or typed text, it goes
        // when no key besides its modifiers is left.
        if removes_keys {
            let key_left = self
                .keys
                .iter()
                .any(|key| retained(key) && !is_modifier_key(&key.key));
            if !key_left {
                return false;
            }
            if !is_one_combination(self) {
                if self.display_text.chars().count() != self.keys.len() {
                    return false;
                }
                let mut text = String::with_capacity(self.display_text.len());
                for (ch, key) in self.display_text.chars().zip(&self.keys) {
                    if retained(key) {
                        text.push(ch);
                    }
                }
                self.display_text = text;
            }
        }
        if self.start >= cut_end {
            self.start -= shift;
            self.end -= shift;
        } else if self.start < cut_start && self.end > cut_end {
            self.end -= shift;
        } else if self.start < cut_start {
            self.end = cut_start;
        } else {
            self.start = cut_end - shift;
            self.end = (self.end - shift).max(self.start);
        }
        let new_start = self.start;
        self.keys.retain_mut(|key| {
            if removes_keys && !retained(key) {
                return false;
            }
            let time = old_start + key.time_offset / 1000.0;
            let mapped = if time >= cut_end { time - shift } else { time };
            key.time_offset = ((mapped - new_start) * 1000.0).max(0.0);
            true
        });
        self.end > self.start && (!removes_keys || !self.keys.is_empty())
    }

    pub fn split_at(&self, at: f64) -> Option<(Self, Self)> {
        if !at.is_finite() || at <= self.start || at >= self.end {
            return None;
        }
        if self.keys.is_empty() {
            let mut left = self.clone();
            let mut right = self.clone();
            left.end = at;
            right.start = at;
            return Some((left, right));
        }
        let combination = is_one_combination(self);
        if !combination && self.display_text.chars().count() != self.keys.len() {
            return None;
        }
        let left_count = self
            .keys
            .iter()
            .filter(|key| self.start + key.time_offset / 1000.0 < at)
            .count();
        if left_count == 0 || left_count == self.keys.len() {
            return None;
        }
        let part = |start, end, count| Self {
            id: self.id.clone(),
            start,
            end,
            display_text: if combination {
                self.display_text.clone()
            } else {
                String::with_capacity(count)
            },
            keys: Vec::with_capacity(count),
            fade_duration_override: self.fade_duration_override,
            position_override: self.position_override.clone(),
            color_override: self.color_override.clone(),
            background_color_override: self.background_color_override.clone(),
            font_size_override: self.font_size_override,
            uppercase_override: self.uppercase_override,
        };
        let mut left = part(self.start, at, left_count);
        let mut right = part(at, self.end, self.keys.len() - left_count);
        let mut chars = self.display_text.chars();
        for key in &self.keys {
            let absolute = self.start + key.time_offset / 1000.0;
            let half = if absolute < at {
                left.keys.push(key.clone());
                &mut left
            } else {
                right.keys.push(KeyPressDisplay {
                    key: key.key.clone(),
                    time_offset: (absolute - at) * 1000.0,
                });
                &mut right
            };
            if !combination {
                half.display_text.push(chars.next()?);
            }
        }
        let struck = |half: &Self| half.keys.iter().any(|key| !is_modifier_key(&key.key));
        // A modifier held over typed keys shows with them, so typed text is
        // held to this as a shortcut is.
        if !(struck(&left) && struck(&right)) {
            return None;
        }
        Some((left, right))
    }
}

/// Whether any recording in the project captured key presses, so its keys
/// can be generated. A blank project gains some when a recording is imported.
pub fn project_has_keyboard_capture(meta: &crate::RecordingMeta) -> bool {
    let Some(crate::StudioRecordingMeta::MultipleSegments { inner }) = meta.studio_meta() else {
        return false;
    };
    inner.segments.iter().any(|take| {
        take.keyboard
            .as_ref()
            .is_some_and(|path| meta.path(path).exists())
            || take.display.path.parent().is_some_and(|directory| {
                [KEYBOARD_EVENTS_FILE_NAME, LEGACY_KEYBOARD_EVENTS_FILE_NAME]
                    .into_iter()
                    .any(|name| meta.path(&directory.join(name)).exists())
            })
    })
}

fn load_project_keyboard_events(
    meta: &crate::RecordingMeta,
) -> Result<Vec<(KeyboardEvents, f64)>, String> {
    let Some(crate::StudioRecordingMeta::MultipleSegments { inner }) = meta.studio_meta() else {
        return Ok(Vec::new());
    };
    inner
        .segments
        .iter()
        .map(|take| {
            let path = take.keyboard.clone().or_else(|| {
                let directory = take.display.path.parent()?;
                [KEYBOARD_EVENTS_FILE_NAME, LEGACY_KEYBOARD_EVENTS_FILE_NAME]
                    .into_iter()
                    .map(|name| directory.join(name))
                    .find(|path| meta.path(path).exists())
            });
            let events = match path {
                Some(path) => KeyboardEvents::load_from_file(&meta.path(&path))?,
                None => KeyboardEvents::default(),
            };
            Ok((events, take.latest_start_time().unwrap_or(0.0)))
        })
        .collect()
}

pub fn has_recorded_keyboard_events(meta: &crate::RecordingMeta) -> bool {
    load_project_keyboard_events(meta).is_ok_and(|takes| {
        takes
            .into_iter()
            .any(|(events, _)| !events.presses.is_empty())
    })
}

pub fn generate_project_keyboard_segments(
    meta: &crate::RecordingMeta,
    timeline: &crate::TimelineConfiguration,
    settings: &crate::KeyboardSettings,
) -> Result<Vec<KeyboardTrackSegment>, String> {
    let takes = load_project_keyboard_events(meta)?;
    Ok(project_keyboard_events(&takes, timeline, settings))
}

/// The generated segments, and whether the edit keeps key presses that
/// these settings leave out, so an empty result can say no shortcuts were
/// pressed rather than no keys at all.
pub fn generate_project_keyboard_segments_reporting(
    meta: &crate::RecordingMeta,
    timeline: &crate::TimelineConfiguration,
    settings: &crate::KeyboardSettings,
) -> Result<(Vec<KeyboardTrackSegment>, bool), String> {
    let takes = load_project_keyboard_events(meta)?;
    Ok(keyboard_segments_reporting(&takes, timeline, settings))
}

fn keyboard_segments_reporting(
    takes: &[(KeyboardEvents, f64)],
    timeline: &crate::TimelineConfiguration,
    settings: &crate::KeyboardSettings,
) -> (Vec<KeyboardTrackSegment>, bool) {
    let segments = project_keyboard_events(takes, timeline, settings);
    let others_pressed = segments.is_empty()
        && !settings.show_typing
        && !project_keyboard_events(
            takes,
            timeline,
            &crate::KeyboardSettings {
                show_typing: true,
                ..settings.clone()
            },
        )
        .is_empty();
    (segments, others_pressed)
}

fn legacy_keyboard_capture_offset(meta: &crate::RecordingMeta, recording_clip: u32) -> f64 {
    match meta.studio_meta() {
        Some(crate::StudioRecordingMeta::MultipleSegments { inner }) => inner
            .segments
            .get(recording_clip as usize)
            .and_then(|take| take.latest_start_time())
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

fn project_legacy_keyboard_track(
    meta: &crate::RecordingMeta,
    timeline: &crate::TimelineConfiguration,
    settings: &crate::KeyboardSettings,
) -> Vec<KeyboardTrackSegment> {
    let offsets = crate::caption_timing::clip_timeline_offsets(timeline);
    let holds = timeline.hold_windows();
    let to_output = |effective: f64, end: bool| {
        let mut output = effective;
        for (start, finish) in &holds {
            if output > *start || (!end && output == *start) {
                output += finish - start;
            } else {
                break;
            }
        }
        output
    };
    let mut result: Vec<_> = timeline
        .keyboard_segments
        .iter()
        .filter(|segment| segment.id.starts_with("kb-edit-") || is_manual_keyboard_segment(segment))
        .cloned()
        .collect();
    for (index, clip) in timeline.segments.iter().enumerate() {
        if !clip.timescale.is_finite() || clip.timescale <= 0.0 {
            continue;
        }
        let offset = legacy_keyboard_capture_offset(meta, clip.recording_clip);
        let source_start = clip.start + offset;
        let source_end = clip.end + offset;
        for previous in &timeline.keyboard_segments {
            if previous.id.starts_with("kb-edit-") || is_manual_keyboard_segment(previous) {
                continue;
            }
            let start = previous.start.max(source_start);
            let end = previous.end.min(source_end);
            if !start.is_finite() || !end.is_finite() || end <= start {
                continue;
            }
            let map = |time: f64, end: bool| {
                to_output(offsets[index] + (time - source_start) / clip.timescale, end)
            };
            let mut segment = previous.clone();
            segment.id = format!("kb-edit-legacy-{index}-{}", previous.id);
            segment.start = map(start, false);
            segment.end = map(end, true);
            let retained: Vec<bool> = previous
                .keys
                .iter()
                .map(|key| {
                    let time = previous.start + key.time_offset / 1000.0;
                    time >= source_start && time < source_end
                })
                .collect();
            if retained.iter().any(|keep| !keep) {
                let chars: Vec<char> = previous.display_text.chars().collect();
                if chars.len() != previous.keys.len() || !retained.iter().any(|keep| *keep) {
                    continue;
                }
                segment.display_text = chars
                    .into_iter()
                    .zip(&retained)
                    .filter_map(|(ch, keep)| keep.then_some(ch))
                    .collect();
            }
            segment.keys = previous
                .keys
                .iter()
                .zip(retained)
                .filter(|(_, keep)| *keep)
                .map(|(key, _)| KeyPressDisplay {
                    key: key.key.clone(),
                    time_offset: ((map(previous.start + key.time_offset / 1000.0, false)
                        - segment.start)
                        * 1000.0)
                        .max(0.0),
                })
                .collect();
            segment.fade_duration_override = Some(
                previous
                    .fade_duration_override
                    .unwrap_or(settings.fade_duration)
                    / clip.timescale as f32,
            );
            result.push(segment);
        }
    }
    result.sort_by(|a, b| a.start.total_cmp(&b.start));
    result
}

fn legacy_keyboard_tracks_match(
    generated: &[KeyboardTrackSegment],
    saved: &[KeyboardTrackSegment],
) -> bool {
    generated.len() == saved.len()
        && generated.iter().zip(saved).all(|(generated, saved)| {
            generated.id == saved.id
                && (generated.start - saved.start).abs() <= 1e-6
                && (generated.end - saved.end).abs() <= 1e-6
                && generated.display_text == saved.display_text
                && generated.keys.len() == saved.keys.len()
                && generated
                    .keys
                    .iter()
                    .zip(&saved.keys)
                    .all(|(a, b)| a.key == b.key && (a.time_offset - b.time_offset).abs() <= 1e-3)
        })
}

fn legacy_keyboard_after_cuts(
    legacy: &[KeyboardTrackSegment],
    timeline: &crate::TimelineConfiguration,
) -> Option<Vec<KeyboardTrackSegment>> {
    if timeline.segments.is_empty()
        || !timeline.transitions.is_empty()
        || !timeline.hold_windows().is_empty()
        || timeline.segments.iter().any(|clip| {
            clip.recording_clip != 0
                || !clip.timescale.is_finite()
                || (clip.timescale - 1.0).abs() > 1e-6
                || !clip.start.is_finite()
                || clip.start < 0.0
                || !clip.end.is_finite()
                || clip.end <= clip.start
        })
        || timeline
            .segments
            .windows(2)
            .any(|pair| pair[0].end > pair[1].start)
    {
        return None;
    }
    let mut projected = legacy.to_vec();
    for index in (0..timeline.segments.len()).rev() {
        let cut_start = index
            .checked_sub(1)
            .map(|previous| timeline.segments[previous].end)
            .unwrap_or(0.0);
        let cut_end = timeline.segments[index].start;
        let shift = cut_end - cut_start;
        if shift <= 1e-6 {
            continue;
        }
        projected.retain_mut(|segment| {
            if segment.end <= cut_start {
                return true;
            }
            if segment.start >= cut_end {
                segment.start -= shift;
                segment.end -= shift;
            } else if segment.start >= cut_start && segment.end <= cut_end {
                return false;
            } else if segment.start < cut_start && segment.end > cut_end {
                segment.end -= shift;
            } else if segment.start < cut_start {
                segment.end = cut_start;
            } else {
                segment.start = cut_start;
                segment.end = (segment.end - shift).max(cut_start);
            }
            true
        });
    }
    Some(projected)
}

struct GroupPress {
    event: usize,
    group: usize,
}

#[derive(Clone, Copy)]
struct LegacyStyle<'a> {
    segment: &'a KeyboardTrackSegment,
    same_poll: bool,
}

fn restore_keyboard_styles(
    grouped: &mut [KeyboardTrackSegment],
    presses: &[GroupPress],
    events: &KeyboardEvents,
    styles: &[Option<LegacyStyle<'_>>],
    held_count: usize,
    show_special_keys: bool,
) {
    for group in presses.chunk_by(|a, b| a.group == b.group) {
        let segment = &mut grouped[group[0].group];
        // Held modifiers are replayed at a trim to rebuild the label.
        // Only use their style if the label has no recorded press in this clip.
        let has_recorded_press = group.last().is_some_and(|press| press.event >= held_count);
        let mut candidates = group.iter().filter_map(|press| {
            if has_recorded_press && press.event < held_count {
                return None;
            }
            let event = &events.presses[press.event];
            let LegacyStyle {
                segment: style,
                same_poll,
            } = styles[press.event]?;
            // Legacy Space can close a modifier label without owning it.
            // Only a standalone Space label can style an unmodified Space.
            if event.key == "Space"
                && segment.display_text == "␣"
                && style.display_text != segment.display_text
            {
                return None;
            }
            if !show_special_keys
                && event.key != "Space"
                && let Some(symbol) = special_key_symbol(&event.key)
            {
                let prefix = segment.display_text.strip_suffix(symbol)?;
                if prefix.is_empty() {
                    return None;
                }
                // Legacy labels see the whole poll, including releases after
                // this strike. A freshly pressed modifier can still own it.
                if let [key] = style.keys.as_slice()
                    && style.display_text != prefix
                    && !(same_poll
                        && is_modifier_key(&key.key)
                        && prefix.contains(&Modifiers::from_keys(&[&key.key]).prefix()))
                {
                    return None;
                }
            }
            Some((event.time_ms, style))
        });
        let Some((time, first)) = candidates.next() else {
            continue;
        };
        // Repeats share one label. Keep the first poll with a surviving
        // group, using its last visible style for simultaneous presses.
        let previous = candidates
            .take_while(|(at, _)| *at == time)
            .last()
            .map_or(first, |(_, style)| style);
        segment.fade_duration_override = previous.fade_duration_override;
        segment.position_override = previous.position_override.clone();
        segment.color_override = previous.color_override.clone();
        segment.background_color_override = previous.background_color_override.clone();
        segment.font_size_override = previous.font_size_override;
        segment.uppercase_override = previous.uppercase_override;
    }
}

pub fn synchronize_legacy_keyboard(
    meta: &crate::RecordingMeta,
    project: &mut crate::ProjectConfiguration,
) {
    let Some(timeline) = &mut project.timeline else {
        return;
    };
    if timeline.keyboard_segments.is_empty()
        || timeline
            .keyboard_segments
            .iter()
            .all(|segment| segment.id.starts_with("kb-edit-"))
    {
        return;
    }
    let settings = project
        .keyboard
        .as_ref()
        .map(|keyboard| keyboard.settings.clone())
        .unwrap_or_default();
    let takes = load_project_keyboard_events(meta).ok();
    let mut ordered: Vec<_> = takes
        .iter()
        .flatten()
        .enumerate()
        .flat_map(|(take, (events, _))| events.presses.iter().map(move |event| (take, event)))
        .collect();
    ordered.sort_by(|a, b| a.1.time_ms.total_cmp(&b.1.time_ms));
    let events = KeyboardEvents {
        presses: ordered.iter().map(|(_, event)| (*event).clone()).collect(),
    };
    let mut legacy_presses = Vec::new();
    let legacy = group_keys(
        &events,
        settings.grouping_threshold_ms,
        f64::from(settings.linger_duration) * 1000.0,
        settings.show_modifiers,
        settings.show_special_keys,
        EditingShortcuts::Legacy(&mut legacy_presses),
    );
    let unchanged =
        takes.is_some() && legacy_keyboard_tracks_match(&legacy, &timeline.keyboard_segments);
    let stale_cut_track = takes.as_ref().is_some_and(|takes| takes.len() == 1)
        && legacy_keyboard_after_cuts(&legacy, timeline).is_some_and(|projected| {
            legacy_keyboard_tracks_match(&projected, &timeline.keyboard_segments)
        });
    if !unchanged && !stale_cut_track {
        timeline.keyboard_segments = project_legacy_keyboard_track(meta, timeline, &settings);
        return;
    }
    let takes = takes.as_deref().unwrap_or_default();
    let saved: std::collections::HashMap<_, _> = timeline
        .keyboard_segments
        .iter()
        .map(|segment| (segment.id.as_str(), segment))
        .collect();
    // A poll can contain identical keys on either side of a modifier
    // change. Keep each press's group in the same stable order as for_clip.
    let mut styles = vec![Vec::new(); takes.len()];
    let mut presses = legacy_presses.into_iter().peekable();
    for (index, (take, event)) in ordered.into_iter().enumerate() {
        let style = presses
            .next_if(|press| press.event == index)
            .and_then(|press| {
                let group = &legacy[press.group];
                Some(LegacyStyle {
                    segment: saved.get(group.id.as_str())?,
                    same_poll: group.start == event.time_ms / 1000.0,
                })
            });
        if event.time_ms.is_finite() {
            styles[take].push(style);
        }
    }
    timeline.keyboard_segments =
        project_keyboard_events_with_styles(takes, timeline, &settings, Some(&styles));
}

struct PreparedKeyboardEvents<'a> {
    ordered: Vec<&'a KeyPressEvent>,
    modifiers: Option<[Vec<usize>; MODIFIER_KEYS.len()]>,
    indexed_until: usize,
}

impl<'a> PreparedKeyboardEvents<'a> {
    fn new(events: &'a KeyboardEvents) -> Self {
        let mut ordered: Vec<_> = events
            .presses
            .iter()
            .filter(|event| event.time_ms.is_finite())
            .collect();
        ordered.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        Self {
            ordered,
            modifiers: None,
            indexed_until: 0,
        }
    }

    fn for_clip(
        &mut self,
        source_start: f64,
        source_end: f64,
    ) -> impl Iterator<Item = (&KeyPressEvent, bool, usize)> {
        let first = self
            .ordered
            .partition_point(|event| event.time_ms / 1000.0 < source_start);
        let last = self
            .ordered
            .partition_point(|event| event.time_ms / 1000.0 < source_end)
            .max(first);
        let mut held = [None; MODIFIER_KEYS.len()];
        if first > 0 && first < last {
            let modifiers = self
                .modifiers
                .get_or_insert_with(|| std::array::from_fn(|_| Vec::new()));
            for (index, event) in self
                .ordered
                .iter()
                .enumerate()
                .take(first)
                .skip(self.indexed_until)
            {
                if let Some(modifier) = MODIFIER_KEYS.iter().position(|key| *key == event.key) {
                    modifiers[modifier].push(index);
                }
            }
            self.indexed_until = self.indexed_until.max(first);
            for (history, held) in modifiers.iter().zip(&mut held) {
                if let Some(previous) = history
                    .partition_point(|index| *index < first)
                    .checked_sub(1)
                {
                    let index = history[previous];
                    *held = self.ordered[index].down.then_some(index);
                }
            }
            held.sort_unstable();
        }
        let ordered = &self.ordered;
        held.into_iter()
            .flatten()
            .map(|index| (ordered[index], true, index))
            .chain((first..last).map(|index| (ordered[index], false, index)))
    }
}

pub(crate) struct ClipWindow<'a> {
    pub clip: &'a crate::TimelineSegment,
    pub index: usize,
    pub edited_start: f64,
    pub edited_end: f64,
}

/// Where each playable clip starts and ends on the edited timeline before
/// fullscreen-text holds are inserted, with transitions overlapping the clips
/// on either side of them.
pub(crate) fn clip_windows(timeline: &crate::TimelineConfiguration) -> Vec<ClipWindow<'_>> {
    let mut edited_start = 0.0;
    let mut windows = Vec::with_capacity(timeline.segments.len());
    for (index, clip) in timeline.segments.iter().enumerate() {
        if !clip.start.is_finite()
            || !clip.end.is_finite()
            || !clip.timescale.is_finite()
            || clip.timescale <= 0.0
            || clip.end <= clip.start
        {
            continue;
        }
        edited_start -= timeline
            .effective_transition(index)
            .map_or(0.0, |transition| transition.duration);
        let edited_end = edited_start + clip.duration();
        windows.push(ClipWindow {
            clip,
            index,
            edited_start,
            edited_end,
        });
        edited_start = edited_end;
    }
    windows
}

pub(crate) fn held_output_time(holds: &[(f64, f64)], time: f64, end: bool) -> f64 {
    let mut output = time;
    for (start, finish) in holds {
        if output > *start || (!end && output == *start) {
            output += finish - start;
        } else {
            break;
        }
    }
    output
}

pub(crate) fn project_keyboard_events(
    takes: &[(KeyboardEvents, f64)],
    timeline: &crate::TimelineConfiguration,
    settings: &crate::KeyboardSettings,
) -> Vec<KeyboardTrackSegment> {
    project_keyboard_events_with_styles(takes, timeline, settings, None)
}

fn project_keyboard_events_with_styles(
    takes: &[(KeyboardEvents, f64)],
    timeline: &crate::TimelineConfiguration,
    settings: &crate::KeyboardSettings,
    styles: Option<&[Vec<Option<LegacyStyle<'_>>>]>,
) -> Vec<KeyboardTrackSegment> {
    let holds = timeline.hold_windows();
    let output_time = |time: f64, end: bool| held_output_time(&holds, time, end);
    let mut result = Vec::new();
    let mut prepared: Vec<Option<PreparedKeyboardEvents>> =
        (0..takes.len()).map(|_| None).collect();
    for ClipWindow {
        clip,
        index,
        edited_start,
        edited_end,
    } in clip_windows(timeline)
    {
        if let Some((events, capture_offset)) = takes.get(clip.recording_clip as usize)
            && capture_offset.is_finite()
        {
            let source_start = clip.start + capture_offset;
            let source_end = clip.end + capture_offset;
            let mut presses = Vec::new();
            let ordered = prepared[clip.recording_clip as usize]
                .get_or_insert_with(|| PreparedKeyboardEvents::new(events));
            let mut clip_styles = Vec::new();
            let mut held_count = 0;
            for (event, held, position) in ordered.for_clip(source_start, source_end) {
                if let Some(styles) = styles {
                    held_count += usize::from(held);
                    clip_styles.push(styles[clip.recording_clip as usize][position]);
                }
                let mut projected = event.clone();
                let time = if held {
                    edited_start
                } else {
                    edited_start + (event.time_ms / 1000.0 - source_start) / clip.timescale
                };
                projected.time_ms = output_time(time, false) * 1000.0;
                presses.push(projected);
            }
            let events = KeyboardEvents { presses };
            let linger_ms = f64::from(settings.linger_duration) * 1000.0;
            let mut grouped_presses = Vec::new();
            let tracking = styles.map(|_| &mut grouped_presses);
            let mut grouped = if settings.show_typing {
                group_keys(
                    &events,
                    settings.grouping_threshold_ms,
                    linger_ms,
                    settings.show_modifiers,
                    settings.show_special_keys,
                    EditingShortcuts::Show(tracking),
                )
            } else {
                group_shortcuts_with_presses(
                    &events,
                    linger_ms,
                    settings.show_special_keys,
                    tracking,
                )
            };
            if styles.is_some() {
                restore_keyboard_styles(
                    &mut grouped,
                    &grouped_presses,
                    &events,
                    &clip_styles,
                    held_count,
                    settings.show_special_keys,
                );
            }
            for segment in &mut grouped {
                segment.id = format!("kb-edit-{index}-{}", segment.id);
                segment.end = segment.end.min(output_time(edited_end, true));
            }
            result.extend(
                grouped
                    .into_iter()
                    .filter(|segment| segment.end > segment.start),
            );
        }
    }
    result.sort_by(|a, b| a.start.total_cmp(&b.start));
    result
}

pub fn group_key_events(
    events: &KeyboardEvents,
    grouping_threshold_ms: f64,
    linger_duration_ms: f64,
    show_modifiers: bool,
    show_special_keys: bool,
) -> Vec<KeyboardTrackSegment> {
    group_keys(
        events,
        grouping_threshold_ms,
        linger_duration_ms,
        show_modifiers,
        show_special_keys,
        EditingShortcuts::Show(None),
    )
}

enum EditingShortcuts<'a> {
    Legacy(&'a mut Vec<GroupPress>),
    Show(Option<&'a mut Vec<GroupPress>>),
}

impl EditingShortcuts<'_> {
    fn record(&mut self, event: usize, group: usize) {
        match self {
            Self::Legacy(presses) | Self::Show(Some(presses)) => {
                presses.push(GroupPress { event, group })
            }
            Self::Show(None) => {}
        }
    }

    fn discard_group(&mut self, group: usize) {
        // A later key in the same poll can reuse both the erased group's index and timestamp.
        if let Self::Legacy(presses) | Self::Show(Some(presses)) = self {
            while presses.last().is_some_and(|press| press.group == group) {
                presses.pop();
            }
        }
    }
}

fn group_keys(
    events: &KeyboardEvents,
    grouping_threshold_ms: f64,
    linger_duration_ms: f64,
    show_modifiers: bool,
    show_special_keys: bool,
    mut editing_shortcuts: EditingShortcuts<'_>,
) -> Vec<KeyboardTrackSegment> {
    let mut segments: Vec<KeyboardTrackSegment> = Vec::new();

    let Some(first_press) = events.presses.iter().position(|event| event.down) else {
        return segments;
    };
    let mut last_lookup = f64::NEG_INFINITY;
    let mut next_modifier_event = 0;
    let mut active: Vec<&str> = Vec::new();
    let mut held = Modifiers::default();
    let mut active_modifiers_at = |time_ms: f64| {
        if !show_modifiers {
            return Modifiers::default();
        }
        // A later lookup can reuse the scanned prefix even if other presses arrived out of order.
        let mut changed = time_ms < last_lookup || last_lookup.is_nan();
        if changed {
            next_modifier_event = 0;
            active.clear();
        }
        last_lookup = time_ms;
        while let Some(event) = events.presses.get(next_modifier_event) {
            if event.time_ms > time_ms {
                break;
            }
            // Equal-time releases after this press still affect its modifier state.
            next_modifier_event += 1;
            if is_modifier_key(&event.key) {
                if event.down {
                    if !active.contains(&event.key.as_str()) {
                        active.push(&event.key);
                    }
                } else {
                    active.retain(|key| *key != event.key);
                }
                changed = true;
            }
        }
        if changed {
            held = Modifiers::from_keys(&active);
        }
        held
    };

    let mut current_group_start: Option<f64> = None;
    let mut current_display = String::new();
    let mut current_keys: Vec<KeyPressDisplay> = Vec::new();
    let mut last_key_time: f64 = 0.0;
    let mut segment_counter: u64 = 0;

    for (index, event) in events
        .presses
        .iter()
        .enumerate()
        .skip(first_press)
        .filter(|(_, event)| event.down)
    {
        let is_modifier = is_modifier_key(&event.key);

        if is_modifier && !show_modifiers {
            continue;
        }

        let symbol = special_key_symbol(&event.key);
        let is_special = symbol.is_some() && event.key != "Space";

        let hidden_special = is_special && !show_special_keys && !is_modifier;
        if let EditingShortcuts::Legacy(presses) = &mut editing_shortcuts
            && current_group_start.is_some()
            && ((matches!(event.key.as_str(), "Space" | "Backspace")
                && event.time_ms - last_key_time <= grouping_threshold_ms)
                || (hidden_special
                    && (event.key == "Backspace"
                        || event.time_ms - last_key_time < linger_duration_ms)))
            && (current_keys
                .first()
                .is_some_and(|key| is_modifier_key(&key.key))
                || (matches!(event.key.as_str(), "Space" | "Backspace")
                    && current_keys.is_empty()
                    && is_manual_shortcut_text(&current_display)))
        {
            presses.push(GroupPress {
                event: index,
                group: segments.len(),
            });
        }

        if hidden_special {
            // Space can close a modifier label while it is still on screen.
            if let EditingShortcuts::Legacy(presses) = &mut editing_shortcuts
                && current_group_start.is_none()
                && let Some(previous) = segments.last()
                && event.time_ms / 1000.0 < previous.end
                && matches!(previous.keys.as_slice(), [key] if is_modifier_key(&key.key))
            {
                presses.push(GroupPress {
                    event: index,
                    group: segments.len() - 1,
                });
            }
            continue;
        }

        let active_mods = active_modifiers_at(event.time_ms);
        let command_combo = !is_modifier && (active_mods.command || active_mods.control);

        let typing_key = !command_combo || matches!(editing_shortcuts, EditingShortcuts::Legacy(_));
        if event.key == "Space" && typing_key {
            let typing_active = current_group_start.is_some()
                && !current_display.is_empty()
                && (event.time_ms - last_key_time) <= grouping_threshold_ms;

            if typing_active {
                if let Some(start) = current_group_start {
                    segment_counter += 1;
                    segments.push(KeyboardTrackSegment {
                        id: format!("kb-{segment_counter}"),
                        start: start / 1000.0,
                        end: (event.time_ms + linger_duration_ms) / 1000.0,
                        display_text: current_display.clone(),
                        keys: take_group_keys(&mut current_keys),
                        fade_duration_override: None,
                        position_override: None,
                        color_override: None,
                        background_color_override: None,
                        font_size_override: None,
                        uppercase_override: None,
                    });
                }
                current_display.clear();
                current_keys.clear();
                current_group_start = None;
                last_key_time = event.time_ms;
                continue;
            }

            if let Some(start) = current_group_start
                && !current_display.is_empty()
            {
                segment_counter += 1;
                segments.push(KeyboardTrackSegment {
                    id: format!("kb-{segment_counter}"),
                    start: start / 1000.0,
                    end: (last_key_time + linger_duration_ms) / 1000.0,
                    display_text: current_display.clone(),
                    keys: take_group_keys(&mut current_keys),
                    fade_duration_override: None,
                    position_override: None,
                    color_override: None,
                    background_color_override: None,
                    font_size_override: None,
                    uppercase_override: None,
                });
                current_display.clear();
                current_keys.clear();
                current_group_start = None;
            }

            if (event.time_ms - last_key_time) > grouping_threshold_ms {
                editing_shortcuts.record(index, segments.len());
                segment_counter += 1;
                segments.push(KeyboardTrackSegment {
                    id: format!("kb-{segment_counter}"),
                    start: event.time_ms / 1000.0,
                    end: (event.time_ms + linger_duration_ms) / 1000.0,
                    display_text: "␣".to_string(),
                    keys: vec![KeyPressDisplay {
                        key: event.key.clone(),
                        time_offset: 0.0,
                    }],
                    fade_duration_override: None,
                    position_override: None,
                    color_override: None,
                    background_color_override: None,
                    font_size_override: None,
                    uppercase_override: None,
                });
            }

            last_key_time = event.time_ms;
            continue;
        }

        let should_start_new_group = current_group_start.is_none()
            || (event.time_ms - last_key_time) > grouping_threshold_ms
            || is_modifier;

        if should_start_new_group && let Some(start) = current_group_start {
            if !current_display.is_empty() {
                segment_counter += 1;
                segments.push(KeyboardTrackSegment {
                    id: format!("kb-{segment_counter}"),
                    start: start / 1000.0,
                    end: (last_key_time + linger_duration_ms) / 1000.0,
                    display_text: current_display.clone(),
                    keys: take_group_keys(&mut current_keys),
                    fade_duration_override: None,
                    position_override: None,
                    color_override: None,
                    background_color_override: None,
                    font_size_override: None,
                    uppercase_override: None,
                });
            }
            current_display.clear();
            current_keys.clear();
            current_group_start = None;
        }

        if is_modifier {
            let prefix = active_mods.prefix();
            if !prefix.is_empty() {
                editing_shortcuts.record(index, segments.len());
                current_group_start = Some(event.time_ms);
                current_display = prefix;
                current_keys.push(KeyPressDisplay {
                    key: event.key.clone(),
                    time_offset: 0.0,
                });
                last_key_time = event.time_ms;
            }
            continue;
        }

        if event.key == "Backspace" && typing_key && !current_display.is_empty() {
            current_display.pop();
            // A single modifier press can supply multiple glyphs. Keep it
            // until its whole label is gone, but drop erased typing presses.
            if current_keys
                .pop()
                .is_some_and(|key| !is_modifier_key(&key.key))
                && let EditingShortcuts::Show(Some(presses)) = &mut editing_shortcuts
            {
                let _ = presses.pop();
            }
            if current_display.is_empty() {
                editing_shortcuts.discard_group(segments.len());
                current_group_start = None;
            }
            last_key_time = event.time_ms;
            continue;
        }

        if command_combo {
            editing_shortcuts.discard_group(segments.len());
            editing_shortcuts.record(index, segments.len());
            let mut combo = active_mods.prefix();
            combo.push_str(&symbol.unwrap_or(&event.key).to_uppercase());

            segment_counter += 1;
            segments.push(KeyboardTrackSegment {
                id: format!("kb-{segment_counter}"),
                start: event.time_ms / 1000.0,
                end: (event.time_ms + linger_duration_ms) / 1000.0,
                display_text: combo,
                keys: vec![KeyPressDisplay {
                    key: event.key.clone(),
                    time_offset: 0.0,
                }],
                fade_duration_override: None,
                position_override: None,
                color_override: None,
                background_color_override: None,
                font_size_override: None,
                uppercase_override: None,
            });

            current_display.clear();
            current_keys.clear();
            current_group_start = None;
            last_key_time = event.time_ms;
            continue;
        }

        if let Some(display_char) = symbol.or((event.key.len() == 1).then_some(event.key.as_str()))
        {
            if current_group_start.is_none() {
                current_group_start = Some(event.time_ms);
            }

            editing_shortcuts.record(index, segments.len());
            let offset = event.time_ms - current_group_start.unwrap();
            current_display.push_str(display_char);
            current_keys.push(KeyPressDisplay {
                key: event.key.clone(),
                time_offset: offset,
            });
            last_key_time = event.time_ms;
        }
    }

    if let Some(start) = current_group_start
        && !current_display.is_empty()
    {
        segment_counter += 1;
        segments.push(KeyboardTrackSegment {
            id: format!("kb-{segment_counter}"),
            start: start / 1000.0,
            end: (last_key_time + linger_duration_ms) / 1000.0,
            display_text: current_display,
            keys: current_keys,
            fade_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
            uppercase_override: None,
        });
    }

    segments
}

/// How close together two shortcuts must be to count as one, repeated.
const SHORTCUT_REPEAT_MS: f64 = 2000.0;
/// A label shows a moment before its first press, so it is there as the key
/// goes down, and stops a moment before the next one shows.
const SHORTCUT_LEAD_MS: f64 = 100.0;
const SHORTCUT_GAP_MS: f64 = 120.0;
/// However close the next shortcut, a label stays this long after its last
/// press, and the next one waits for it.
pub(crate) const SHORTCUT_MIN_VISIBLE_MS: f64 = 250.0;
/// Plain keys this close together are someone typing, not single-key
/// shortcuts.
const TYPING_GAP_MS: f64 = 1000.0;

fn is_single_character(key: &str) -> bool {
    key.chars().count() == 1
}

/// Keys that show on their own, with no modifier held, even when single
/// keys are off: moving around, deleting and the function keys.
const SOLO_SHORTCUT_KEYS: &[&str] = &[
    "Backspace",
    "Delete",
    "CapsLock",
    "Up",
    "Down",
    "Left",
    "Right",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
];

/// A Shift press followed this soon by an unmodified key is typing.
const SHIFT_TYPING_MS: f64 = 1000.0;

/// Key presses as shortcuts only, the way a demo shows them: every press
/// with a modifier, unless Shift alone is held on a character or space and
/// typing carries on within a second (a capital, a word in capitals); and,
/// on their own, the moving, deleting and function keys. With
/// `show_single_keys`, every other lone key shows too, except characters
/// struck within a second of each other, which are typing. Pressing the
/// same shortcut again within two seconds extends its label rather than
/// starting a new one; each press is kept so the overlay can strike the key
/// again.
pub fn group_shortcuts(
    events: &KeyboardEvents,
    linger_duration_ms: f64,
    show_single_keys: bool,
) -> Vec<KeyboardTrackSegment> {
    let mut segments =
        group_shortcuts_with_presses(events, linger_duration_ms, show_single_keys, None);
    segments.retain(|segment| segment.end > segment.start);
    segments
}

fn group_shortcuts_with_presses(
    events: &KeyboardEvents,
    linger_duration_ms: f64,
    show_single_keys: bool,
    mut presses: Option<&mut Vec<GroupPress>>,
) -> Vec<KeyboardTrackSegment> {
    struct Stroke {
        index: usize,
        held: Modifiers,
        character: bool,
        typing: bool,
    }

    let keys = &events.presses;
    let mut ordered: Vec<_> = (0..keys.len())
        .filter(|&index| keys[index].time_ms.is_finite())
        .collect();
    ordered.sort_by(|&a, &b| keys[a].time_ms.total_cmp(&keys[b].time_ms));

    // Each struck key with the modifiers held as it went down.
    let mut active: Vec<&str> = Vec::new();
    let mut held = Modifiers::default();
    let mut strokes: Vec<Stroke> = Vec::new();
    let mut previous_plain: Option<usize> = None;
    for index in ordered {
        let event = &keys[index];
        if is_modifier_key(&event.key) {
            if event.down {
                if !active.contains(&event.key.as_str()) {
                    active.push(&event.key);
                }
            } else {
                active.retain(|key| *key != event.key);
            }
            held = Modifiers::from_keys(&active);
            continue;
        }
        if event.down {
            let character = is_single_character(&event.key);
            let mut typing = false;
            if show_single_keys && active.is_empty() && character {
                if let Some(previous) = previous_plain
                    && event.time_ms - keys[strokes[previous].index].time_ms <= TYPING_GAP_MS
                {
                    strokes[previous].typing = true;
                    typing = true;
                }
                previous_plain = Some(strokes.len());
            }
            strokes.push(Stroke {
                index,
                held,
                character,
                typing,
            });
        }
    }

    let mut segments: Vec<KeyboardTrackSegment> = Vec::new();
    let mut last_press_ms = f64::NEG_INFINITY;
    for (index, stroke) in strokes.iter().enumerate() {
        let event = &keys[stroke.index];
        let held = stroke.held;
        if stroke.typing
            || (held == Modifiers::default()
                && !show_single_keys
                && !SOLO_SHORTCUT_KEYS.contains(&event.key.as_str()))
        {
            continue;
        }
        let character = stroke.character;
        // Only Shift on its own, on a character or space, can be typing; Cmd
        // or Ctrl with Shift is a shortcut even when typing follows (a command
        // palette, then a query), and so is Shift on a named key (Shift+Tab).
        let shift = held.shift_only() && (character || event.key == "Space");
        // Typing carries on when the next key comes within a second with
        // nothing held, or with Shift still held on a character or space
        // (a word in capitals, a question mark and a space).
        let typing_on = shift
            && strokes.get(index + 1).is_some_and(|next| {
                let typed = next.character || keys[next.index].key == "Space";
                keys[next.index].time_ms - event.time_ms < SHIFT_TYPING_MS
                    && (next.held == Modifiers::default() || (next.held.shift_only() && typed))
            });
        if typing_on {
            continue;
        }
        let display_key = if character {
            event.key.as_str()
        } else {
            special_key_symbol(&event.key).unwrap_or(&event.key)
        };
        let display = if held != Modifiers::default() {
            let mut label = held.prefix();
            label.push_str(&display_key.to_uppercase());
            label
        } else if character {
            display_key.to_uppercase()
        } else {
            display_key.to_string()
        };
        let repeat = segments.last().is_some_and(|previous| {
            previous.display_text == display && event.time_ms - last_press_ms <= SHORTCUT_REPEAT_MS
        });
        if let Some(presses) = &mut presses {
            presses.push(GroupPress {
                event: stroke.index,
                group: segments.len() - usize::from(repeat),
            });
        }
        if repeat && let Some(previous) = segments.last_mut() {
            previous.keys.push(KeyPressDisplay {
                key: event.key.clone(),
                time_offset: event.time_ms - previous.start * 1000.0,
            });
            previous.end = (event.time_ms + linger_duration_ms) / 1000.0;
            last_press_ms = event.time_ms;
            continue;
        }
        let mut start = ((event.time_ms - SHORTCUT_LEAD_MS) / 1000.0).max(0.0);
        if let Some(previous) = segments.last_mut() {
            previous.end = previous
                .end
                .min(start - SHORTCUT_GAP_MS / 1000.0)
                .max((last_press_ms + SHORTCUT_MIN_VISIBLE_MS) / 1000.0);
            start = start.max(previous.end);
        }
        segments.push(KeyboardTrackSegment {
            id: format!("kb-{}", segments.len() + 1),
            start,
            end: (event.time_ms + linger_duration_ms) / 1000.0,
            display_text: display,
            keys: vec![KeyPressDisplay {
                key: event.key.clone(),
                time_offset: (event.time_ms - start * 1000.0).max(0.0),
            }],
            fade_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
            uppercase_override: None,
        });
        last_press_ms = event.time_ms;
    }
    segments
}

fn take_group_keys(keys: &mut Vec<KeyPressDisplay>) -> Vec<KeyPressDisplay> {
    let mut completed = Vec::with_capacity(keys.len());
    completed.append(keys);
    completed
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn key_down(key: &str, time_ms: f64) -> KeyPressEvent {
        KeyPressEvent {
            key: key.to_string(),
            key_code: key.to_string(),
            time_ms,
            down: true,
        }
    }

    pub(super) fn key_up(key: &str, time_ms: f64) -> KeyPressEvent {
        KeyPressEvent {
            key: key.to_string(),
            key_code: key.to_string(),
            time_ms,
            down: false,
        }
    }

    fn shortcut(modifiers: &[&str], key: &str, time_ms: f64) -> Vec<KeyPressEvent> {
        let mut events: Vec<KeyPressEvent> = modifiers
            .iter()
            .map(|m| key_down(m, time_ms - 20.0))
            .collect();
        events.push(key_down(key, time_ms));
        events.push(key_up(key, time_ms + 80.0));
        events.extend(modifiers.iter().map(|m| key_up(m, time_ms + 100.0)));
        events
    }

    #[test]
    fn shortcuts_only_shows_modified_presses_and_not_typing() {
        let mut presses = Vec::new();
        presses.extend(shortcut(&["LMeta"], "c", 1000.0));
        // Typing, with Shift for a capital: not shortcuts.
        presses.extend(shortcut(&["LShift"], "h", 2000.0));
        presses.extend([key_down("e", 2100.0), key_down("y", 2200.0)]);
        presses.extend(shortcut(&["LShift", "LMeta"], "p", 4000.0));
        // Shift held into a space and on into typing is still typing.
        presses.extend(shortcut(&["LShift"], "Space", 5000.0));
        presses.push(key_down("w", 5100.0));
        // Shift with a named key, nothing typed after, is a shortcut.
        presses.extend(shortcut(&["LShift"], "Tab", 6000.0));
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        let texts: Vec<&str> = segments.iter().map(|s| s.display_text.as_str()).collect();
        assert_eq!(texts, ["⌘C", "⇧⌘P", "⇧⇥"]);
        // Shown from just before the press until the linger ends.
        assert!((segments[0].start - 0.9).abs() < 1e-9);
        assert!((segments[0].end - 2.5).abs() < 1e-9);
    }

    /// A word typed in capitals and a question mark followed by a space keep
    /// Shift held throughout: still typing, so no labels. A repeated Shift
    /// shortcut is not typing.
    #[test]
    fn shift_held_through_typing_is_not_a_shortcut() {
        let presses = vec![
            key_down("LShift", 1000.0),
            key_down("o", 1050.0),
            key_down("s", 1100.0),
            key_down("s", 1150.0),
            key_down("Space", 1200.0),
            key_up("LShift", 1250.0),
            key_down("w", 1300.0),
            key_down("LShift", 4000.0),
            key_down("/", 4050.0),
            key_down("Space", 4100.0),
            key_up("LShift", 4150.0),
            key_down("a", 4200.0),
            key_down("LShift", 8000.0),
            key_down("Tab", 8050.0),
            key_down("Tab", 8400.0),
            key_up("LShift", 8500.0),
        ];
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        let texts: Vec<&str> = segments.iter().map(|s| s.display_text.as_str()).collect();
        assert_eq!(texts, ["⇧⇥"]);
        assert_eq!(segments[0].keys.len(), 2);
    }

    #[test]
    fn shift_on_a_named_key_stays_a_shortcut_when_typing_follows() {
        let mut presses = Vec::new();
        presses.extend(shortcut(&["LShift"], "Tab", 1000.0));
        presses.extend([key_down("h", 1300.0), key_down("i", 1400.0)]);
        presses.extend(shortcut(&["RShift"], "Left", 5000.0));
        presses.extend(shortcut(&["RShift"], "a", 5300.0));
        presses.push(key_down("b", 5500.0));
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        let texts: Vec<&str> = segments.iter().map(|s| s.display_text.as_str()).collect();
        assert_eq!(texts, ["⇧⇥", "⇧←"]);
    }

    /// Cmd or Ctrl with Shift stays a shortcut when typing follows at once,
    /// and punctuation typed inside a sentence stays hidden with single keys
    /// on.
    #[test]
    fn a_shift_shortcut_before_typing_and_punctuation_in_typing() {
        let mut presses = Vec::new();
        presses.extend(shortcut(&["LMeta", "LShift"], "p", 1000.0));
        presses.extend([key_down("f", 1300.0), key_down("o", 1400.0)]);
        presses.extend([
            key_down("h", 5000.0),
            key_down("i", 5100.0),
            key_down(",", 5200.0),
            key_down("y", 5300.0),
            key_down(".", 5400.0),
        ]);
        let events = KeyboardEvents { presses };
        let texts: Vec<String> = group_shortcuts(&events, 1500.0, false)
            .into_iter()
            .map(|s| s.display_text)
            .collect();
        assert_eq!(texts, ["⇧⌘P"]);
        let texts: Vec<String> = group_shortcuts(&events, 1500.0, true)
            .into_iter()
            .map(|s| s.display_text)
            .collect();
        assert_eq!(texts, ["⇧⌘P"]);
    }

    /// Moving, deleting and function keys show on their own; Return,
    /// Escape, Space and letters need single keys on; Shift on a letter
    /// with nothing typed after it is a shortcut.
    #[test]
    fn solo_keys_and_a_lone_shift_letter_show_as_shortcuts() {
        let mut presses = vec![
            key_down("Backspace", 1000.0),
            key_down("Up", 3000.0),
            key_down("F5", 5000.0),
            key_down("Enter", 7000.0),
            key_down("Escape", 9000.0),
            key_down("Space", 11000.0),
            key_down("q", 13000.0),
        ];
        presses.extend(shortcut(&["LShift"], "a", 15000.0));
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        let texts: Vec<&str> = segments.iter().map(|s| s.display_text.as_str()).collect();
        assert_eq!(texts, ["⌫", "↑", "F5", "⇧A"]);
    }

    #[test]
    fn a_repeated_shortcut_is_one_label_struck_each_time() {
        let mut presses = Vec::new();
        for time in [1000.0, 1400.0, 1800.0] {
            presses.extend(shortcut(&["LMeta"], "z", time));
        }
        // Too long after: a new label.
        presses.extend(shortcut(&["LMeta"], "z", 5000.0));
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].keys.len(), 3);
        assert!((segments[0].end - 3.3).abs() < 1e-9);
        let offsets: Vec<f64> = segments[0].keys.iter().map(|k| k.time_offset).collect();
        assert_eq!(offsets, [100.0, 500.0, 900.0]);
    }

    #[test]
    fn a_label_stops_just_before_the_next_one() {
        let mut presses = Vec::new();
        presses.extend(shortcut(&["LMeta"], "c", 1000.0));
        presses.extend(shortcut(&["LMeta"], "v", 1600.0));
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        assert_eq!(segments.len(), 2);
        assert!((segments[0].end - (1.5 - 0.12)).abs() < 1e-9);
    }

    #[test]
    fn shortcuts_pressed_in_quick_succession_each_get_their_moment() {
        let mut presses = Vec::new();
        presses.extend(shortcut(&["LMeta"], "c", 1000.0));
        presses.extend(shortcut(&["LMeta"], "v", 1200.0));
        let segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        assert_eq!(segments.len(), 2);
        assert!((segments[0].end - 1.25).abs() < 1e-9, "{}", segments[0].end);
        assert!(segments[1].start >= segments[0].end);
        assert!(segments[1].end > segments[1].start);
    }

    #[test]
    fn single_keys_show_only_when_asked_and_never_while_typing() {
        let presses = vec![
            key_down("Escape", 1000.0),
            key_down("a", 3000.0),
            key_down("b", 3200.0),
            key_down("x", 6000.0),
        ];
        let events = KeyboardEvents { presses };
        assert!(group_shortcuts(&events, 1500.0, false).is_empty());
        let texts: Vec<String> = group_shortcuts(&events, 1500.0, true)
            .into_iter()
            .map(|s| s.display_text)
            .collect();
        assert_eq!(texts, ["⎋", "X"]);
    }

    #[test]
    fn typing_spans_a_shortcut_and_respects_the_exact_gap() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("a", 1000.0),
                key_down("LMeta", 1200.0),
                key_down("RMeta", 1300.0),
                key_up("LMeta", 1400.0),
                key_down("s", 1500.0),
                key_up("RMeta", 1600.0),
                key_down("字", 2000.0),
                key_down("b", 3000.0),
                key_down("ß", 4000.1),
            ],
        };
        let segments = group_shortcuts(&events, 1500.0, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "⌘S");
        assert_eq!(segments[0].keys[0].key, "s");
        assert_eq!(segments[0].start, 1.4);
        assert_eq!(segments[1].display_text, "SS");
        assert_eq!(segments[1].keys[0].key, "ß");
    }

    #[test]
    fn shift_looks_ahead_to_a_hidden_stroke_before_grouping() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("RShift", 100.0),
                key_down("a", 200.0),
                key_up("RShift", 300.0),
                key_down("b", 400.0),
                key_down("c", 500.0),
                key_down("LShift", 1500.0),
                key_down("d", 1600.0),
                key_up("LShift", 1700.0),
                key_down("e", 2600.0),
            ],
        };
        for show_single_keys in [false, true] {
            let segments = group_shortcuts(&events, 1500.0, show_single_keys);
            assert_eq!(segments[0].display_text, "⇧D");
            assert_eq!(segments.len(), if show_single_keys { 2 } else { 1 });
        }
    }

    #[test]
    fn completed_groups_preserve_text_keys_and_times_after_reusing_the_accumulator() {
        for (terminator, time, end) in [
            ("Space", 300.0, 0.8),
            ("Space", 1000.0, 0.7),
            ("x", 1000.0, 0.7),
            ("LShift", 300.0, 0.7),
        ] {
            let events = KeyboardEvents {
                presses: vec![
                    key_down("h", 100.0),
                    key_down("i", 200.0),
                    key_down(terminator, time),
                    key_down("a", time + 100.0),
                    key_down("Space", time + 200.0),
                    key_down("z", time + 300.0),
                ],
            };
            let before = events.to_bytes().unwrap();
            let grouped = group_key_events(&events, 300.0, 500.0, true, true);
            assert_eq!(
                serde_json::to_value(&grouped[0]).unwrap(),
                serde_json::json!({
                    "id": "kb-1", "start": 0.1, "end": end, "displayText": "hi",
                    "keys": [{"key": "h", "timeOffset": 0.0}, {"key": "i", "timeOffset": 100.0}],
                    "fadeDurationOverride": null, "positionOverride": null, "colorOverride": null,
                    "backgroundColorOverride": null, "fontSizeOverride": null, "uppercaseOverride": null
                }),
                "{terminator} at {time}"
            );
            assert_eq!(grouped.last().unwrap().display_text, "z");
            assert_eq!(events.to_bytes().unwrap(), before);
        }
    }

    #[test]
    fn groups_rapid_typing_into_word() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("h", 100.0),
                key_up("h", 150.0),
                key_down("e", 200.0),
                key_up("e", 250.0),
                key_down("l", 300.0),
                key_up("l", 350.0),
                key_down("l", 400.0),
                key_up("l", 450.0),
                key_down("o", 500.0),
                key_up("o", 550.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "hello");
        assert_eq!(segments[0].keys.len(), 5);
    }

    #[test]
    fn splits_on_long_pause() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("h", 100.0),
                key_up("h", 150.0),
                key_down("i", 200.0),
                key_up("i", 250.0),
                key_down("b", 1000.0),
                key_up("b", 1050.0),
                key_down("y", 1100.0),
                key_up("y", 1150.0),
                key_down("e", 1200.0),
                key_up("e", 1250.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "hi");
        assert_eq!(segments[1].display_text, "bye");
    }

    #[test]
    fn backspace_removes_last_char() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("h", 100.0),
                key_up("h", 150.0),
                key_down("e", 200.0),
                key_up("e", 250.0),
                key_down("Backspace", 300.0),
                key_up("Backspace", 350.0),
                key_down("a", 400.0),
                key_up("a", 450.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "ha");
    }

    #[test]
    fn backspace_keeps_display_and_key_timing_aligned() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("h", 100.0),
                key_down("e", 200.0),
                key_down("Backspace", 300.0),
                key_down("a", 400.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "ha");
        assert_eq!(segments[0].keys.len(), 2);
        assert_eq!(segments[0].keys[0].key, "h");
        assert_eq!(segments[0].keys[1].key, "a");
        assert_eq!(segments[0].keys[1].time_offset, 300.0);
        assert!(segments[0].split_at(0.35).is_some());
    }

    #[test]
    fn backspace_to_empty_does_not_emit_blank_segment() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("a", 100.0),
                key_up("a", 150.0),
                key_down("Backspace", 200.0),
                key_up("Backspace", 250.0),
                key_down("x", 1000.0),
                key_up("x", 1050.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "x");
    }

    #[test]
    fn backspace_to_empty_rebases_the_next_character() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("a", 100.0),
                key_down("Backspace", 200.0),
                key_down("x", 250.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].start, 0.25);
        assert_eq!(segments[0].display_text, "x");
        assert_eq!(segments[0].keys.len(), 1);
        assert_eq!(segments[0].keys[0].key, "x");
        assert_eq!(segments[0].keys[0].time_offset, 0.0);
    }

    #[test]
    fn empty_events_returns_empty() {
        let events = KeyboardEvents { presses: vec![] };
        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert!(segments.is_empty());
    }

    #[test]
    fn special_keys_show_symbols() {
        let events = KeyboardEvents {
            presses: vec![key_down("Enter", 100.0), key_up("Enter", 150.0)],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "⏎");
    }

    #[test]
    fn keyboard_encoding_matches_the_original_payload_copy() {
        for count in [0, 1, 250, 251, 65_535, 65_536] {
            let events = KeyboardEvents {
                presses: (0..count)
                    .map(|index| KeyPressEvent {
                        key: ["", "a", "文字🖱", "LControl"][index % 4].into(),
                        key_code: "KeyA".into(),
                        time_ms: [
                            f64::NEG_INFINITY,
                            -0.0,
                            f64::from_bits(0x7ff8_0000_0000_1234),
                            1.25,
                            f64::INFINITY,
                        ][index % 5],
                        down: index % 2 == 0,
                    })
                    .collect(),
            };
            let mut expected = KEYBOARD_EVENTS_MAGIC.to_vec();
            expected.extend(
                bincode::serde::encode_to_vec(&events, bincode::config::standard()).unwrap(),
            );
            let actual = events.to_bytes().unwrap();
            assert_eq!(actual, expected, "{count} events");
            let decoded = KeyboardEvents::from_bytes(&actual, Path::new("keyboard.bin")).unwrap();
            assert_eq!(decoded.presses.len(), events.presses.len());
            for (decoded, source) in decoded.presses.iter().zip(&events.presses) {
                assert_eq!(decoded.key, source.key);
                assert_eq!(decoded.key_code, source.key_code);
                assert_eq!(decoded.time_ms.to_bits(), source.time_ms.to_bits());
                assert_eq!(decoded.down, source.down);
            }
        }
        for length in [0, 1, 250, 251, 65_535, 65_536] {
            let events = KeyboardEvents {
                presses: vec![key_down(&"x".repeat(length), 1.25)],
            };
            let mut expected = KEYBOARD_EVENTS_MAGIC.to_vec();
            expected.extend(
                bincode::serde::encode_to_vec(&events, bincode::config::standard()).unwrap(),
            );
            assert_eq!(events.to_bytes().unwrap(), expected, "key length {length}");
        }
    }

    #[test]
    fn roundtrips_binary_keyboard_events() {
        let events = KeyboardEvents {
            presses: vec![key_down("a", 100.0), key_up("a", 150.0)],
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEYBOARD_EVENTS_FILE_NAME);

        events.write_to_file(&path).unwrap();

        let loaded = KeyboardEvents::load_from_file(&path).unwrap();
        assert_eq!(loaded.presses, events.presses);
    }

    #[test]
    fn loads_legacy_json_keyboard_events() {
        let events = KeyboardEvents {
            presses: vec![key_down("b", 100.0), key_up("b", 150.0)],
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LEGACY_KEYBOARD_EVENTS_FILE_NAME);

        std::fs::write(&path, serde_json::to_vec(&events).unwrap()).unwrap();

        let loaded = KeyboardEvents::load_from_file(&path).unwrap();
        assert_eq!(loaded.presses, events.presses);
    }

    #[test]
    fn keyboard_bytes_preserve_versioned_unversioned_and_json_dispatch() {
        let expected = KeyboardEvents {
            presses: vec![key_down("文字🖱", 12.5), key_up("文字🖱", 19.75)],
        };
        let binary = bincode::serde::encode_to_vec(&expected, bincode::config::standard()).unwrap();
        let mut versioned = KEYBOARD_EVENTS_MAGIC.to_vec();
        versioned.extend(&binary);
        let json = serde_json::to_vec(&expected).unwrap();
        for (bytes, path) in [
            (&versioned, "keyboard.bin"),
            (&versioned, "keyboard.json"),
            (&binary, "keyboard.bin"),
            (&json, "keyboard.bin"),
            (&json, "keyboard.json"),
            (&json, "keyboard.BIN"),
        ] {
            let events = KeyboardEvents::from_bytes(bytes, Path::new(path)).unwrap();
            assert_eq!(events.presses, expected.presses);
        }
        assert!(KeyboardEvents::from_bytes(&binary, Path::new("keyboard.BIN")).is_err());
    }

    #[test]
    fn keyboard_bytes_keep_existing_trailing_data_and_error_behavior() {
        let expected = KeyboardEvents {
            presses: vec![key_down("a", 1.0)],
        };
        let mut binary =
            bincode::serde::encode_to_vec(&expected, bincode::config::standard()).unwrap();
        binary.extend(b"trailing bytes");
        assert_eq!(
            KeyboardEvents::from_bytes(&binary, Path::new("keyboard.bin"))
                .unwrap()
                .presses,
            expected.presses
        );
        let mut versioned = KEYBOARD_EVENTS_MAGIC.to_vec();
        versioned.extend(b"{\"presses\":[]}");
        assert!(
            KeyboardEvents::from_bytes(&versioned, Path::new("keyboard.json"))
                .unwrap_err()
                .starts_with("Failed to parse keyboard events binary payload: ")
        );
        assert!(
            KeyboardEvents::from_bytes(b"{\"presses\":[]} trailing", Path::new("keyboard.bin"))
                .unwrap_err()
                .starts_with("Failed to parse keyboard events legacy JSON: ")
        );
    }

    #[test]
    fn space_splits_continuous_typing_into_words() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("h", 100.0),
                key_up("h", 150.0),
                key_down("i", 200.0),
                key_up("i", 250.0),
                key_down("Space", 300.0),
                key_up("Space", 350.0),
                key_down("b", 400.0),
                key_up("b", 450.0),
                key_down("y", 500.0),
                key_up("y", 550.0),
                key_down("e", 600.0),
                key_up("e", 650.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "hi");
        assert_eq!(segments[1].display_text, "bye");
    }

    #[test]
    fn consecutive_spaces_do_not_create_empty_segments() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("a", 100.0),
                key_up("a", 150.0),
                key_down("Space", 200.0),
                key_up("Space", 250.0),
                key_down("Space", 300.0),
                key_up("Space", 350.0),
                key_down("b", 400.0),
                key_up("b", 450.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "a");
        assert_eq!(segments[1].display_text, "b");
    }

    #[test]
    fn space_at_start_is_ignored() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("Space", 100.0),
                key_up("Space", 150.0),
                key_down("h", 200.0),
                key_up("h", 250.0),
                key_down("i", 300.0),
                key_up("i", 350.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "hi");
    }

    #[test]
    fn long_sentence_splits_into_word_segments() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("s", 100.0),
                key_up("s", 120.0),
                key_down("e", 150.0),
                key_up("e", 170.0),
                key_down("e", 200.0),
                key_up("e", 220.0),
                key_down("m", 250.0),
                key_up("m", 270.0),
                key_down("Space", 300.0),
                key_up("Space", 320.0),
                key_down("m", 350.0),
                key_up("m", 370.0),
                key_down("u", 400.0),
                key_up("u", 420.0),
                key_down("s", 450.0),
                key_up("s", 470.0),
                key_down("t", 500.0),
                key_up("t", 520.0),
                key_down("Space", 550.0),
                key_up("Space", 570.0),
                key_down("o", 600.0),
                key_up("o", 620.0),
                key_down("r", 650.0),
                key_up("r", 670.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].display_text, "seem");
        assert_eq!(segments[1].display_text, "must");
        assert_eq!(segments[2].display_text, "or");
    }

    #[test]
    fn standalone_space_after_gap_shows_symbol() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("a", 100.0),
                key_up("a", 150.0),
                key_down("Space", 2000.0),
                key_up("Space", 2050.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "a");
        assert_eq!(segments[1].display_text, "␣");
    }

    #[test]
    fn space_after_gap_with_stale_group_finalizes_both() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("h", 100.0),
                key_up("h", 150.0),
                key_down("i", 200.0),
                key_up("i", 250.0),
                key_down("Space", 2000.0),
                key_up("Space", 2050.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "hi");
        assert_eq!(segments[1].display_text, "␣");
    }

    #[test]
    fn loads_unversioned_binary_keyboard_events() {
        let events = KeyboardEvents {
            presses: vec![key_down("c", 100.0), key_up("c", 150.0)],
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEYBOARD_EVENTS_FILE_NAME);
        let bytes = bincode::serde::encode_to_vec(&events, bincode::config::standard()).unwrap();

        std::fs::write(&path, bytes).unwrap();

        let loaded = KeyboardEvents::load_from_file(&path).unwrap();
        assert_eq!(loaded.presses, events.presses);
    }

    #[test]
    fn command_space_and_control_backspace_show_the_whole_shortcut() {
        for (modifier, key, expected) in [("Meta", "Space", "⌘␣"), ("LControl", "Backspace", "⌃⌫")]
        {
            let events = KeyboardEvents {
                presses: vec![key_down(modifier, 100.0), key_down(key, 150.0)],
            };
            let segments = group_key_events(&events, 300.0, 500.0, true, true);
            assert_eq!(segments.len(), 1);
            assert_eq!(segments[0].display_text, expected);
            assert_eq!(segments[0].keys[0].key, key);
        }
    }

    #[test]
    fn modifier_combos_uppercase_the_key() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("LMeta", 100.0),
                key_down("w", 150.0),
                key_up("w", 200.0),
                key_up("LMeta", 250.0),
            ],
        };

        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "⌘W");
    }

    #[test]
    fn macos_option_and_right_command_count_as_modifiers() {
        for (presses, expected) in [
            (
                vec![
                    key_down("Command", 100.0),
                    key_down("LOption", 110.0),
                    key_down("Left", 150.0),
                ],
                vec!["⌘", "⌥⌘←"],
            ),
            (
                vec![
                    key_down("RCommand", 100.0),
                    key_down("ROption", 110.0),
                    key_down("LShift", 120.0),
                    key_down("LControl", 130.0),
                    key_down("z", 150.0),
                ],
                vec!["⌘", "⌥⌘", "⌥⇧⌘", "⌃⌥⇧⌘Z"],
            ),
        ] {
            let segments = group_key_events(&KeyboardEvents { presses }, 300.0, 500.0, true, true);
            assert_eq!(
                segments
                    .iter()
                    .map(|segment| segment.display_text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn typing_tracks_each_physical_modifier_until_its_release() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("LMeta", 10.0),
                key_down("RMeta", 20.0),
                key_up("LMeta", 30.0),
                key_down("a", 40.0),
                key_down("Left", 50.0),
                key_down("b", 60.0),
                key_up("RMeta", 60.0),
                key_down("c", 70.0),
            ],
        };
        for (visible, expected) in [(true, vec!["⌘", "⌘A", "⌘←", "bc"]), (false, vec!["a←bc"])]
        {
            let segments = group_key_events(&events, 300.0, 500.0, visible, true);
            assert_eq!(
                segments
                    .iter()
                    .map(|segment| segment.display_text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn modifiers_at_the_same_timestamp_include_later_presses_and_releases() {
        for (presses, expected) in [
            (
                vec![
                    key_down("a", 100.0),
                    key_down("LMeta", 100.0),
                    key_down("b", 200.0),
                    key_up("LMeta", 250.0),
                ],
                vec!["⌘A", "⌘B"],
            ),
            (
                vec![
                    key_down("LMeta", 100.0),
                    key_down("a", 100.0),
                    key_up("LMeta", 100.0),
                ],
                vec!["a"],
            ),
        ] {
            let segments = group_key_events(&KeyboardEvents { presses }, 300.0, 500.0, true, true);
            assert_eq!(
                segments
                    .iter()
                    .map(|segment| segment.display_text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn signed_zero_timestamps_preserve_duplicate_modifier_release_and_start_bits() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("LMeta", -0.0),
                key_down("LMeta", 0.0),
                key_down("a", -0.0),
                key_up("LMeta", 0.0),
                key_down("b", 20.0),
            ],
        };
        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "ab");
        assert_eq!(segments[0].start.to_bits(), (-0.0_f64).to_bits());
        assert_eq!(segments[0].keys.len(), 2);
        assert_eq!(segments[0].keys[1].time_offset, 20.0);
    }

    #[test]
    fn hidden_keys_do_not_hide_modifier_releases() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("LMeta", 100.0),
                key_down("a", 150.0),
                key_up("a", 180.0),
                key_up("LMeta", 200.0),
                key_down("Tab", 250.0),
                key_up("Tab", 260.0),
                key_down("b", 300.0),
            ],
        };
        for (show_modifiers, expected) in [(true, vec!["⌘A", "b"]), (false, vec!["ab"])] {
            let segments = group_key_events(&events, 300.0, 500.0, show_modifiers, false);
            assert_eq!(
                segments
                    .iter()
                    .map(|segment| segment.display_text.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn unordered_keys_preserve_modifier_lookup_from_the_original_prefix() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("a", 100.0),
                key_down("LMeta", 300.0),
                key_down("b", 200.0),
                key_up("LMeta", 400.0),
            ],
        };
        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "a");
        assert_eq!(segments[1].display_text, "⌘b");
        assert_eq!(segments[1].start, 0.3);
        assert_eq!(segments[1].keys[1].time_offset, -100.0);
    }

    #[test]
    fn modifier_lookup_rewinds_after_a_nan_timestamp_consumes_the_release() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("LMeta", 100.0),
                key_down("a", f64::NAN),
                key_up("LMeta", 200.0),
                key_down("b", 150.0),
            ],
        };
        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.last().unwrap().display_text, "⌘B");
    }

    #[test]
    fn non_finite_keys_preserve_modifier_lookup_through_the_original_prefix() {
        let events = KeyboardEvents {
            presses: vec![
                key_down("LMeta", 100.0),
                key_down("a", f64::NAN),
                key_up("LMeta", 200.0),
                key_down("b", 300.0),
            ],
        };
        let segments = group_key_events(&events, 300.0, 500.0, true, true);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "⌘ab");
        assert_eq!(segments[0].start, 0.1);
        assert_eq!(segments[0].end, 0.8);
        assert!(segments[0].keys[1].time_offset.is_nan());
    }
}

#[cfg(test)]
mod timing_tests {
    /// The typing display these regeneration tests exercise; new projects
    /// default to shortcuts only.
    fn typing_settings() -> crate::KeyboardSettings {
        crate::KeyboardSettings {
            show_typing: true,
            show_special_keys: true,
            linger_duration: 0.8,
            ..Default::default()
        }
    }

    use super::*;
    use crate::TimelineConfiguration;

    fn timeline(segments: serde_json::Value) -> TimelineConfiguration {
        serde_json::from_value(serde_json::json!({"segments": segments, "zoomSegments": []}))
            .unwrap()
    }

    fn events(keys: &[(&str, f64)]) -> KeyboardEvents {
        KeyboardEvents {
            presses: keys
                .iter()
                .map(|(key, time)| KeyPressEvent {
                    key: (*key).into(),
                    key_code: (*key).into(),
                    time_ms: time * 1000.0,
                    down: true,
                })
                .collect(),
        }
    }

    /// Typing with no shortcuts leaves the track empty and says other keys
    /// were pressed; typing trimmed out of every clip says nothing was.
    #[test]
    fn no_shortcuts_reports_whether_the_edit_keeps_other_keys() {
        let typed = events(&[("t", 2.0), ("h", 2.1), ("e", 2.2), ("y", 2.3)]);
        let shortcuts_only = crate::KeyboardSettings {
            show_typing: false,
            ..Default::default()
        };
        let kept = timeline(serde_json::json!([
            {"start": 0.0, "end": 5.0, "timescale": 1.0, "recordingSegment": 0}
        ]));
        let (segments, others_pressed) =
            keyboard_segments_reporting(&[(typed.clone(), 0.0)], &kept, &shortcuts_only);
        assert!(segments.is_empty());
        assert!(others_pressed);

        let trimmed = timeline(serde_json::json!([
            {"start": 3.0, "end": 5.0, "timescale": 1.0, "recordingSegment": 0}
        ]));
        let (segments, others_pressed) =
            keyboard_segments_reporting(&[(typed, 0.0)], &trimmed, &shortcuts_only);
        assert!(segments.is_empty());
        assert!(!others_pressed, "trimmed typing is not reported");
    }

    /// A recording with captured key presses is found, one without is not.
    #[test]
    fn keyboard_capture_is_found_only_when_a_recording_has_one() {
        let directory = tempfile::tempdir().unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name":"keys", "segments":[{"display":{"path":"display.mp4","fps":30,"start_time":0.0},"keyboard":"keyboard.bin"}],"cursors":{}
        })).unwrap();
        meta.project_path = directory.path().to_path_buf();
        assert!(!project_has_keyboard_capture(&meta));
        events(&[("a", 1.0)])
            .write_to_file(&directory.path().join("keyboard.bin"))
            .unwrap();
        assert!(project_has_keyboard_capture(&meta));
    }

    fn migrated_editing_shortcut(keys: &[(&str, f64)]) -> Vec<KeyboardTrackSegment> {
        migrate_captured_shortcuts(events(keys))
    }

    fn migrate_captured_shortcuts(captured: KeyboardEvents) -> Vec<KeyboardTrackSegment> {
        migrate_captured_clip(captured, 0.0, true)
    }

    fn migrate_captured_clip(
        captured: KeyboardEvents,
        start: f64,
        show_typing: bool,
    ) -> Vec<KeyboardTrackSegment> {
        migrate_with_settings(
            captured,
            start,
            crate::KeyboardSettings {
                show_typing,
                ..typing_settings()
            },
        )
    }

    fn migrate_with_settings(
        captured: KeyboardEvents,
        start: f64,
        settings: crate::KeyboardSettings,
    ) -> Vec<KeyboardTrackSegment> {
        migrate_styled_track(captured, start, settings, |track| {
            track.last_mut().unwrap().color_override = Some("#123456".into());
        })
    }

    fn migrate_styled_track(
        captured: KeyboardEvents,
        start: f64,
        settings: crate::KeyboardSettings,
        style: impl FnOnce(&mut [KeyboardTrackSegment]),
    ) -> Vec<KeyboardTrackSegment> {
        let directory = tempfile::tempdir().unwrap();
        captured
            .write_to_file(&directory.path().join("keyboard.bin"))
            .unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "legacy", "segments": [
                {"display":{"path":"display.mp4","fps":30,"start_time":0.0},"keyboard":"keyboard.bin"}
            ], "cursors": {}
        })).unwrap();
        meta.project_path = directory.path().to_path_buf();
        let mut timeline = timeline(serde_json::json!([{"start":start,"end":5.0,"timescale":1.0}]));
        timeline.keyboard_segments = group_keys(
            &captured,
            settings.grouping_threshold_ms,
            f64::from(settings.linger_duration) * 1000.,
            settings.show_modifiers,
            settings.show_special_keys,
            EditingShortcuts::Legacy(&mut Vec::new()),
        );
        style(&mut timeline.keyboard_segments);
        let mut project = crate::ProjectConfiguration {
            keyboard: Some(crate::KeyboardData { settings }),
            timeline: Some(timeline),
            ..Default::default()
        };
        synchronize_legacy_keyboard(&meta, &mut project);
        project.timeline.unwrap().keyboard_segments
    }

    #[test]
    fn a_hidden_tab_keeps_the_open_modifier_style_across_a_same_poll_release() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 900.),
                key_down("LShift", 1000.),
                key_down("Tab", 1000.),
                key_up("LControl", 1000.),
            ],
        };
        let segments = migrate_styled_track(captured, 0., Default::default(), |track| {
            assert_eq!(track[1].display_text, "⇧");
            track[0].font_size_override = Some(42);
            track[1].font_size_override = Some(55);
        });
        assert_eq!(segments[0].display_text, "⌃⇧⇥");
        assert_eq!(segments[0].font_size_override, Some(55));
    }

    #[test]
    fn erasing_the_typed_keys_restores_the_trimmed_modifier_style() {
        let segments = migrate_with_settings(
            events(&[("LShift", 1.), ("a", 3.), ("Backspace", 3.05)]),
            2.9,
            typing_settings(),
        );
        assert_eq!(segments[0].display_text, "⇧");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn erasing_one_modifier_glyph_keeps_the_remaining_labels_style() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 900.),
                key_down("LShift", 1000.),
                key_up("LControl", 1050.),
                key_down("Backspace", 1100.),
            ],
        };
        let segments = migrate_with_settings(captured, 0., typing_settings());
        let remaining = segments.last().unwrap();
        assert_eq!(remaining.display_text, "⌃");
        assert!(remaining.keys.is_empty());
        assert_eq!(remaining.color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn plain_space_does_not_inherit_a_released_shortcut_style() {
        use super::tests::{key_down, key_up};
        for release in [1150., 1200.] {
            let captured = KeyboardEvents {
                presses: vec![
                    key_down("LControl", 1000.),
                    key_down("LShift", 1050.),
                    key_down("Backspace", 1100.),
                    key_up("LShift", release),
                    key_up("LControl", release),
                    key_down("Space", 1200.),
                ],
            };
            let segments = migrate_captured_clip(captured, 0., false);
            assert_eq!(segments[0].display_text, "⌃⇧⌫");
            assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
            assert_eq!(segments[1].display_text, "␣");
            assert_eq!(segments[1].color_override, None);
        }
    }

    #[test]
    fn standalone_space_keeps_its_own_saved_style() {
        let segments = migrate_captured_clip(events(&[("Space", 1.)]), 0., false);
        assert_eq!(segments[0].display_text, "␣");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn space_keeps_the_legacy_modifier_style_left_by_backspace() {
        let segments = migrate_captured_clip(
            events(&[
                ("LControl", 1.),
                ("LShift", 1.05),
                ("Backspace", 1.1),
                ("Space", 1.15),
            ]),
            0.,
            false,
        );
        assert_eq!(segments[1].display_text, "⌃⇧␣");
        assert_eq!(segments[1].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn a_modifier_held_across_a_trim_does_not_override_the_typed_key() {
        let segments = migrate_styled_track(
            events(&[("LShift", 1.), ("a", 3.)]),
            2.9,
            typing_settings(),
            |track| {
                track[0].font_size_override = Some(42);
                track[1].color_override = Some("#123456".into());
            },
        );
        assert_eq!(segments[0].display_text, "⇧a");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
        assert_eq!(segments[0].font_size_override, None);
    }

    #[test]
    fn a_hidden_tab_keeps_the_lingering_control_style_after_space() {
        for release in [1.2, 1.3] {
            let mut captured = events(&[("LControl", 1.), ("Space", 1.1), ("Tab", 1.2)]);
            captured
                .presses
                .push(super::tests::key_up("LControl", release * 1000.));
            let segments = migrate_with_settings(captured, 0., Default::default());
            assert_eq!(segments[1].display_text, "⌃⇥");
            assert_eq!(segments[1].color_override.as_deref(), Some("#123456"));
        }
    }

    #[test]
    fn hidden_tab_does_not_borrow_an_expired_modifier_or_a_different_shortcut() {
        for (key, time) in [("Space", 2.6), ("a", 1.2)] {
            let segments = migrate_with_settings(
                events(&[("LControl", 1.), (key, 1.1), ("Tab", time)]),
                0.,
                Default::default(),
            );
            let tab = segments.last().unwrap();
            assert_eq!(tab.display_text, "⌃⇥");
            assert_eq!(tab.color_override, None);
        }
    }

    #[test]
    fn a_changed_modifier_cannot_lend_its_closed_label_to_tab() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 900.),
                key_down("LShift", 1000.),
                key_down("Space", 1100.),
                key_up("LShift", 1150.),
                key_down("Tab", 1200.),
            ],
        };
        let segments = migrate_with_settings(captured, 0., Default::default());
        let tab = segments.last().unwrap();
        assert_eq!(tab.display_text, "⌃⇥");
        assert_eq!(tab.color_override, None);
    }

    #[test]
    fn a_same_poll_shortcut_cannot_reuse_an_erased_modifiers_style() {
        for (show_typing, show_special_keys) in [(true, true), (false, true), (false, false)] {
            let segments = migrate_with_settings(
                events(&[("LControl", 1.), ("Backspace", 1.), ("a", 1.)]),
                0.,
                crate::KeyboardSettings {
                    show_typing,
                    show_special_keys,
                    ..typing_settings()
                },
            );
            assert_eq!(segments[0].display_text, "⌃⌫");
            assert_eq!(segments[0].color_override, None);
            assert_eq!(segments[1].display_text, "⌃A");
            assert_eq!(segments[1].color_override.as_deref(), Some("#123456"));
        }
    }

    #[test]
    fn delayed_shortcuts_match_the_recorded_key_at_a_rounded_boundary() {
        let segments = migrate_captured_clip(
            events(&[("LControl", 0.9), ("a", 1.), ("b", 1.11)]),
            0.,
            false,
        );
        assert_eq!(segments[0].color_override, None);
        assert_eq!(segments[1].display_text, "⌃B");
        assert_eq!(segments[1].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn backspace_after_the_grouping_threshold_keeps_its_own_style() {
        for show_typing in [true, false] {
            let segments = migrate_captured_clip(
                events(&[("LShift", 0.9), ("LMeta", 1.), ("Backspace", 1.6)]),
                0.,
                show_typing,
            );
            let shortcut = segments.last().unwrap();
            assert_eq!(shortcut.display_text, "⇧⌘⌫");
            assert_eq!(shortcut.color_override.as_deref(), Some("#123456"));
        }
    }

    #[test]
    fn a_hidden_tab_keeps_the_style_of_its_control_label() {
        let segments = migrate_with_settings(
            events(&[("LControl", 0.9), ("Tab", 1.)]),
            0.,
            Default::default(),
        );
        assert_eq!(segments[0].display_text, "⌃⇥");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn hidden_backspace_after_control_release_does_not_inherit_its_style() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 1000.),
                key_up("LControl", 1100.),
                key_down("Backspace", 1200.),
            ],
        };
        let segments = migrate_with_settings(captured, 0., Default::default());
        assert_eq!(segments[0].display_text, "⌫");
        assert_eq!(segments[0].color_override, None);
    }

    #[test]
    fn digits_in_one_poll_keep_their_own_groups_when_control_is_released() {
        let mut captured = events(&[("LControl", 0.1), ("1", 1.), ("LShift", 1.), ("1", 1.)]);
        captured.presses[1].key_code = "Digit1".into();
        captured.presses[3].key_code = "Numpad1".into();
        captured
            .presses
            .push(super::tests::key_up("LControl", 1000.));
        let segments = migrate_styled_track(captured, 0., Default::default(), |track| {
            assert_eq!(track[1].display_text, "1");
            assert_eq!(track[2].display_text, "⇧1");
            track[1].font_size_override = Some(42);
            track[2].font_size_override = Some(55);
        });
        assert_eq!(segments[0].display_text, "⌃1");
        assert_eq!(segments[0].font_size_override, Some(42));
        assert_eq!(segments[1].display_text, "⌃⇧1");
        assert_eq!(segments[1].font_size_override, Some(55));
    }

    #[test]
    fn backspaces_in_one_poll_distinguish_an_edit_from_a_new_label() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 900.),
                key_down("LShift", 950.),
                key_down("Backspace", 1000.),
                key_up("LShift", 1000.),
                key_down("Space", 1000.),
                key_down("Backspace", 1000.),
            ],
        };
        let settings = crate::KeyboardSettings {
            show_special_keys: true,
            ..Default::default()
        };
        let segments = migrate_styled_track(captured, 0., settings, |track| {
            assert_eq!(track[1].display_text, "⌃");
            assert_eq!(track[2].display_text, "⌃⌫");
            track[1].font_size_override = Some(42);
            track[2].font_size_override = Some(55);
        });
        assert_eq!(segments[0].display_text, "⌃⇧⌫");
        assert_eq!(segments[0].font_size_override, Some(42));
        assert_eq!(segments[1].display_text, "⌃⌫");
        assert_eq!(segments[1].font_size_override, Some(55));
    }

    #[test]
    fn plain_space_in_one_poll_cannot_take_the_control_space_style() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 900.),
                key_down("Space", 1000.),
                key_up("LControl", 1000.),
                key_down("Space", 1000.),
            ],
        };
        let settings = crate::KeyboardSettings {
            show_special_keys: true,
            ..Default::default()
        };
        let segments = migrate_with_settings(captured, 0., settings);
        assert_eq!(segments[0].display_text, "⌃␣");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
        assert_eq!(segments[1].display_text, "␣");
        assert_eq!(segments[1].color_override, None);
    }

    #[test]
    fn repeated_spaces_in_one_poll_leave_the_earlier_shortcut_style_intact() {
        let captured = events(&[
            ("LControl", 0.9),
            ("Space", 1.),
            ("LShift", 1.),
            ("Space", 1.),
            ("Space", 1.),
        ]);
        let settings = crate::KeyboardSettings {
            show_special_keys: true,
            ..Default::default()
        };
        let segments = migrate_styled_track(captured, 0., settings, |track| {
            track[0].font_size_override = Some(42);
            track[1].font_size_override = Some(55);
        });
        assert_eq!(segments[0].display_text, "⌃␣");
        assert_eq!(segments[0].font_size_override, Some(42));
        assert_eq!(segments[1].display_text, "⌃⇧␣");
        assert_eq!(segments[1].keys.len(), 2);
        assert_eq!(segments[1].font_size_override, Some(55));
    }

    #[test]
    fn a_modifier_between_same_poll_digits_keeps_their_styles_separate() {
        for repeats in [1, 2] {
            let mut captured = events(&[("LControl", 0.9), ("1", 1.), ("LShift", 1.)]);
            captured.presses[1].key_code = "Digit1".into();
            for _ in 0..repeats {
                let mut numpad = super::tests::key_down("1", 1000.);
                numpad.key_code = "Numpad1".into();
                captured.presses.push(numpad);
            }
            let segments = migrate_styled_track(captured, 0., Default::default(), |track| {
                track[0].font_size_override = Some(42);
                track.last_mut().unwrap().color_override = Some("#123456".into());
            });
            assert_eq!(segments.len(), 2);
            assert_eq!(segments[0].display_text, "⌃1");
            assert_eq!(segments[0].font_size_override, Some(42));
            assert_eq!(segments[1].font_size_override, None);
            assert_eq!(segments[0].color_override, None);
            assert_eq!(segments[1].display_text, "⌃⇧1");
            assert_eq!(segments[1].keys.len(), repeats);
            assert_eq!(segments[1].color_override.as_deref(), Some("#123456"));
        }
    }

    #[test]
    fn a_modifier_between_same_poll_spaces_keeps_their_styles_separate() {
        let captured = events(&[
            ("LControl", 0.9),
            ("Space", 1.),
            ("LShift", 1.),
            ("Space", 1.),
        ]);
        let segments = migrate_with_settings(captured, 0., Default::default());
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "⌃␣");
        assert_eq!(segments[0].color_override, None);
        assert_eq!(segments[1].display_text, "⌃⇧␣");
        assert_eq!(segments[1].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn simultaneous_matching_shortcuts_keep_the_last_visible_style() {
        let mut captured = events(&[("LControl", 0.9), ("1", 1.), ("1", 1.)]);
        captured.presses[1].key_code = "Digit1".into();
        captured.presses[2].key_code = "Numpad1".into();
        let segments = migrate_with_settings(captured, 0., Default::default());
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].display_text, "⌃1");
        assert_eq!(segments[0].keys.len(), 2);
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn solo_backspace_keeps_the_style_of_the_group_it_edited() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LControl", 1000.),
                key_down("LShift", 1050.),
                key_up("LShift", 1100.),
                key_up("LControl", 1150.),
                key_down("Backspace", 1200.),
            ],
        };
        let segments = migrate_captured_clip(captured, 0., false);
        assert_eq!(segments[0].display_text, "⌫");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn erased_control_does_not_borrow_a_lingering_modifier_style() {
        use super::tests::{key_down, key_up};
        let captured = KeyboardEvents {
            presses: vec![
                key_down("LAlt", 1020.),
                key_up("LAlt", 1030.),
                key_down("LControl", 1050.),
                key_down("Backspace", 1100.),
            ],
        };
        let segments = migrate_captured_clip(captured, 0., false);
        assert_eq!(segments[0].display_text, "⌃⌫");
        assert_eq!(segments[0].color_override, None);
    }

    #[test]
    fn repeated_backspace_does_not_borrow_a_lingering_typing_style() {
        let captured = events(&[
            ("a", 1.02),
            ("LControl", 1.05),
            ("Backspace", 1.1),
            ("LControl", 1.15),
            ("Backspace", 1.2),
        ]);
        let segments = migrate_captured_clip(captured, 0., false);
        let shortcut = segments.iter().find(|s| s.display_text == "⌃⌫").unwrap();
        assert_eq!(shortcut.keys.len(), 2);
        assert_eq!(shortcut.color_override, None);
    }

    #[test]
    fn repeated_backspace_keeps_the_style_of_the_surviving_press() {
        let captured = events(&[("LControl", 1.), ("Backspace", 1.1), ("Backspace", 1.2)]);
        let segments = migrate_captured_clip(captured, 0., false);
        assert_eq!(segments[0].display_text, "⌃⌫");
        assert_eq!(segments[0].keys.len(), 2);
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn a_delayed_shortcut_keeps_the_style_at_its_press() {
        let segments = migrate_captured_clip(
            events(&[
                ("LControl", 0.9),
                ("a", 1.),
                ("LShift", 1.05),
                ("Backspace", 1.1),
            ]),
            0.,
            false,
        );
        let shortcut = segments.iter().find(|s| s.display_text == "⌃⇧⌫").unwrap();
        assert!(shortcut.start > 1.1);
        assert_eq!(shortcut.keys[0].time_offset, 0.);
        assert_eq!(shortcut.color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn command_space_keeps_the_modifier_style_without_linger() {
        let segments = migrate_with_settings(
            events(&[("LMeta", 1.), ("Space", 1.2)]),
            0.,
            crate::KeyboardSettings {
                linger_duration: 0.,
                ..Default::default()
            },
        );
        assert_eq!(segments[0].display_text, "⌘␣");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn hidden_backspace_keeps_the_modifier_style_after_linger() {
        let segments = migrate_with_settings(
            events(&[("LControl", 1.), ("Backspace", 1.2)]),
            0.,
            crate::KeyboardSettings {
                linger_duration: 0.15,
                ..Default::default()
            },
        );
        assert_eq!(segments[0].display_text, "⌃⌫");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn shortcut_lead_in_keeps_the_legacy_backspace_style() {
        let captured = events(&[("LControl", 1.0), ("LShift", 1.05), ("Backspace", 1.2)]);
        let segments = migrate_captured_clip(captured, 0.0, false);
        assert_eq!(segments[0].display_text, "⌃⇧⌫");
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn trimming_the_first_backspace_keeps_the_repeated_shortcut_style() {
        let captured = events(&[
            ("LControl", 1.0),
            ("LShift", 1.05),
            ("LAlt", 1.1),
            ("Backspace", 1.2),
            ("Backspace", 1.3),
        ]);
        for show_typing in [true, false] {
            let segments = migrate_captured_clip(captured.clone(), 1.25, show_typing);
            let shortcut = segments.last().unwrap();
            assert_eq!(shortcut.display_text, "⌃⌥⇧⌫");
            assert_eq!(shortcut.color_override.as_deref(), Some("#123456"));
        }
    }

    #[test]
    fn backspace_keeps_the_style_of_a_legacy_modifier_label_without_keys() {
        let segments =
            migrated_editing_shortcut(&[("LControl", 1.0), ("LShift", 1.1), ("Backspace", 1.2)]);
        let shortcut = segments.last().unwrap();
        assert_eq!(shortcut.display_text, "⌃⇧⌫");
        assert_eq!(shortcut.color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn a_released_shift_keeps_the_style_of_the_backspace_that_removed_command() {
        use super::tests::{key_down, key_up};
        let segments = migrate_captured_shortcuts(KeyboardEvents {
            presses: vec![
                key_down("LShift", 1000.),
                key_down("LMeta", 1050.),
                key_up("LShift", 1100.),
                key_down("Backspace", 1150.),
                key_down("Space", 1200.),
            ],
        });
        let shortcut = segments.iter().find(|s| s.display_text == "⌘⌫").unwrap();
        assert_eq!(shortcut.display_text, "⌘⌫");
        assert_eq!(shortcut.color_override.as_deref(), Some("#123456"));
    }

    #[test]
    fn a_lingering_alt_label_does_not_style_control_backspace() {
        use super::tests::{key_down, key_up};
        let segments = migrate_captured_shortcuts(KeyboardEvents {
            presses: vec![
                key_down("LShift", 1000.),
                key_down("LAlt", 1050.),
                key_down("Backspace", 1100.),
                key_up("Backspace", 1150.),
                key_up("LAlt", 1200.),
                key_up("LShift", 1250.),
                key_down("LControl", 1300.),
                key_down("Backspace", 1350.),
            ],
        });
        let shortcut = segments.last().unwrap();
        assert_eq!(shortcut.display_text, "⌃⌫");
        assert_eq!(shortcut.color_override, None);
    }

    #[test]
    fn an_editing_shortcut_does_not_inherit_the_lingering_letters_color() {
        let segments =
            migrated_editing_shortcut(&[("a", 1.0), ("LControl", 1.1), ("Backspace", 1.2)]);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].color_override.as_deref(), Some("#123456"));
        assert_eq!(segments[1].display_text, "⌃⌫");
        assert_eq!(segments[1].color_override, None);
    }

    #[test]
    fn legacy_tracks_migrate_once_and_preserve_authored_payloads() {
        let directory = tempfile::tempdir().unwrap();
        let captured = events(&[("a", 8.2)]);
        captured
            .write_to_file(&directory.path().join("keyboard.bin"))
            .unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name":"legacy", "segments":[{"display":{"path":"display.mp4","fps":30,"start_time":0.2},"keyboard":"keyboard.bin"}],"cursors":{}
        })).unwrap();
        meta.project_path = directory.path().to_path_buf();
        let mut project = crate::ProjectConfiguration {
            keyboard: Some(crate::KeyboardData {
                settings: typing_settings(),
            }),
            timeline: Some(timeline(serde_json::json!([
                {"start":0.0,"end":5.0,"timescale":1.0},
                {"start":6.0,"end":10.0,"timescale":1.0}
            ]))),
            ..Default::default()
        };
        project.timeline.as_mut().unwrap().keyboard_segments =
            group_key_events(&captured, 500.0, 800.0, true, true);
        project.timeline.as_mut().unwrap().keyboard_segments[0].color_override =
            Some("#123456".into());
        let mut manual = project.clone();
        manual.timeline.as_mut().unwrap().keyboard_segments[0].start += 0.1;
        synchronize_legacy_keyboard(&meta, &mut manual);
        let migrated_manual = &manual.timeline.as_ref().unwrap().keyboard_segments[0];
        assert!((migrated_manual.start - 7.1).abs() < 1e-9);
        assert_eq!(migrated_manual.display_text, "a");
        assert_eq!(migrated_manual.color_override.as_deref(), Some("#123456"));
        let original_manual = serde_json::to_string(&manual).unwrap();
        synchronize_legacy_keyboard(&meta, &mut manual);
        assert_eq!(serde_json::to_string(&manual).unwrap(), original_manual);
        synchronize_legacy_keyboard(&meta, &mut project);
        let segment = &project.timeline.as_ref().unwrap().keyboard_segments[0];
        assert!((segment.start - 7.0).abs() < 1e-9);
        assert_eq!(segment.color_override.as_deref(), Some("#123456"));
        let migrated = serde_json::to_string(&project).unwrap();
        synchronize_legacy_keyboard(&meta, &mut project);
        assert_eq!(serde_json::to_string(&project).unwrap(), migrated);
        assert_eq!(
            KeyboardEvents::load_from_file(&directory.path().join("keyboard.bin"))
                .unwrap()
                .presses,
            captured.presses
        );
    }

    #[test]
    fn legacy_generated_tracks_already_rippled_by_a_cut_are_not_shifted_twice() {
        let directory = tempfile::tempdir().unwrap();
        let captured = events(&[("Meta", 8.1), ("Space", 8.2)]);
        captured
            .write_to_file(&directory.path().join("keyboard.bin"))
            .unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name":"old cut", "segments":[
                {"display":{"path":"display.mp4","fps":30,"start_time":0.2},"keyboard":"keyboard.bin"}
            ],"cursors":{}
        })).unwrap();
        meta.project_path = directory.path().to_path_buf();
        let mut project = crate::ProjectConfiguration {
            keyboard: Some(crate::KeyboardData {
                settings: typing_settings(),
            }),
            timeline: Some(timeline(serde_json::json!([
                {"start":0.0,"end":5.0,"timescale":1.0},
                {"start":6.0,"end":10.0,"timescale":1.0}
            ]))),
            ..Default::default()
        };
        let mut track: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
            "id":"kb-1","start":8.1,"end":9.0,"displayText":"⌘",
            "keys":[{"key":"Meta","timeOffset":0.0}]
        }))
        .unwrap();
        track.start -= 1.0;
        track.end -= 1.0;
        track.color_override = Some("#123456".into());
        project
            .timeline
            .as_mut()
            .unwrap()
            .keyboard_segments
            .push(track);
        let mut prefix_cut = project.clone();
        prefix_cut.timeline.as_mut().unwrap().segments = timeline(serde_json::json!([
            {"start":1.0,"end":10.0,"timescale":1.0}
        ]))
        .segments;
        synchronize_legacy_keyboard(&meta, &mut prefix_cut);
        assert!(
            (prefix_cut.timeline.as_ref().unwrap().keyboard_segments[0].start - 7.0).abs() < 1e-9
        );
        synchronize_legacy_keyboard(&meta, &mut project);
        let segment = &project.timeline.as_ref().unwrap().keyboard_segments[0];
        assert!((segment.start - 7.0).abs() < 1e-9);
        assert!((segment.end - 7.8).abs() < 1e-6);
        assert_eq!(segment.display_text, "⌘␣");
        assert_eq!(segment.color_override.as_deref(), Some("#123456"));
        let saved = serde_json::to_string(&project).unwrap();
        synchronize_legacy_keyboard(&meta, &mut project);
        assert_eq!(serde_json::to_string(&project).unwrap(), saved);
    }

    #[test]
    fn legacy_styles_follow_their_take_during_a_transition() {
        let directory = tempfile::tempdir().unwrap();
        let first = events(&[("a", 4.5)]);
        let second = events(&[("b", 0.5)]);
        first
            .write_to_file(&directory.path().join("first.bin"))
            .unwrap();
        second
            .write_to_file(&directory.path().join("second.bin"))
            .unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name":"transition", "segments":[
                {"display":{"path":"first.mp4","fps":30},"keyboard":"first.bin"},
                {"display":{"path":"second.mp4","fps":30},"keyboard":"second.bin"}
            ],"cursors":{}
        }))
        .unwrap();
        meta.project_path = directory.path().to_path_buf();
        let timeline = serde_json::from_value(serde_json::json!({
            "segments":[
                {"recordingSegment":0,"start":0.0,"end":5.0,"timescale":1.0},
                {"recordingSegment":1,"start":0.0,"end":5.0,"timescale":1.0}
            ], "zoomSegments":[],
            "transitions":[{"segmentIndex":1,"type":"cross-fade","duration":1.0}]
        }))
        .unwrap();
        let mut project = crate::ProjectConfiguration {
            keyboard: Some(crate::KeyboardData {
                settings: typing_settings(),
            }),
            timeline: Some(timeline),
            ..Default::default()
        };
        let mut legacy =
            group_key_events(&events(&[("b", 0.5), ("a", 4.5)]), 500.0, 800.0, true, true);
        legacy[0].color_override = Some("#222222".into());
        legacy[1].color_override = Some("#111111".into());
        project.timeline.as_mut().unwrap().keyboard_segments = legacy;
        synchronize_legacy_keyboard(&meta, &mut project);
        let segments = &project.timeline.unwrap().keyboard_segments;
        assert_eq!(segments.len(), 2);
        for segment in segments {
            assert!((segment.start - 4.5).abs() < 1e-9);
            assert_eq!(
                segment.color_override.as_deref(),
                Some(if segment.display_text == "a" {
                    "#111111"
                } else {
                    "#222222"
                })
            );
        }
    }

    #[test]
    fn authored_legacy_keyboard_projects_speed_holds_and_repeated_takes_without_logs() {
        let meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name":"manual", "segments":[
                {"display":{"path":"display.mp4","fps":30,"start_time":0.2}}
            ],"cursors":{}
        }))
        .unwrap();
        let mut project = crate::ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!([
                {"start":2.0,"end":6.0,"timescale":2.0},
                {"start":2.0,"end":6.0,"timescale":1.0}
            ]))),
            ..Default::default()
        };
        let mut track = group_key_events(
            &events(&[("a", 2.8), ("b", 3.6)]),
            1000.0,
            1000.0,
            true,
            true,
        )
        .remove(0);
        track.id = "kb-split-authored".into();
        track.color_override = Some("#123456".into());
        project
            .timeline
            .as_mut()
            .unwrap()
            .keyboard_segments
            .push(track);
        project.timeline.as_mut().unwrap().text_segments =
            serde_json::from_value(serde_json::json!([
                {"start":0.5,"end":1.5,"layout":"fullscreen","enabled":true}
            ]))
            .unwrap();
        synchronize_legacy_keyboard(&meta, &mut project);
        let segments = &project.timeline.as_ref().unwrap().keyboard_segments;
        assert_eq!(segments.len(), 2);
        assert!((segments[0].start - 0.3).abs() < 1e-9);
        assert!((segments[0].keys[1].time_offset - 1400.0).abs() < 1e-6);
        assert!((segments[1].start - 3.6).abs() < 1e-9);
        assert!((segments[1].keys[1].time_offset - 800.0).abs() < 1e-6);
        assert!(
            segments
                .iter()
                .all(|segment| segment.id.starts_with("kb-edit-")
                    && segment.display_text == "ab"
                    && segment.color_override.as_deref() == Some("#123456"))
        );
        let saved = serde_json::to_string(&project).unwrap();
        let mut reopened = serde_json::from_str(&saved).unwrap();
        synchronize_legacy_keyboard(&meta, &mut reopened);
        assert_eq!(serde_json::to_string(&reopened).unwrap(), saved);
    }

    #[test]
    fn authored_legacy_keyboard_discards_keys_from_deleted_footage() {
        let meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name":"manual cut", "segments":[
                {"display":{"path":"display.mp4","fps":30}}
            ],"cursors":{}
        }))
        .unwrap();
        let mut project = crate::ProjectConfiguration {
            timeline: Some(timeline(serde_json::json!([
                {"start":1.0,"end":4.0,"timescale":1.0},
                {"start":6.0,"end":9.0,"timescale":1.0}
            ]))),
            ..Default::default()
        };
        let mut track = group_key_events(
            &events(&[("a", 1.0), ("b", 5.0), ("c", 8.0)]),
            5000.0,
            1000.0,
            true,
            true,
        )
        .remove(0);
        track.id = "authored".into();
        track.display_text = "abé".into();
        track.color_override = Some("#123456".into());
        project
            .timeline
            .as_mut()
            .unwrap()
            .keyboard_segments
            .push(track);
        synchronize_legacy_keyboard(&meta, &mut project);
        let segments = &project.timeline.as_ref().unwrap().keyboard_segments;
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].display_text, "a");
        assert_eq!(segments[1].display_text, "é");
        assert_eq!(segments[1].start, 3.0);
        assert_eq!(segments[1].keys[0].time_offset, 2000.0);
        assert!(segments.iter().all(|segment| segment.keys.len() == 1
            && segment.color_override.as_deref() == Some("#123456")));
    }

    #[test]
    fn regeneration_reports_corrupt_capture_logs() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("keyboard.bin"),
            b"invalid capture log",
        )
        .unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({"pretty_name":"corrupt", "segments":[{"display":{"path":"display.mp4","fps":30,"start_time":0.0},"keyboard":"keyboard.bin"}],"cursors":{}})).unwrap();
        meta.project_path = directory.path().to_path_buf();
        let timeline = timeline(serde_json::json!([{ "start":0.0,"end":10.0,"timescale":1.0 }]));
        assert!(generate_project_keyboard_segments(&meta, &timeline, &typing_settings()).is_err());
    }

    #[test]
    fn regeneration_uses_retained_frames_and_capture_start_offset() {
        let timeline = timeline(serde_json::json!([
            {"start":0.0,"end":5.0,"timescale":1.0},
            {"start":6.0,"end":10.0,"timescale":1.0}
        ]));
        let takes = [(events(&[("x", 5.7), ("a", 8.2)]), 0.2)];
        let result = project_keyboard_events(&takes, &timeline, &typing_settings());
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].display_text, "a");
        assert!((result[0].start - 7.0).abs() < 1e-9);
        let (source_time, _) = timeline.get_segment_time(result[0].start).unwrap();
        assert!((source_time + takes[0].1 - 8.2).abs() < 1e-9);
    }

    #[test]
    fn regeneration_keeps_take_identity_and_repeated_clip_ids() {
        let timeline = timeline(serde_json::json!([
            {"recordingSegment":1,"start":0.0,"end":3.0,"timescale":1.0},
            {"recordingSegment":0,"start":0.0,"end":3.0,"timescale":1.0},
            {"recordingSegment":1,"start":0.0,"end":3.0,"timescale":1.0}
        ]));
        let result = project_keyboard_events(
            &[(events(&[("a", 1.0)]), 0.0), (events(&[("b", 1.0)]), 0.0)],
            &timeline,
            &typing_settings(),
        );
        assert_eq!(
            result
                .iter()
                .map(|s| (s.display_text.as_str(), s.start))
                .collect::<Vec<_>>(),
            vec![("b", 1.0), ("a", 4.0), ("b", 7.0)]
        );
        assert_ne!(result[0].id, result[2].id);
    }

    #[test]
    fn regeneration_uses_transition_adjusted_clip_offsets() {
        let mut timeline = timeline(serde_json::json!([
            {"recordingSegment":0,"start":0.0,"end":5.0,"timescale":1.0},
            {"recordingSegment":1,"start":0.0,"end":5.0,"timescale":1.0}
        ]));
        timeline.transitions = serde_json::from_value(
            serde_json::json!([{"segmentIndex":1,"type":"cross-fade","duration":1.0}]),
        )
        .unwrap();
        let result = project_keyboard_events(
            &[
                (KeyboardEvents::default(), 0.0),
                (events(&[("b", 1.0)]), 0.0),
            ],
            &timeline,
            &typing_settings(),
        );
        assert_eq!(result[0].start, 5.0);
        let (source, clip) = timeline.get_segment_time(result[0].start).unwrap();
        assert_eq!(source, 1.0);
        assert_eq!(clip.recording_clip, 1);
    }

    #[test]
    fn regeneration_scales_individual_key_offsets() {
        let timeline = timeline(serde_json::json!([{ "start":7.0,"end":10.0,"timescale":2.0 }]));
        let result = project_keyboard_events(
            &[(events(&[("a", 8.0), ("b", 8.4)]), 0.0)],
            &timeline,
            &typing_settings(),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].start, 0.5);
        assert!((result[0].keys[1].time_offset - 200.0).abs() < 1e-9);
    }

    #[test]
    fn regeneration_does_not_type_during_fullscreen_holds() {
        let mut timeline =
            timeline(serde_json::json!([{ "start":0.0,"end":10.0,"timescale":1.0 }]));
        timeline.text_segments.push(
            serde_json::from_value(
                serde_json::json!({"start":2.0,"end":4.0,"layout":"fullscreen"}),
            )
            .unwrap(),
        );
        let result = project_keyboard_events(
            &[(events(&[("a", 2.0), ("b", 3.0)]), 0.0)],
            &timeline,
            &typing_settings(),
        );
        assert_eq!(result[0].start, 4.0);
        assert_eq!(result[1].start, 5.0);
    }

    #[test]
    fn regeneration_preserves_modifiers_held_across_trim() {
        let timeline = timeline(serde_json::json!([{ "start":2.0,"end":5.0,"timescale":1.0 }]));
        let result = project_keyboard_events(
            &[(events(&[("LMeta", 1.0), ("w", 2.2)]), 0.0)],
            &timeline,
            &typing_settings(),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].display_text, "⌘W");
        assert!((result[0].start - 0.2).abs() < 1e-9);
    }

    fn typed_segment() -> KeyboardTrackSegment {
        group_key_events(
            &events(&[("a", 10.0), ("b", 11.0), ("c", 12.0)]),
            1500.0,
            1000.0,
            true,
            true,
        )
        .remove(0)
    }

    #[test]
    fn ripple_removes_cut_keys_and_rebases_survivors() {
        let mut segment = typed_segment();
        assert!(segment.ripple_delete(10.5, 11.5, 1.0));
        assert_eq!(segment.display_text, "ac");
        assert_eq!(segment.start, 10.0);
        assert_eq!(segment.end, 12.0);
        assert_eq!(segment.keys[1].time_offset, 1000.0);
    }

    #[test]
    fn cuts_and_splits_follow_out_of_order_keys_and_keep_styling() {
        let mut segment = typed_segment();
        segment.keys.swap(0, 1);
        segment.display_text = "éa字".into();
        segment.position_override = Some("top".into());
        segment.uppercase_override = Some(true);
        segment.font_size_override = Some(28);
        let (left, right) = segment.split_at(11.0).unwrap();
        assert_eq!(left.display_text, "a");
        assert_eq!(right.display_text, "é字");
        assert_eq!(right.keys[0].time_offset, 0.0);
        assert_eq!(right.keys[1].time_offset, 1000.0);
        for half in [left, right] {
            assert_eq!(half.position_override, segment.position_override);
            assert_eq!(half.uppercase_override, segment.uppercase_override);
            assert_eq!(half.font_size_override, segment.font_size_override);
        }
        assert!(segment.ripple_delete(10.0, 11.0, 1.0));
        assert_eq!(segment.display_text, "é字");
        assert_eq!(segment.keys[0].key, "b");
        assert_eq!(segment.keys[0].time_offset, 0.0);
        assert_eq!(segment.keys[1].time_offset, 1000.0);
    }

    #[test]
    fn ripple_right_tail_uses_actual_duration_shift() {
        let mut segment = typed_segment();
        assert!(segment.ripple_delete(9.5, 11.5, 1.0));
        assert_eq!(segment.start, 10.5);
        assert_eq!(segment.end, 12.0);
        assert_eq!(segment.display_text, "c");
        assert_eq!(segment.keys[0].time_offset, 500.0);
    }

    #[test]
    fn speed_remaps_key_times_with_segment_bounds() {
        let mut segment = typed_segment();
        segment.remap_times(|time| 10.0 + (time - 10.0) / 2.0);
        assert_eq!(segment.end, 11.5);
        assert_eq!(segment.keys[1].time_offset, 500.0);
        assert_eq!(segment.keys[2].time_offset, 1000.0);
    }

    #[test]
    fn split_partitions_and_rebases_generated_keys() {
        let segment = typed_segment();
        let (left, right) = segment.split_at(11.0).unwrap();
        assert_eq!(left.display_text, "a");
        assert_eq!(right.display_text, "bc");
        assert_eq!(right.keys[0].time_offset, 0.0);
        assert_eq!(right.keys[1].time_offset, 1000.0);
    }

    /// Text typed by hand is typing whatever its letters: one letter in both
    /// cases divides with its keys.
    #[test]
    fn hand_typed_text_of_one_letter_in_both_cases_divides_with_its_keys() {
        let typed = || {
            let mut segment: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
                "id": format!("{MANUAL_KEYBOARD_PREFIX}1"),
                "start": 2.0,
                "end": 3.0,
                "displayText": "Mmm",
                "keys": []
            }))
            .unwrap();
            segment.keys = manual_key_presses(&segment.display_text);
            segment
        };
        let (left, right) = typed().split_at(2.05).unwrap();
        assert_eq!(left.display_text, "M");
        assert_eq!(right.display_text, "mm");

        let mut cut = typed();
        assert!(cut.ripple_delete(2.0, 2.05, 0.05));
        assert_eq!(cut.display_text, "mm");
        assert_eq!(cut.keys.len(), 2);
    }

    /// Letters typed with a modifier held are typing under that modifier's
    /// mark: one key per character, dividing with its keys.
    #[test]
    fn typing_with_a_modifier_held_divides_with_its_keys() {
        let held = || {
            let mut segment = typed_segment();
            segment.start = 10.0;
            segment.end = 14.0;
            segment.display_text = "⌥abc".into();
            segment.keys = [("LAlt", 0.0), ("a", 500.0), ("b", 1500.0), ("c", 2500.0)]
                .into_iter()
                .map(|(key, time_offset)| KeyPressDisplay {
                    key: key.into(),
                    time_offset,
                })
                .collect();
            segment
        };
        let (left, right) = held().split_at(12.0).unwrap();
        assert_eq!(left.display_text, "⌥ab");
        assert_eq!(right.display_text, "c");

        let mut cut = held();
        assert!(cut.ripple_delete(11.0, 12.0, 1.0));
        assert_eq!(cut.display_text, "⌥ac");
        assert_eq!(cut.keys.len(), 3);
    }

    /// One key struck under a modifier is a shortcut even when its presses
    /// match its label one to one: it is not split from its modifier, and it
    /// goes with its key.
    #[test]
    fn one_key_struck_under_a_modifier_stays_with_its_modifier() {
        let option_k = || {
            let mut segment = typed_segment();
            segment.start = 10.0;
            segment.end = 12.0;
            segment.display_text = "⌥K".into();
            segment.keys = [("LAlt", 0.0), ("K", 400.0)]
                .into_iter()
                .map(|(key, time_offset)| KeyPressDisplay {
                    key: key.into(),
                    time_offset,
                })
                .collect();
            segment
        };
        assert!(option_k().split_at(10.3).is_none());
        assert!(!option_k().ripple_delete(10.35, 10.45, 0.1));

        let mut modifier_cut = option_k();
        assert!(modifier_cut.ripple_delete(9.95, 10.05, 0.1));
        assert_eq!(modifier_cut.display_text, "⌥K");
        assert_eq!(modifier_cut.keys.len(), 1);
    }

    /// A modifier held over typed keys shows with them: a split before the
    /// first of them is refused, as for a shortcut, and one between them
    /// leaves the modifier with the keys before it.
    #[test]
    fn a_split_never_leaves_a_held_modifier_on_its_own() {
        let typed = |keys: &[(&str, f64)]| {
            group_key_events(&events(keys), 1500.0, 1000.0, true, true).remove(0)
        };
        let shift_tab = typed(&[("LShift", 10.0), ("Tab", 10.4)]);
        assert_eq!(shift_tab.display_text, "⇧⇥");
        assert!(shift_tab.split_at(10.2).is_none());

        let option_letters = typed(&[("LAlt", 10.0), ("a", 10.4), ("b", 10.8)]);
        assert_eq!(option_letters.display_text, "⌥ab");
        assert!(option_letters.split_at(10.2).is_none());
        let (left, right) = option_letters.split_at(10.6).unwrap();
        assert_eq!(left.display_text, "⌥a");
        assert_eq!(right.display_text, "b");
    }

    /// A cut that takes every typed key from under a held modifier takes the
    /// key press with it; a cut over the modifier alone leaves the keys.
    #[test]
    fn a_cut_never_leaves_a_held_modifier_on_its_own() {
        let typed = |keys: &[(&str, f64)]| {
            group_key_events(&events(keys), 1500.0, 1000.0, true, true).remove(0)
        };
        assert!(!typed(&[("LShift", 10.0), ("Tab", 10.4)]).ripple_delete(10.3, 10.5, 0.2));
        let option_letters = || typed(&[("LOption", 10.0), ("a", 10.4), ("b", 10.8)]);
        assert_eq!(option_letters().display_text, "⌥ab");
        assert!(!option_letters().ripple_delete(10.3, 11.0, 0.7));

        let mut one_letter_left = option_letters();
        assert!(one_letter_left.ripple_delete(10.3, 10.5, 0.2));
        assert_eq!(one_letter_left.display_text, "⌥b");

        let mut modifier_cut = option_letters();
        assert!(modifier_cut.ripple_delete(9.9, 10.1, 0.2));
        assert_eq!(modifier_cut.display_text, "ab");
        assert_eq!(modifier_cut.keys.len(), 2);
    }

    /// A modifier recorded on its own is a key press of its own: a cut that
    /// takes none of its keys leaves it.
    #[test]
    fn a_modifier_recorded_alone_survives_a_cut_beside_its_press() {
        let alone = || {
            group_key_events(&events(&[("LOption", 10.0)]), 1500.0, 1000.0, true, true).remove(0)
        };
        assert_eq!(alone().display_text, "⌥");
        for (cut_start, cut_end) in [(10.5, 10.8), (9.0, 9.5)] {
            let mut segment = alone();
            assert!(segment.ripple_delete(cut_start, cut_end, cut_end - cut_start));
            assert_eq!(segment.display_text, "⌥");
            assert_eq!(segment.keys.len(), 1);
            assert_eq!(segment.keys[0].time_offset, 0.0);
        }
    }

    /// A named key struck again with no modifier, and a Shift shortcut struck
    /// again, are combinations too: both halves of a split keep the label.
    #[test]
    fn a_repeated_named_key_and_a_repeated_shift_shortcut_stay_whole() {
        let cases: [(&[&str], &str, &str); 2] = [(&[], "F5", "F5"), (&["LShift"], "Tab", "⇧⇥")];
        for (modifiers, key, label) in cases {
            let segment = repeated_shortcut(modifiers, key, &[1000.0, 2200.0]);
            assert_eq!(segment.display_text, label);
            let (left, right) = segment.split_at(1.6).unwrap();
            assert_eq!(left.display_text, label);
            assert_eq!(right.display_text, label);
            assert_eq!((left.keys.len(), right.keys.len()), (1, 1));

            let mut cut = segment.clone();
            assert!(cut.ripple_delete(0.95, 1.05, 0.1));
            assert_eq!(cut.display_text, label);
            assert_eq!(cut.keys.len(), 1);
        }
    }

    #[test]
    fn a_hand_made_shortcut_is_not_split_from_its_modifier() {
        let mut segment: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
            "id": format!("{MANUAL_KEYBOARD_PREFIX}1"),
            "start": 2.0,
            "end": 3.0,
            "displayText": "⌘K",
            "keys": []
        }))
        .unwrap();
        segment.keys = manual_key_presses(&segment.display_text);
        assert_eq!(segment.keys.len(), 2);
        assert!(segment.split_at(2.03).is_none());
        assert!(segment.split_at(2.5).is_none());
    }

    #[test]
    fn a_doubled_typed_letter_divides_with_its_keys() {
        let segment = group_key_events(
            &events(&[("a", 10.0), ("a", 10.4)]),
            1500.0,
            1000.0,
            true,
            true,
        )
        .remove(0);
        assert_eq!(segment.display_text, "aa");
        let (left, right) = segment.split_at(10.2).unwrap();
        assert_eq!(left.display_text, "a");
        assert_eq!(right.display_text, "a");
    }

    #[test]
    fn a_cut_through_a_repeated_shortcut_rebases_the_presses_left() {
        let mut segment = repeated_shortcut(&["LMeta"], "c", &[1000.0, 2200.0, 3400.0]);
        let start = segment.start;
        assert!(segment.ripple_delete(2.15, 2.25, 0.1));
        assert_eq!(segment.start, start);
        let times: Vec<f64> = segment
            .keys
            .iter()
            .map(|key| start + key.time_offset / 1000.0)
            .collect();
        assert_eq!(times.len(), 2);
        assert!((times[0] - 1.0).abs() < 1e-9, "{times:?}");
        assert!((times[1] - 3.3).abs() < 1e-9, "{times:?}");
    }

    /// One shortcut struck at each of `times_ms`, as the recording groups it.
    fn repeated_shortcut(modifiers: &[&str], key: &str, times_ms: &[f64]) -> KeyboardTrackSegment {
        let event = |key: &str, time_ms: f64, down: bool| KeyPressEvent {
            key: key.into(),
            key_code: key.into(),
            time_ms,
            down,
        };
        let mut presses = Vec::new();
        for &time_ms in times_ms {
            for modifier in modifiers {
                presses.push(event(modifier, time_ms - 20.0, true));
            }
            presses.push(event(key, time_ms, true));
            presses.push(event(key, time_ms + 80.0, false));
            for modifier in modifiers {
                presses.push(event(modifier, time_ms + 100.0, false));
            }
        }
        let mut segments = group_shortcuts(&KeyboardEvents { presses }, 1500.0, false);
        assert_eq!(segments.len(), 1);
        let segment = segments.remove(0);
        assert_eq!(segment.keys.len(), times_ms.len());
        segment
    }

    /// A shortcut struck twice is two presses of one combination: split
    /// between them, each half shows the whole shortcut.
    #[test]
    fn a_repeated_shortcut_keeps_its_label_on_both_sides_of_a_split() {
        let segment = repeated_shortcut(&["LMeta"], "c", &[1000.0, 2200.0]);
        assert_eq!(segment.display_text, "⌘C");
        let (left, right) = segment.split_at(1.6).unwrap();
        assert_eq!(left.display_text, "⌘C");
        assert_eq!(right.display_text, "⌘C");
        assert_eq!(left.keys.len(), 1);
        assert_eq!(right.keys.len(), 1);
        assert!((right.keys[0].time_offset - 600.0).abs() < 1e-6);
        // Nothing is struck after the last press, so there is nothing to split off.
        assert!(segment.split_at(3.0).is_none());
    }

    /// Cutting one press of a repeated shortcut leaves the shortcut, and
    /// cutting them all removes it.
    #[test]
    fn a_cut_through_a_repeated_shortcut_keeps_its_label_while_a_press_is_left() {
        let mut segment = repeated_shortcut(&["LMeta"], "c", &[1000.0, 2200.0]);
        assert!(segment.ripple_delete(0.95, 1.05, 0.1));
        assert_eq!(segment.display_text, "⌘C");
        assert_eq!(segment.keys.len(), 1);

        let mut gone = repeated_shortcut(&["LMeta"], "c", &[1000.0, 2200.0]);
        assert!(!gone.ripple_delete(0.95, 2.25, 1.3));
    }

    /// As many presses as the label has characters is still one combination.
    #[test]
    fn three_presses_of_a_three_character_shortcut_stay_whole() {
        let segment = repeated_shortcut(&["LShift", "LMeta"], "p", &[1000.0, 2200.0, 3400.0]);
        assert_eq!(segment.display_text, "⇧⌘P");
        let (left, right) = segment.split_at(1.6).unwrap();
        assert_eq!(left.display_text, "⇧⌘P");
        assert_eq!(right.display_text, "⇧⌘P");
        assert_eq!((left.keys.len(), right.keys.len()), (1, 2));

        let mut cut = segment.clone();
        assert!(cut.ripple_delete(2.15, 2.25, 0.1));
        assert_eq!(cut.display_text, "⇧⌘P");
        assert_eq!(cut.keys.len(), 2);
    }

    /// More presses than the label has characters: the shortcut splits and
    /// survives a cut like any other repeated one, rather than refusing the
    /// split and going whole with the cut.
    #[test]
    fn a_shortcut_struck_more_often_than_its_label_is_long_splits_and_survives_a_cut() {
        let segment = repeated_shortcut(&["LMeta"], "w", &[1000.0, 2200.0, 3400.0]);
        assert_eq!(segment.display_text, "⌘W");
        let (left, right) = segment.split_at(1.6).unwrap();
        assert_eq!(left.display_text, "⌘W");
        assert_eq!(right.display_text, "⌘W");
        assert_eq!((left.keys.len(), right.keys.len()), (1, 2));

        let mut cut = segment.clone();
        assert!(cut.ripple_delete(2.15, 2.25, 0.1));
        assert_eq!(cut.display_text, "⌘W");
        assert_eq!(cut.keys.len(), 2);
    }

    #[test]
    fn a_cut_through_a_hand_made_shortcut_keeps_its_label_while_its_key_is_left() {
        let shortcut = || {
            let mut segment: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
                "id": format!("{MANUAL_KEYBOARD_PREFIX}1"),
                "start": 2.0,
                "end": 3.0,
                "displayText": manual_key_text("ctrl F5"),
                "keys": []
            }))
            .unwrap();
            segment.keys = manual_key_presses(&segment.display_text);
            segment
        };
        // Cutting only the Control press keeps the shortcut and its F5.
        let mut segment = shortcut();
        assert!(segment.ripple_delete(2.0, 2.05, 0.05));
        assert_eq!(segment.display_text, "⌃F5");
        let keys: Vec<(&str, f64)> = segment
            .keys
            .iter()
            .map(|key| (key.key.as_str(), key.time_offset))
            .collect();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].0, "F5");
        assert!((keys[0].1 - 20.0).abs() < 1e-6, "{keys:?}");
        // Cutting the F5 press leaves only a modifier: the shortcut goes.
        assert!(!shortcut().ripple_delete(2.06, 2.1, 0.04));
    }

    #[test]
    fn a_cut_through_a_hand_made_shift_shortcut_keeps_its_label() {
        let shortcut = |typed: &str| {
            let mut segment: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
                "id": format!("{MANUAL_KEYBOARD_PREFIX}1"),
                "start": 2.0,
                "end": 3.0,
                "displayText": manual_key_text(typed),
                "keys": []
            }))
            .unwrap();
            segment.keys = manual_key_presses(&segment.display_text);
            segment
        };
        for (typed, label, key) in [("shift+tab", "⇧⇥", "Tab"), ("shift+f5", "⇧F5", "F5")] {
            let mut segment = shortcut(typed);
            assert!(segment.ripple_delete(2.0, 2.05, 0.05), "{typed}");
            assert_eq!(segment.display_text, label);
            let keys: Vec<&str> = segment.keys.iter().map(|key| key.key.as_str()).collect();
            assert_eq!(keys, [key]);
            assert!(!shortcut(typed).ripple_delete(2.06, 2.1, 0.04), "{typed}");
        }
    }

    #[test]
    fn has_recorded_keyboard_events_detects_non_empty_keyboard_bin() {
        let directory = tempfile::tempdir().unwrap();
        KeyboardEvents::default()
            .write_to_file(&directory.path().join("keyboard.bin"))
            .unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "empty keys",
            "segments": [{"display": {"path": "display.mp4", "fps": 30}, "keyboard": "keyboard.bin"}],
            "cursors": {}
        }))
        .unwrap();
        meta.project_path = directory.path().to_path_buf();
        assert!(!has_recorded_keyboard_events(&meta));

        events(&[("a", 0.5)])
            .write_to_file(&directory.path().join("keyboard.bin"))
            .unwrap();
        assert!(has_recorded_keyboard_events(&meta));
    }

    #[test]
    fn has_recorded_keyboard_events_falls_back_to_segment_directory_keyboard_bin() {
        let directory = tempfile::tempdir().unwrap();
        let segment_dir = directory.path().join("content");
        std::fs::create_dir_all(&segment_dir).unwrap();
        let mut meta: crate::RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "fallback keys",
            "segments": [{"display": {"path": "content/display.mp4", "fps": 30}}],
            "cursors": {}
        }))
        .unwrap();
        meta.project_path = directory.path().to_path_buf();
        assert!(!has_recorded_keyboard_events(&meta));

        events(&[("b", 1.25)])
            .write_to_file(&segment_dir.join("keyboard.bin"))
            .unwrap();
        assert!(has_recorded_keyboard_events(&meta));
    }
}

#[cfg(test)]
mod manual_key_tests {
    use super::*;

    #[test]
    fn a_sentence_splits_into_words_or_keys_back_to_back() {
        let words = manual_key_runs("ship it now", "words");
        assert_eq!(
            words
                .iter()
                .map(|run| run.text.as_str())
                .collect::<Vec<_>>(),
            vec!["ship", "it", "now"]
        );
        for pair in words.windows(2) {
            assert!((pair[0].offset + pair[0].length - pair[1].offset).abs() < 1e-9);
        }
        // The last word is held to be read.
        assert!(words[2].length >= 1.2);
        let keys = manual_key_runs("hi you", "keys");
        assert_eq!(
            keys.iter().map(|run| run.text.as_str()).collect::<Vec<_>>(),
            vec!["h", "i", "␣", "y", "o", "u"]
        );
        assert!(keys[0].length < 0.3);
        assert_eq!(manual_key_runs("ship it", "sentence").len(), 1);
        // A shortcut is always one key press.
        assert_eq!(manual_key_runs("⌘⇧P", "keys").len(), 1);
        assert_eq!(manual_key_runs("⇧⇥", "keys").len(), 1);
        assert!(manual_key_runs("   ", "words").is_empty());
    }

    #[test]
    fn words_become_a_shortcuts_symbols_and_text_stays_text() {
        assert_eq!(manual_key_text("cmd+shift+p"), "⌘⇧P");
        assert_eq!(manual_key_text("Ctrl K"), "⌃K");
        assert_eq!(manual_key_text("alt + enter"), "⌥⏎");
        assert_eq!(manual_key_text("enter"), "⏎");
        assert_eq!(manual_key_text("⌘K"), "⌘K");
        assert_eq!(manual_key_text("hello world"), "hello world");
        assert_eq!(manual_key_text("shift"), "shift");
        assert_eq!(manual_key_text(""), "");
        assert_eq!(manual_key_text("cmd shift p"), "⌘⇧P");
        assert_eq!(manual_key_text("ctrl F5"), "⌃F5");
        assert_eq!(manual_key_text("shift enter"), "⇧⏎");
        assert_eq!(manual_key_text("cmd+click"), "⌘CLICK");
        for phrase in ["super cool", "Command center", "alt text", "shift happens"] {
            assert_eq!(manual_key_text(phrase), phrase);
        }
    }

    #[test]
    fn typing_key_by_key_keeps_each_character_whole() {
        let texts = |text: &str| {
            manual_key_runs(text, "keys")
                .into_iter()
                .map(|run| run.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(texts("ok 👍🏽"), ["o", "k", "␣", "👍🏽"]);
        assert_eq!(
            texts("👨\u{200d}👩\u{200d}👧!"),
            ["👨\u{200d}👩\u{200d}👧", "!"]
        );
        assert_eq!(texts("🇺🇸🇬🇧"), ["🇺🇸", "🇬🇧"]);
        assert_eq!(texts("cafe\u{301}"), ["c", "a", "f", "e\u{301}"]);
        assert_eq!(texts("1\u{fe0f}\u{20e3}"), ["1\u{fe0f}\u{20e3}"]);
        assert!(manual_key_runs("", "keys").is_empty());
    }

    #[test]
    fn typed_text_is_struck_once_per_code_point() {
        // Cutting, splitting and shortcut detection count presses against
        // the text's code points; the reveal keeps a character whole.
        let presses = manual_key_presses("a👍🏽");
        assert_eq!(presses.len(), 3);
        assert_eq!(presses[2].time_offset, 220.0);
    }

    #[test]
    fn a_shortcut_strikes_its_key_after_its_modifiers_and_text_one_key_at_a_time() {
        let shortcut = manual_key_presses("⌘⇧P");
        assert_eq!(
            shortcut
                .iter()
                .map(|key| (key.key.as_str(), key.time_offset))
                .collect::<Vec<_>>(),
            vec![("Meta", 0.0), ("LShift", 0.0), ("P", 70.0)]
        );
        let typed = manual_key_presses("hi ⏎");
        assert_eq!(
            typed
                .iter()
                .map(|key| (key.key.as_str(), key.time_offset))
                .collect::<Vec<_>>(),
            vec![("H", 0.0), ("I", 110.0), ("Space", 220.0), ("Enter", 330.0)]
        );
    }

    #[test]
    fn a_function_key_in_a_hand_made_shortcut_is_one_key() {
        let keys = |text: &str| -> Vec<(String, f64)> {
            manual_key_presses(text)
                .into_iter()
                .map(|key| (key.key, key.time_offset))
                .collect()
        };
        assert_eq!(manual_key_text("ctrl F5"), "⌃F5");
        assert_eq!(
            keys("⌃F5"),
            vec![("LControl".into(), 0.0), ("F5".into(), 70.0)]
        );
        assert_eq!(
            keys("⌘⇧F12"),
            vec![
                ("Meta".into(), 0.0),
                ("LShift".into(), 0.0),
                ("F12".into(), 70.0)
            ]
        );
        assert_eq!(manual_key_text("shift+f5"), "⇧F5");
        assert_eq!(
            keys("⇧F5"),
            vec![("LShift".into(), 0.0), ("F5".into(), 70.0)]
        );
        assert_eq!(
            keys("⇧⇥"),
            vec![("LShift".into(), 0.0), ("Tab".into(), 70.0)]
        );
        // Not a function key: each character is still its own key.
        assert_eq!(keys("⌘F25").len(), 4);
        // Typed text stays one key per character.
        assert_eq!(keys("F5").len(), 2);
    }
}
