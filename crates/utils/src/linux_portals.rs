//! Which xdg-desktop-portal interfaces this desktop offers, and their
//! versions. `cap doctor` reports them on Linux.

use zbus::{Connection, fdo::PropertiesProxy, names::InterfaceName};

const PORTAL_DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Portal {
    ScreenCast,
    Screenshot,
    GlobalShortcuts,
    RemoteDesktop,
}

impl Portal {
    pub const ALL: [Portal; 4] = [
        Portal::ScreenCast,
        Portal::Screenshot,
        Portal::GlobalShortcuts,
        Portal::RemoteDesktop,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::ScreenCast => "ScreenCast",
            Self::Screenshot => "Screenshot",
            Self::GlobalShortcuts => "GlobalShortcuts",
            Self::RemoteDesktop => "RemoteDesktop",
        }
    }

    pub fn interface(self) -> &'static str {
        match self {
            Self::ScreenCast => "org.freedesktop.portal.ScreenCast",
            Self::Screenshot => "org.freedesktop.portal.Screenshot",
            Self::GlobalShortcuts => "org.freedesktop.portal.GlobalShortcuts",
            Self::RemoteDesktop => "org.freedesktop.portal.RemoteDesktop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionType {
    Wayland,
    X11,
    Unknown,
}

impl SessionType {
    /// The same rule the recorder uses to choose the ScreenCast portal over
    /// X11 capture.
    pub fn current() -> Self {
        Self::from_environment(
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
            std::env::var_os("DISPLAY").is_some(),
            std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        )
    }

    pub fn from_environment(wayland: bool, x11: bool, session: Option<&str>) -> Self {
        if wayland && (!x11 || session.is_some_and(|s| s.eq_ignore_ascii_case("wayland"))) {
            Self::Wayland
        } else if x11 {
            Self::X11
        } else {
            Self::Unknown
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Unknown => "unknown",
        }
    }
}

/// The `version` of each portal interface, `None` where the desktop does not
/// offer it. An error means the portal service itself could not be reached.
pub async fn portal_versions() -> Result<Vec<(Portal, Option<u32>)>, String> {
    let connection = Connection::session()
        .await
        .map_err(|error| format!("Could not connect to the session bus: {error}"))?;
    let proxy = PropertiesProxy::builder(&connection)
        .destination(PORTAL_DESTINATION)
        .and_then(|builder| builder.path(PORTAL_PATH))
        .map_err(|error| error.to_string())?
        .build()
        .await
        .map_err(|error| error.to_string())?;

    let mut versions = Vec::with_capacity(Portal::ALL.len());
    for portal in Portal::ALL {
        let interface =
            InterfaceName::try_from(portal.interface()).map_err(|error| error.to_string())?;
        let version = match proxy.get(interface, "version").await {
            Ok(value) => u32::try_from(value).ok(),
            // The portal service answered: it just does not offer this one.
            Err(
                zbus::fdo::Error::InvalidArgs(_)
                | zbus::fdo::Error::UnknownInterface(_)
                | zbus::fdo::Error::UnknownProperty(_),
            ) => None,
            Err(error) => {
                return Err(format!(
                    "The desktop portal service could not be reached ({error})"
                ));
            }
        };
        versions.push((portal, version));
    }
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_type_follows_the_recorder_rule() {
        assert_eq!(
            SessionType::from_environment(true, false, None),
            SessionType::Wayland
        );
        assert_eq!(
            SessionType::from_environment(true, true, Some("wayland")),
            SessionType::Wayland
        );
        assert_eq!(
            SessionType::from_environment(true, true, Some("x11")),
            SessionType::X11
        );
        assert_eq!(
            SessionType::from_environment(false, true, None),
            SessionType::X11
        );
        assert_eq!(
            SessionType::from_environment(false, false, None),
            SessionType::Unknown
        );
    }
}
