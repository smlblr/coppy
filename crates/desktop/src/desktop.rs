//! Which desktop backend the app runs (ADR-024, ADR-025, C-085): chosen once at start.

use std::time::Duration;

/// The backend for this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Gnome,
    Kde {
        plasma_major: u32,
    },
    /// PROJECT-PLAN §15 item 23: nothing is captured.
    Unsupported(UnsupportedReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedReason {
    NotWayland,
    PlasmaTooOld { major: u32 },
    NoKdeBackend,
    OtherDesktop,
}

impl std::fmt::Display for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Desktop::Gnome => write!(f, "GNOME"),
            Desktop::Kde { plasma_major } => write!(f, "KDE Plasma {plasma_major} (Wayland)"),
            Desktop::Unsupported(UnsupportedReason::NotWayland) => {
                write!(f, "unsupported (not Wayland)")
            }
            Desktop::Unsupported(UnsupportedReason::PlasmaTooOld { major }) => {
                write!(f, "unsupported (Plasma {major})")
            }
            Desktop::Unsupported(UnsupportedReason::NoKdeBackend) => {
                write!(f, "unsupported (no KDE backend)")
            }
            Desktop::Unsupported(UnsupportedReason::OtherDesktop) => {
                write!(f, "unsupported (other desktop)")
            }
        }
    }
}

/// `XDG_CURRENT_DESKTOP` is a colon-separated list (`ubuntu:GNOME`).
pub fn is_gnome(current_desktop: &str) -> bool {
    has_part(current_desktop, "gnome")
}

pub fn is_kde(current_desktop: &str) -> bool {
    has_part(current_desktop, "kde")
}

fn has_part(current_desktop: &str, name: &str) -> bool {
    current_desktop
        .split(':')
        .any(|part| part.eq_ignore_ascii_case(name))
}

/// The session as the environment and the Plasma probe describe it.
#[derive(Debug, Clone, Copy)]
pub struct Session<'a> {
    pub current_desktop: &'a str,
    pub session_type: &'a str,
    pub wayland_display: bool,
    /// `None` when no probe answered.
    pub plasma_major: Option<u32>,
    pub kde_built: bool,
}

fn is_wayland(session: &Session<'_>) -> bool {
    session.wayland_display && !session.session_type.eq_ignore_ascii_case("x11")
}

pub fn detect_from(session: &Session<'_>) -> Desktop {
    if is_gnome(session.current_desktop) {
        return Desktop::Gnome;
    }
    if !is_kde(session.current_desktop) {
        return Desktop::Unsupported(UnsupportedReason::OtherDesktop);
    }
    if !is_wayland(session) {
        return Desktop::Unsupported(UnsupportedReason::NotWayland);
    }
    match session.plasma_major {
        None => Desktop::Unsupported(UnsupportedReason::OtherDesktop),
        Some(major) if major < 6 => Desktop::Unsupported(UnsupportedReason::PlasmaTooOld { major }),
        Some(_) if !session.kde_built => Desktop::Unsupported(UnsupportedReason::NoKdeBackend),
        Some(major) => Desktop::Kde {
            plasma_major: major,
        },
    }
}

/// A probe that never answers must not hold start-up (measured 9–18 ms in headless KWin).
const KWIN_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// `KWin version: 6.6.7` in `org.kde.KWin.supportInformation`.
pub fn kwin_major(support_information: &str) -> Option<u32> {
    support_information
        .lines()
        .find_map(|line| line.trim().strip_prefix("KWin version:"))
        .and_then(|version| version.trim().split('.').next()?.parse().ok())
}

/// `KDE_SESSION_VERSION` as `startplasma-wayland` sets it; anything unparsable falls to the probe.
fn session_version_major(value: Option<&str>) -> Option<u32> {
    value?.trim().parse().ok()
}

/// `startplasma-wayland` sets `KDE_SESSION_VERSION`; a bare KWin answers on the bus instead.
async fn plasma_major(bus: &zbus::Connection) -> Option<u32> {
    let version = std::env::var("KDE_SESSION_VERSION").ok();
    if let Some(major) = session_version_major(version.as_deref()) {
        return Some(major);
    }
    let call = async {
        let reply = bus
            .call_method(
                Some("org.kde.KWin"),
                "/KWin",
                Some("org.kde.KWin"),
                "supportInformation",
                &(),
            )
            .await
            .ok()?;
        let text: String = reply.body().deserialize().ok()?;
        kwin_major(&text)
    };
    futures_lite::future::or(call, async {
        async_io::Timer::after(KWIN_PROBE_TIMEOUT).await;
        None
    })
    .await
}

/// Reads the real session; probes KWin only for a KDE Wayland session.
pub async fn detect(bus: &zbus::Connection) -> Desktop {
    let current_desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let mut session = Session {
        current_desktop: &current_desktop,
        session_type: &session_type,
        wayland_display: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        plasma_major: None,
        kde_built: cfg!(feature = "kde"),
    };
    if is_kde(&current_desktop) && is_wayland(&session) {
        session.plasma_major = plasma_major(bus).await;
    }
    detect_from(&session)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect_with(
        desktop: &str,
        kind: &str,
        display: bool,
        major: Option<u32>,
        kde_built: bool,
    ) -> Desktop {
        detect_from(&Session {
            current_desktop: desktop,
            session_type: kind,
            wayland_display: display,
            plasma_major: major,
            kde_built,
        })
    }

    fn session(desktop: &str, kind: &str, major: Option<u32>, kde_built: bool) -> Desktop {
        detect_with(desktop, kind, kind == "wayland", major, kde_built)
    }

    #[test]
    fn a_unit_without_session_type_but_with_a_wayland_display_is_wayland() {
        assert_eq!(
            detect_with("KDE", "", true, Some(6), true),
            Desktop::Kde { plasma_major: 6 }
        );
    }

    #[test]
    fn wayland_without_a_display_socket_is_not_wayland() {
        assert_eq!(
            detect_with("KDE", "wayland", false, Some(6), true),
            Desktop::Unsupported(UnsupportedReason::NotWayland)
        );
    }

    #[test]
    fn a_desktop_listing_kde_and_gnome_is_gnome() {
        assert_eq!(
            session("KDE:GNOME", "wayland", Some(6), true),
            Desktop::Gnome
        );
    }

    #[test]
    fn kde_session_version_parses_or_falls_to_the_probe() {
        assert_eq!(session_version_major(Some("6")), Some(6));
        assert_eq!(session_version_major(Some(" 5\n")), Some(5));
        assert_eq!(session_version_major(Some("six")), None);
        assert_eq!(session_version_major(Some("")), None);
        assert_eq!(session_version_major(None), None);
    }

    #[test]
    fn gnome_on_wayland_is_gnome() {
        assert_eq!(
            session("ubuntu:GNOME", "wayland", None, true),
            Desktop::Gnome
        );
    }

    #[test]
    fn plasma_6_on_wayland_is_kde() {
        assert_eq!(
            session("KDE", "wayland", Some(6), true),
            Desktop::Kde { plasma_major: 6 }
        );
    }

    #[test]
    fn kde_on_x11_is_not_wayland() {
        assert_eq!(
            session("KDE", "x11", Some(6), true),
            Desktop::Unsupported(UnsupportedReason::NotWayland)
        );
    }

    #[test]
    fn plasma_5_is_too_old() {
        assert_eq!(
            session("KDE", "wayland", Some(5), true),
            Desktop::Unsupported(UnsupportedReason::PlasmaTooOld { major: 5 })
        );
    }

    #[test]
    fn kde_without_a_probe_answer_is_another_desktop() {
        assert_eq!(
            session("KDE", "wayland", None, true),
            Desktop::Unsupported(UnsupportedReason::OtherDesktop)
        );
    }

    #[test]
    fn kde_without_the_feature_has_no_backend() {
        assert_eq!(
            session("KDE", "wayland", Some(6), false),
            Desktop::Unsupported(UnsupportedReason::NoKdeBackend)
        );
    }

    #[test]
    fn xfce_is_another_desktop() {
        assert_eq!(
            session("XFCE", "wayland", None, true),
            Desktop::Unsupported(UnsupportedReason::OtherDesktop)
        );
    }

    #[test]
    fn kwin_version_line_gives_the_major() {
        let text = "KWin Support Information:\n\nVersion\n=======\nKWin version: 6.6.7\nQt Version: 6.10.2\n";
        assert_eq!(kwin_major(text), Some(6));
        assert_eq!(kwin_major("KWin version: 5.27.11"), Some(5));
        assert_eq!(kwin_major("no version here"), None);
    }
}
