//! Streaming mode: hides titles, emails, people's names and media stills in
//! what the app draws. Display only, so nothing a project, upload, export or
//! the store holds changes; every caller still keeps and acts on the real
//! value and only swaps what it paints.

use std::{
    borrow::Cow,
    collections::hash_map::RandomState,
    hash::BuildHasher,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui::{
    AnyElement, App, Corners, Hsla, IntoElement, ParentElement, Pixels, Size, Styled, Window,
    canvas, div, fill, px,
};

use crate::i18n::tr;

pub const STORE_KEY: &str = "streamingMode";

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn init(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// Persist and apply. Settings, the tray and the menu bar all come through
/// here so every switch reaches every window the same way.
pub fn set(on: bool, cx: &mut App) {
    if !crate::store::set_store_setting(
        crate::store::GENERAL_SETTINGS,
        STORE_KEY,
        serde_json::Value::Bool(on),
    ) {
        tracing::warn!("streaming mode not saved");
        return;
    }
    apply(on, cx);
}

pub fn toggle(cx: &mut App) {
    set(!enabled(), cx);
}

fn apply(on: bool, cx: &mut App) {
    if ENABLED.swap(on, Ordering::Relaxed) == on {
        return;
    }
    tracing::info!(on, "streaming mode changed");
    crate::menus::refresh(cx);
    crate::tray::meetings::changed(cx);
    cx.refresh_windows();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    Recording,
    Screenshot,
    Note,
    Meeting,
}

impl TitleKind {
    fn label(self) -> &'static str {
        match self {
            Self::Recording => tr::streaming_mode::recording(),
            Self::Screenshot => tr::streaming_mode::screenshot(),
            Self::Note => tr::streaming_mode::note(),
            Self::Meeting => tr::streaming_mode::meeting(),
        }
    }
}

impl From<crate::library::MediaKind> for TitleKind {
    fn from(kind: crate::library::MediaKind) -> Self {
        match kind {
            crate::library::MediaKind::Screenshot => Self::Screenshot,
            crate::library::MediaKind::Studio | crate::library::MediaKind::Instant => {
                Self::Recording
            }
        }
    }
}

/// The title to draw: the real one, or a stand-in when streaming.
pub fn title(kind: TitleKind, real: &str) -> Cow<'_, str> {
    title_when(enabled(), kind, real)
}

fn title_when(on: bool, kind: TitleKind, real: &str) -> Cow<'_, str> {
    if on {
        Cow::Owned(mask_title(kind.label(), real, session_tag))
    } else {
        Cow::Borrowed(real)
    }
}

pub fn email(real: &str) -> Cow<'_, str> {
    email_when(enabled(), real)
}

fn email_when(on: bool, real: &str) -> Cow<'_, str> {
    if on {
        Cow::Owned(mask_email(real))
    } else {
        Cow::Borrowed(real)
    }
}

/// A person's real name, from an account, a calendar or contacts. Generic
/// labels such as "Me" or "Person 2" are not names and are never passed here.
pub fn person(real: &str) -> Cow<'_, str> {
    person_when(enabled(), real)
}

fn person_when(on: bool, real: &str) -> Cow<'_, str> {
    if on {
        Cow::Owned(mask_title(tr::streaming_mode::person(), real, session_tag))
    } else {
        Cow::Borrowed(real)
    }
}

/// A participant or attendee shown by whatever identifies them, a name or an
/// email address.
pub fn contact(real: &str) -> Cow<'_, str> {
    contact_when(enabled(), real)
}

fn contact_when(on: bool, real: &str) -> Cow<'_, str> {
    if real.contains('@') {
        email_when(on, real)
    } else {
        person_when(on, real)
    }
}

/// Anything else that is free text the user or a calendar wrote: an
/// organization name, a calendar event title.
pub fn text(real: &str) -> Cow<'_, str> {
    text_when(enabled(), real)
}

fn text_when(on: bool, real: &str) -> Cow<'_, str> {
    if on {
        Cow::Owned(mask_text(real, session_tag))
    } else {
        Cow::Borrowed(real)
    }
}

const TAG_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const TAG_LEN: usize = 4;
const DOTS: &str = "\u{2022}\u{2022}\u{2022}";

/// Four characters that stay the same for one value everywhere in this run
/// of the app, so a stand-in in the Library matches the one in the editor or
/// the tray. The hasher's keys are random per launch, so the tag says nothing
/// about the value it hides.
fn session_tag(value: &str) -> String {
    static HASHER: OnceLock<RandomState> = OnceLock::new();
    tag_from_hash(HASHER.get_or_init(RandomState::new).hash_one(value))
}

fn tag_from_hash(mut hash: u64) -> String {
    let mut tag = String::with_capacity(TAG_LEN);
    for _ in 0..TAG_LEN {
        tag.push(TAG_ALPHABET[(hash & 31) as usize] as char);
        hash >>= 5;
    }
    tag
}

fn mask_title(label: &str, real: &str, tag: impl Fn(&str) -> String) -> String {
    let real = real.trim();
    if real.is_empty() {
        return label.to_string();
    }
    format!("{label} {}", tag(real))
}

fn mask_email(real: &str) -> String {
    let real = real.trim();
    if real.is_empty() {
        return String::new();
    }
    let Some((local, domain)) = real.rsplit_once('@') else {
        return DOTS.to_string();
    };
    let first = local.chars().next().filter(|c| c.is_alphanumeric());
    let tld = domain.rsplit_once('.').map(|(_, tld)| tld).filter(|tld| {
        !tld.is_empty() && tld.len() <= 6 && tld.chars().all(|c| c.is_ascii_alphabetic())
    });
    let mut masked = String::new();
    if let Some(first) = first {
        masked.push(first);
    }
    masked.push_str(DOTS);
    masked.push('@');
    masked.push_str(DOTS);
    if let Some(tld) = tld {
        masked.push('.');
        masked.push_str(&tld.to_ascii_lowercase());
    }
    masked
}

fn mask_text(real: &str, tag: impl Fn(&str) -> String) -> String {
    let real = real.trim();
    if real.is_empty() {
        String::new()
    } else {
        format!("{DOTS} {}", tag(real))
    }
}

/// How strongly a still is blurred, in logical pixels of gaussian sigma.
/// Window titles in a screen recording sit around 4-8 px tall at thumbnail
/// size; a sigma of this size leaves no edge of a glyph behind.
const VEIL_SIGMA: f32 = 14.;

/// A layer for a thumbnail's container, added after the image so it paints
/// over it: the image beneath is blurred on the GPU at draw time, then tinted
/// with the surface colour so it reads as frosted even where a renderer skips
/// the blur. Nothing about the image itself changes. `None` when streaming
/// mode is off, so the normal path adds no element at all.
pub fn veil(radius: f32, surface: Hsla) -> Option<impl IntoElement> {
    let tint = Hsla {
        a: VEIL_TINT_ALPHA,
        ..surface
    };
    enabled().then(|| {
        canvas(
            |_, _, _| {},
            move |bounds, _, window: &mut Window, _| {
                let corners = Corners::all(px(radius));
                window.paint_backdrop_blur(bounds, corners, px(VEIL_SIGMA));
                window.paint_quad(fill(bounds, tint).corner_radii(corners));
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    })
}

const VEIL_TINT_ALPHA: f32 = 0.55;

/// [`veil`] for an image that has no container of its own: wrapped in one of
/// `size` with the veil over it while streaming, returned as it is otherwise.
pub fn veiled(
    image: impl IntoElement,
    size: Size<Pixels>,
    radius: f32,
    surface: Hsla,
) -> AnyElement {
    match veil(radius, surface) {
        Some(veil) => div()
            .relative()
            .flex_shrink_0()
            .w(size.width)
            .h(size.height)
            .child(image)
            .child(veil)
            .into_any_element(),
        None => image.into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_tag(_: &str) -> String {
        "AB12".into()
    }

    #[test]
    fn titles_become_the_kind_and_a_tag() {
        assert_eq!(
            mask_title("Recording", "Q3 board deck", fixed_tag),
            "Recording AB12"
        );
        assert_eq!(mask_title("Note", "  ", fixed_tag), "Note");
        assert_eq!(mask_title("Note", "", fixed_tag), "Note");
    }

    #[test]
    fn a_title_never_appears_in_its_stand_in() {
        let real = "Acme layoffs plan";
        let masked = mask_title("Recording", real, session_tag);
        assert!(!masked.contains("Acme"));
        assert!(!masked.contains("layoffs"));
        assert!(masked.starts_with("Recording "));
        assert_eq!(masked.len(), "Recording ".len() + TAG_LEN);
    }

    #[test]
    fn the_same_title_gets_the_same_tag_and_different_titles_usually_do_not() {
        assert_eq!(session_tag("Standup"), session_tag("Standup"));
        assert_eq!(session_tag("Standup"), session_tag("Standup"));
        let tags: std::collections::HashSet<_> = (0..200)
            .map(|i| session_tag(&format!("Title {i}")))
            .collect();
        assert!(tags.len() >= 195);
    }

    #[test]
    fn tags_use_only_unambiguous_characters() {
        for hash in [0, 1, u64::MAX, 0x1234_5678_9abc_def0] {
            let tag = tag_from_hash(hash);
            assert_eq!(tag.len(), TAG_LEN);
            assert!(tag.bytes().all(|b| TAG_ALPHABET.contains(&b)));
        }
    }

    #[test]
    fn emails_keep_only_a_first_letter_and_the_top_level_domain() {
        assert_eq!(mask_email("richie@example.com"), "r•••@•••.com");
        assert_eq!(mask_email("Jane.Doe@sub.example.co.uk"), "J•••@•••.uk");
        assert_eq!(mask_email("  a@b.io "), "a•••@•••.io");
        assert_eq!(mask_email("+tag@example.org"), "•••@•••.org");
        assert_eq!(mask_email("user@localhost"), "u•••@•••");
        assert_eq!(mask_email("user@example.c0m"), "u•••@•••");
        assert_eq!(mask_email("not an email"), "•••");
        assert_eq!(mask_email(""), "");
    }

    #[test]
    fn emails_with_multibyte_first_letters_do_not_split_a_character() {
        assert_eq!(mask_email("éva@example.fr"), "é•••@•••.fr");
        assert_eq!(mask_email("田中@example.jp"), "田•••@•••.jp");
    }

    #[test]
    fn free_text_hides_everything() {
        assert_eq!(mask_text("Acme Inc", fixed_tag), "••• AB12");
        assert_eq!(mask_text(" ", fixed_tag), "");
    }

    #[test]
    fn off_returns_the_real_value_untouched() {
        assert!(matches!(
            title_when(false, TitleKind::Recording, "Demo"),
            Cow::Borrowed("Demo")
        ));
        assert!(matches!(
            email_when(false, "a@b.com"),
            Cow::Borrowed("a@b.com")
        ));
        assert!(matches!(person_when(false, "Ada"), Cow::Borrowed("Ada")));
        assert!(matches!(text_when(false, "Acme"), Cow::Borrowed("Acme")));
    }

    #[test]
    fn on_masks_every_kind_of_value() {
        let recording = title_when(true, TitleKind::Recording, "Demo");
        let screenshot = title_when(true, TitleKind::Screenshot, "Demo");
        let note = title_when(true, TitleKind::Note, "Demo");
        assert!(recording.starts_with("Recording "));
        assert!(screenshot.starts_with("Screenshot "));
        assert!(note.starts_with("Note "));
        assert_eq!(
            recording["Recording ".len()..],
            screenshot["Screenshot ".len()..]
        );
        assert_eq!(email_when(true, "a@b.com"), "a•••@•••.com");
        let person = person_when(true, "Ada Lovelace");
        assert!(person.starts_with("Person "));
        assert!(!person.contains("Ada"));
        let org = text_when(true, "Acme");
        assert!(org.starts_with("••• "));
        assert!(!org.contains("Acme"));
    }

    #[test]
    fn contacts_mask_as_an_email_or_a_name() {
        assert_eq!(contact_when(true, "ana@example.com"), "a•••@•••.com");
        let named = contact_when(true, "Ana Ruiz");
        assert!(named.starts_with("Person "));
        assert!(!named.contains("Ana"));
        assert!(matches!(
            contact_when(false, "Ana Ruiz"),
            Cow::Borrowed("Ana Ruiz")
        ));
    }
}
