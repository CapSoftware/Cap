use std::sync::{
    OnceLock,
    atomic::{AtomicU8, Ordering},
};

use gpui::App;

include!(concat!(env!("OUT_DIR"), "/i18n.rs"));

pub const SETTING_KEY: &str = "uiLanguage";
/// Wins over the setting and the system language, for example
/// `CAP_GPUI_LOCALE=ja` (or `pseudo` in a debug build).
pub const LOCALE_ENV: &str = "CAP_GPUI_LOCALE";
const SYSTEM_SETTING: &str = "system";

static CURRENT: AtomicU8 = AtomicU8::new(Locale::En as u8);

fn index() -> usize {
    CURRENT.load(Ordering::Relaxed) as usize
}

pub fn current() -> Locale {
    Locale::ALL[index()]
}

/// A number for a translated sentence, with the decimal comma French,
/// Spanish and German write (`1,5 GB`).
pub fn decimal(value: impl std::fmt::Display) -> String {
    let text = value.to_string();
    if decimal_comma(current()) {
        text.replace('.', ",")
    } else {
        text
    }
}

/// The number typed in a field. A decimal comma is read where [`decimal`]
/// writes one.
pub fn parse_decimal(text: &str) -> Option<f64> {
    parse_decimal_in(current(), text)
}

fn parse_decimal_in(locale: Locale, text: &str) -> Option<f64> {
    let text = text.trim();
    let value = if decimal_comma(locale) {
        text.replace(',', ".").parse::<f64>()
    } else {
        text.parse::<f64>()
    };
    value.ok().filter(|value| value.is_finite())
}

fn decimal_comma(locale: Locale) -> bool {
    matches!(locale, Locale::Fr | Locale::Es | Locale::De)
}

/// What the language picker stores: follow the system, or one catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preference {
    System,
    Fixed(Locale),
}

impl Preference {
    /// Absent, `"system"` and codes this build has no catalog for (written by
    /// a newer build, or `pseudo` from a debug one) all follow the system.
    /// The stored value is left as it is until the picker writes a new one.
    pub fn from_setting(value: Option<&str>) -> Self {
        value
            .and_then(Locale::from_code)
            .map_or(Self::System, Self::Fixed)
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::System => SYSTEM_SETTING,
            Self::Fixed(locale) => locale.code(),
        }
    }

    /// Picker order: System default, then every catalog.
    pub fn options() -> impl Iterator<Item = Self> {
        std::iter::once(Self::System).chain(Locale::ALL.into_iter().map(Self::Fixed))
    }
}

/// Before the first lookup: `main` calls this ahead of the theme, menus and
/// tray.
pub fn init(setting: Option<&str>) {
    set(resolve(Preference::from_setting(setting)));
}

pub fn resolve(preference: Preference) -> Locale {
    if let Some(locale) = std::env::var(LOCALE_ENV)
        .ok()
        .as_deref()
        .and_then(match_tag)
    {
        return locale;
    }
    resolve_preference(preference, system)
}

fn resolve_preference(preference: Preference, system: impl FnOnce() -> Locale) -> Locale {
    match preference {
        Preference::Fixed(locale) => locale,
        Preference::System => system(),
    }
}

/// The first of the user's preferred system languages that has a catalog,
/// read once: the picker labels its System default row with it every render.
pub fn system() -> Locale {
    static SYSTEM: OnceLock<Locale> = OnceLock::new();
    *SYSTEM.get_or_init(|| first_supported(sys_locale::get_locales()))
}

fn first_supported(tags: impl IntoIterator<Item = String>) -> Locale {
    tags.into_iter()
        .find_map(|tag| match_tag(&tag))
        .unwrap_or(Locale::En)
}

/// A BCP 47 (`zh-Hans-CN`) or POSIX (`de_DE.UTF-8`) tag to a catalog, by
/// language subtag. Simplified Chinese (`Hans`, `CN`, `SG`, or no qualifier)
/// is `zh-CN`. Traditional Chinese has no catalog, so it returns `None` and
/// the next preferred language is tried rather than showing Simplified.
fn match_tag(tag: &str) -> Option<Locale> {
    let tag = tag.split(['.', '@']).next().unwrap_or_default();
    let mut subtags = tag.split(['-', '_']).filter(|subtag| !subtag.is_empty());
    let language = subtags.next()?;
    if language.eq_ignore_ascii_case("zh") {
        for subtag in subtags {
            if ["hans", "cn", "sg"]
                .iter()
                .any(|simplified| subtag.eq_ignore_ascii_case(simplified))
            {
                return Some(Locale::ZhCn);
            }
            if ["hant", "tw", "hk", "mo"]
                .iter()
                .any(|traditional| subtag.eq_ignore_ascii_case(traditional))
            {
                return None;
            }
        }
        return Some(Locale::ZhCn);
    }
    Locale::ALL
        .into_iter()
        .find(|locale| locale.code().eq_ignore_ascii_case(language))
}

fn set(locale: Locale) {
    CURRENT.store(locale as u8, Ordering::Relaxed);
}

/// Switch languages without a restart. Rendered text reads the new tables on
/// the next frame; the menu bar and the tray hold their strings natively, so
/// they are rebuilt, and every window is redrawn past its view caches.
pub fn apply(preference: Preference, cx: &mut App) {
    let locale = resolve(preference);
    if locale == current() {
        return;
    }
    set(locale);
    tracing::info!(locale = locale.code(), "ui language changed");
    crate::menus::refresh(cx);
    crate::tray::refresh_menu(cx);
    cx.refresh_windows();
}

pub mod messages;

#[cfg(test)]
mod dialogs_surface_tests;
#[cfg(test)]
mod editor_panels_surface_tests;
#[cfg(test)]
mod editor_shell_surface_tests;
#[cfg(test)]
mod settings_surface_tests;
#[cfg(test)]
mod surface_tests;
#[cfg(test)]
mod tests;
