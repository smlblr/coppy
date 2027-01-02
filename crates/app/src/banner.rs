//! §15's banner model (TASK-3.1.5): one banner at a time, ranked by SCR-01's table order
//! (1, 2, 3, 22, 23, 26, 4, 24, 10, 11, paused — C-038, C-086, C-103), not by the §15 row number. Pure: no GTK, no
//! gettext; Phase-3.2 resolves the copy from the condition.
// Until Phase-3.2 draws it, only these tests read the model.
#![allow(dead_code)]

use std::path::PathBuf;

use coppy_desktop::{BridgeState, Probe};

use crate::application::PauseKind;

/// What the bridge means to the user, from the probe and the session (§15 items 1–4, 22).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeView {
    Ok,
    NotInstalled,
    NeedsLogout,
    Disabled,
    OutOfDate,
    Error,
    ProtocolSkew {
        protocol: u32,
    },
    /// Between states (no owner, a squatter, a read failure): no banner.
    Transient,
    NotGnome,
    /// Neither GNOME nor KDE Plasma 6 on Wayland (§15 item 23, C-085): set at start, never by a probe.
    Unsupported,
    /// KDE: the clipboard connection is gone; it is retried (§15 item 26).
    KdeCaptureLost,
    /// KDE: Coppy's script does not run in KWin, so there is no shortcut (§15 item 24).
    KdeScriptMissing,
}

pub fn bridge_view(probe: &Probe, is_gnome: bool) -> BridgeView {
    bridge_view_with(probe, is_gnome, coppy_desktop::PROTOCOL_CURRENT)
}

/// `bridge_view` for an app that speaks `current`: the test pins the N−1 case (protocol 1 under 2)
/// that only the upgrade-skew build reaches.
fn bridge_view_with(probe: &Probe, is_gnome: bool, current: u32) -> BridgeView {
    if !is_gnome {
        return BridgeView::NotGnome;
    }
    match &probe.state {
        // An accepted N−1 extension (a running session after an upgrade, §15 item 4): capture
        // keeps running, the banner asks for the logout that loads the new extension.
        BridgeState::Ok { protocol, .. } if *protocol < current => BridgeView::ProtocolSkew {
            protocol: *protocol,
        },
        BridgeState::Ok { .. } => BridgeView::Ok,
        BridgeState::Incompatible { protocol } => BridgeView::ProtocolSkew {
            protocol: *protocol,
        },
        BridgeState::Missing => match probe.reason {
            Some(coppy_desktop::MissingReason::NotInstalled) => BridgeView::NotInstalled,
            Some(coppy_desktop::MissingReason::NeedsLogout) => BridgeView::NeedsLogout,
            Some(coppy_desktop::MissingReason::Disabled) => BridgeView::Disabled,
            Some(coppy_desktop::MissingReason::OutOfDate) => BridgeView::OutOfDate,
            Some(coppy_desktop::MissingReason::Error) => BridgeView::Error,
            _ => BridgeView::Transient,
        },
    }
}

/// The one condition the popup shows (§15 items 1–4, 10, 11, 22–24, 26 + the paused capture).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    NotInstalled,
    NeedsLogout,
    Disabled,
    CannotRun { out_of_date: bool },
    ProtocolSkew,
    UnsupportedDesktop,
    KdeCaptureLost,
    KdeScriptMissing,
    CannotSave(PauseKind),
    SetAside(PathBuf),
    CapturePaused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerButton {
    LogOut,
    Enable,
    DeleteSetAside,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    pub condition: Condition,
    pub button: Option<BannerButton>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerInputs {
    pub bridge: BridgeView,
    pub capture_pause: Option<PauseKind>,
    pub set_aside: Option<PathBuf>,
    pub ignore_events: bool,
}

/// Every condition that holds, in SCR-01's table order; the first one is the banner.
fn ranked(inputs: &BannerInputs) -> Vec<Condition> {
    let mut conditions = Vec::new();
    match &inputs.bridge {
        BridgeView::NotInstalled => conditions.push(Condition::NotInstalled),
        BridgeView::NeedsLogout => conditions.push(Condition::NeedsLogout),
        BridgeView::Disabled => conditions.push(Condition::Disabled),
        BridgeView::OutOfDate => conditions.push(Condition::CannotRun { out_of_date: true }),
        BridgeView::Error => conditions.push(Condition::CannotRun { out_of_date: false }),
        BridgeView::ProtocolSkew { .. } => conditions.push(Condition::ProtocolSkew),
        BridgeView::Unsupported => conditions.push(Condition::UnsupportedDesktop),
        BridgeView::KdeCaptureLost => conditions.push(Condition::KdeCaptureLost),
        BridgeView::KdeScriptMissing => conditions.push(Condition::KdeScriptMissing),
        BridgeView::Ok | BridgeView::Transient | BridgeView::NotGnome => {}
    }
    if let Some(pause) = inputs.capture_pause {
        // Both kinds are one condition (§15 item 10); the kind picks the copy (C-041).
        conditions.push(Condition::CannotSave(pause));
    }
    if let Some(path) = &inputs.set_aside {
        conditions.push(Condition::SetAside(path.clone()));
    }
    if inputs.ignore_events {
        conditions.push(Condition::CapturePaused);
    }
    conditions
}

/// The user-facing text for a condition (SCR-01 → Banner, after C-038/C-041). `%s` is the
/// set-aside path, substituted after translation so a translator can move it.
pub fn copy(condition: &Condition) -> String {
    use gettextrs::gettext;
    match condition {
        Condition::NotInstalled => gettext(
            "Clipboard capture is off — the Coppy GNOME extension is not installed. Reinstall it with: sudo apt install --reinstall coppy",
        ),
        Condition::NeedsLogout => gettext("Log out and back in once to finish setup"),
        Condition::Disabled => {
            gettext("Clipboard capture is off — the Coppy GNOME extension is turned off")
        }
        Condition::CannotRun { out_of_date: true } => gettext(
            "Clipboard capture is off — the Coppy GNOME extension doesn't support this GNOME version",
        ),
        Condition::CannotRun { out_of_date: false } => gettext(
            "Clipboard capture is off — the Coppy GNOME extension stopped with an error",
        ),
        Condition::ProtocolSkew => gettext("Log out to finish the update"),
        Condition::UnsupportedDesktop => gettext(
            "Clipboard capture is off — Coppy needs GNOME or KDE Plasma 6 on Wayland",
        ),
        Condition::KdeCaptureLost => gettext(
            "Clipboard capture is off — Coppy can't reach the KDE clipboard. It keeps trying.",
        ),
        Condition::KdeScriptMissing => gettext(
            "The Coppy shortcut is unavailable, and copies from ignored apps are recorded — KWin did not load Coppy's script",
        ),
        Condition::CannotSave(crate::application::PauseKind::DiskFull) => {
            gettext("History can't be saved — disk full")
        }
        Condition::CannotSave(crate::application::PauseKind::WriteFailed) => {
            gettext("History can't be saved — the history file can't be written")
        }
        Condition::SetAside(path) => gettext(
            "History was damaged, so a new one was started. The earlier history is still kept in %s",
        )
        .replace("%s", &path.display().to_string()),
        Condition::CapturePaused => gettext("Capture is paused"),
    }
}

pub fn banner_for(inputs: &BannerInputs) -> Option<Banner> {
    let condition = ranked(inputs).into_iter().next()?;
    let button = match condition {
        Condition::NeedsLogout | Condition::ProtocolSkew => Some(BannerButton::LogOut),
        Condition::Disabled => Some(BannerButton::Enable),
        Condition::SetAside(_) => Some(BannerButton::DeleteSetAside),
        _ => None,
    };
    Some(Banner { condition, button })
}

/// §15 items 1 and 22's "panel icon disabled" (§13 item 9): the bridge cannot capture, or the
/// user paused it.
pub fn capture_off(inputs: &BannerInputs) -> bool {
    matches!(
        inputs.bridge,
        BridgeView::NotInstalled
            | BridgeView::NeedsLogout
            | BridgeView::Disabled
            | BridgeView::OutOfDate
            | BridgeView::Error
            | BridgeView::Unsupported
            | BridgeView::KdeCaptureLost
    ) || inputs.ignore_events
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn inputs(condition: &Condition) -> BannerInputs {
        let mut inputs = BannerInputs {
            bridge: BridgeView::Ok,
            capture_pause: None,
            set_aside: None,
            ignore_events: false,
        };
        match condition {
            Condition::NotInstalled => inputs.bridge = BridgeView::NotInstalled,
            Condition::NeedsLogout => inputs.bridge = BridgeView::NeedsLogout,
            Condition::Disabled => inputs.bridge = BridgeView::Disabled,
            Condition::CannotRun { out_of_date } => {
                inputs.bridge = if *out_of_date {
                    BridgeView::OutOfDate
                } else {
                    BridgeView::Error
                }
            }
            Condition::ProtocolSkew => inputs.bridge = BridgeView::ProtocolSkew { protocol: 9 },
            Condition::UnsupportedDesktop => inputs.bridge = BridgeView::Unsupported,
            Condition::KdeCaptureLost => inputs.bridge = BridgeView::KdeCaptureLost,
            Condition::KdeScriptMissing => inputs.bridge = BridgeView::KdeScriptMissing,
            Condition::CannotSave(kind) => inputs.capture_pause = Some(*kind),
            Condition::SetAside(path) => inputs.set_aside = Some(path.clone()),
            Condition::CapturePaused => inputs.ignore_events = true,
        }
        inputs
    }

    fn conditions() -> Vec<Condition> {
        vec![
            Condition::NotInstalled,
            Condition::NeedsLogout,
            Condition::Disabled,
            Condition::CannotRun { out_of_date: true },
            Condition::CannotRun { out_of_date: false },
            Condition::KdeCaptureLost,
            Condition::ProtocolSkew,
            Condition::KdeScriptMissing,
            Condition::CannotSave(PauseKind::DiskFull),
            Condition::SetAside(PathBuf::from("/tmp/history.corrupt-1.sqlite3")),
            Condition::CapturePaused,
        ]
    }

    /// One `BridgeView` holds one bridge condition, so two of them never meet in one input.
    fn from_the_bridge(condition: &Condition) -> bool {
        inputs(condition).bridge != BridgeView::Ok
    }

    #[test]
    fn every_pair_resolves_to_the_higher_one_in_scrs_order() {
        let all = conditions();
        let mut pairs = 0;
        for (higher, high) in all.iter().enumerate() {
            for low in all.iter().skip(higher + 1) {
                if from_the_bridge(high) && from_the_bridge(low) {
                    continue;
                }
                pairs += 1;
                let mut combined = inputs(high);
                let other = inputs(low);
                if other.capture_pause.is_some() {
                    combined.capture_pause = other.capture_pause;
                }
                if other.set_aside.is_some() {
                    combined.set_aside = other.set_aside;
                }
                combined.ignore_events |= other.ignore_events;
                let banner = banner_for(&combined).unwrap();
                assert_eq!(&banner.condition, high, "{high:?} must beat {low:?}");
            }
        }
        // Eight bridge conditions against three others, and the three others among themselves.
        assert_eq!(pairs, 8 * 3 + 3);
    }

    #[test]
    fn bridge_view_maps_every_probe_and_reason() {
        use coppy_desktop::MissingReason;
        let missing = |reason| bridge_view(&Probe::missing(reason), true);
        assert_eq!(
            missing(MissingReason::NotInstalled),
            BridgeView::NotInstalled
        );
        assert_eq!(missing(MissingReason::NeedsLogout), BridgeView::NeedsLogout);
        assert_eq!(missing(MissingReason::Disabled), BridgeView::Disabled);
        assert_eq!(missing(MissingReason::OutOfDate), BridgeView::OutOfDate);
        assert_eq!(missing(MissingReason::Error), BridgeView::Error);
        for transient in [
            MissingReason::NoOwner,
            MissingReason::NonShellOwner,
            MissingReason::ReadFailed,
        ] {
            assert_eq!(missing(transient), BridgeView::Transient, "{transient:?}");
        }
        let ok = Probe {
            state: BridgeState::Ok {
                protocol: 1,
                shell_version: "50.1".to_string(),
            },
            reason: None,
            unique_name: None,
        };
        assert_eq!(bridge_view_with(&ok, true, 1), BridgeView::Ok);
        // The real N−1 case: the app speaks 2, the loaded extension 1 (accepted by `classify`).
        let older = Probe {
            state: BridgeState::Ok {
                protocol: 1,
                shell_version: "50.1".to_string(),
            },
            reason: None,
            unique_name: None,
        };
        assert_eq!(
            bridge_view_with(&older, true, 2),
            BridgeView::ProtocolSkew { protocol: 1 }
        );
        assert_eq!(bridge_view_with(&older, true, 1), BridgeView::Ok);
        let skew = Probe {
            state: BridgeState::Incompatible { protocol: 9 },
            reason: None,
            unique_name: None,
        };
        assert_eq!(
            bridge_view(&skew, true),
            BridgeView::ProtocolSkew { protocol: 9 }
        );
        // Outside GNOME no probe result means anything.
        assert_eq!(
            bridge_view(&Probe::missing(MissingReason::Disabled), false),
            BridgeView::NotGnome
        );
        assert_eq!(bridge_view(&ok, false), BridgeView::NotGnome);
    }

    #[test]
    fn buttons_follow_the_condition() {
        let button = |condition: &Condition| banner_for(&inputs(condition)).unwrap().button;
        assert_eq!(button(&Condition::NeedsLogout), Some(BannerButton::LogOut));
        assert_eq!(button(&Condition::ProtocolSkew), Some(BannerButton::LogOut));
        assert_eq!(button(&Condition::Disabled), Some(BannerButton::Enable));
        assert_eq!(
            button(&Condition::SetAside(PathBuf::from("/x"))),
            Some(BannerButton::DeleteSetAside)
        );
        assert_eq!(button(&Condition::NotInstalled), None);
        assert_eq!(button(&Condition::CapturePaused), None);
        assert_eq!(button(&Condition::KdeCaptureLost), None);
        assert_eq!(button(&Condition::KdeScriptMissing), None);
        assert_eq!(button(&Condition::CannotRun { out_of_date: true }), None);
        assert_eq!(button(&Condition::CannotRun { out_of_date: false }), None);
        assert_eq!(button(&Condition::CannotSave(PauseKind::DiskFull)), None);
    }

    #[test]
    fn transient_states_and_a_healthy_bridge_show_nothing() {
        for bridge in [BridgeView::Ok, BridgeView::Transient, BridgeView::NotGnome] {
            let inputs = BannerInputs {
                bridge,
                capture_pause: None,
                set_aside: None,
                ignore_events: false,
            };
            assert_eq!(banner_for(&inputs), None);
        }
        // CannotSave carries the kind, but both kinds rank as one condition (§15 item 10).
        assert_eq!(
            banner_for(&inputs(&Condition::CannotSave(PauseKind::WriteFailed)))
                .unwrap()
                .condition,
            Condition::CannotSave(PauseKind::WriteFailed)
        );
    }

    #[test]
    fn capture_off_is_true_only_for_the_bridge_conditions_and_pause() {
        for condition in [
            Condition::NotInstalled,
            Condition::NeedsLogout,
            Condition::Disabled,
            Condition::CannotRun { out_of_date: true },
            Condition::CannotRun { out_of_date: false },
            Condition::UnsupportedDesktop,
            Condition::KdeCaptureLost,
        ] {
            assert!(capture_off(&inputs(&condition)), "{condition:?}");
        }
        for condition in [
            Condition::ProtocolSkew,
            Condition::KdeScriptMissing,
            Condition::CannotSave(PauseKind::DiskFull),
            Condition::SetAside(PathBuf::from("/x")),
        ] {
            assert!(!capture_off(&inputs(&condition)), "{condition:?}");
        }
        assert!(capture_off(&inputs(&Condition::CapturePaused)));
    }

    #[test]
    fn an_unsupported_desktop_outranks_the_capture_and_pause_rows() {
        let inputs = BannerInputs {
            bridge: BridgeView::Unsupported,
            capture_pause: Some(PauseKind::DiskFull),
            set_aside: None,
            ignore_events: true,
        };
        assert_eq!(
            banner_for(&inputs),
            Some(Banner {
                condition: Condition::UnsupportedDesktop,
                button: None,
            })
        );
        assert_eq!(
            ranked(&inputs),
            vec![
                Condition::UnsupportedDesktop,
                Condition::CannotSave(PauseKind::DiskFull),
                Condition::CapturePaused,
            ]
        );
    }
}
