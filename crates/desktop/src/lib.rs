//! Coppy desktop — the consuming layer's desktop backend: the bridge health check that connects
//! the GTK app to the GNOME Shell bridge extension, the popup side of the desktop contract
//! (TASK-0.3.1, TASK-2.2.3; CONSTITUTION §14, PROJECT-PLAN §2.4). The core never depends on this
//! crate (PHASE-0.3-PLAN §4); the KDE backend joins it in M5.

pub mod boundary;
pub mod desktop;
pub mod gnome;
#[cfg(feature = "kde")]
pub mod kde;
pub mod placement;
pub mod popup;
pub mod store_worker;

use std::fmt;

/// The bridge contract major version the app speaks (PROJECT-PLAN §2.4: `ProtocolVersion` is
/// "1 for v1.0").
#[cfg(not(feature = "protocol-skew-test"))]
pub const PROTOCOL_CURRENT: u32 = 1;
/// The upgrade-skew build (TASK-4.4.3): a package that speaks protocol 2 and still accepts 1, so a
/// protocol-1 extension left loaded by a running session is the N−1 case. Test-only, never shipped.
#[cfg(feature = "protocol-skew-test")]
pub const PROTOCOL_CURRENT: u32 = 2;

/// What the app knows about its desktop backend's bridge. M3's banners read this state
/// (PROJECT-PLAN §15 items 1–4); it never carries clipboard data (§16.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeState {
    /// The extension serves the accepted protocol set and reports its shell version.
    Ok {
        protocol: u32,
        shell_version: String,
    },
    /// The extension speaks a protocol outside the accepted set — §15 item 4's
    /// "Log out to finish the update".
    Incompatible { protocol: u32 },
    /// No usable bridge. M3 splits this into §15 items 1–3 without renaming `Ok`/`Incompatible`
    /// (PHASE-0.3-PLAN §4).
    Missing,
}

/// Why the probe concluded [`BridgeState::Missing`]. It lives beside the state, not inside it, so
/// M0's three states stay exactly as PHASE-0.3-PLAN §4 settles them; M3 splits `Missing` along
/// PROJECT-PLAN §15 items 1–3 by growing this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingReason {
    /// `GnomeBridge1`'s name has no owner: the extension is not running.
    NoOwner,
    /// The name is owned, but not by GNOME Shell's own connection — anyone can claim it while the
    /// shell is locked (Phase-0.2 carry-over, TASK-0.3.1).
    NonShellOwner,
    /// The owner answered, but reading `ProtocolVersion`/`ShellVersion` failed (the extension went
    /// away mid-probe).
    ReadFailed,
    /// §15 item 1: the shell does not know the UUID and no extension directory exists.
    NotInstalled,
    /// §15 item 2: installed in this session — GNOME loads extensions only at login.
    NeedsLogout,
    /// §15 item 3: loaded, but disabled.
    Disabled,
    /// §15 item 22: installed but this shell will not run it (`OUT_OF_DATE`).
    OutOfDate,
    /// §15 item 22: the extension stopped with an error (`ERROR`).
    Error,
}

/// Whether the app accepts a bridge protocol version (PROJECT-PLAN §2.4: "the app must speak the
/// current contract version and the one before it").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolCompatibility {
    Accepted,
    Incompatible,
}

/// Accept `PROTOCOL_CURRENT` and the one before it. v1 accepts only 1: no interface ever shipped
/// with protocol 0, so the lower bound clamps at 1 (`saturating_sub` keeps the expression total
/// even at `PROTOCOL_CURRENT` = 0).
pub fn classify(protocol: u32) -> ProtocolCompatibility {
    let accepted =
        (PROTOCOL_CURRENT.saturating_sub(1).max(1)..=PROTOCOL_CURRENT).contains(&protocol);
    if accepted {
        ProtocolCompatibility::Accepted
    } else {
        ProtocolCompatibility::Incompatible
    }
}

/// One probe result: the state, plus the reason when it is [`BridgeState::Missing`], so the app
/// logs `bridge state: Missing (name held by a non-Shell owner)` exactly (TASK-0.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub state: BridgeState,
    pub reason: Option<MissingReason>,
    pub unique_name: Option<zbus::names::UniqueName<'static>>,
}

impl Probe {
    /// A [`BridgeState::Missing`] result with its reason.
    pub fn missing(reason: MissingReason) -> Self {
        Self {
            state: BridgeState::Missing,
            reason: Some(reason),
            unique_name: None,
        }
    }
}

impl fmt::Display for MissingReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MissingReason::NoOwner => f.write_str("no owner"),
            MissingReason::NonShellOwner => f.write_str("name held by a non-Shell owner"),
            MissingReason::ReadFailed => f.write_str("property read failed"),
            MissingReason::NotInstalled => f.write_str("extension not installed"),
            MissingReason::NeedsLogout => f.write_str("extension needs a logout"),
            MissingReason::Disabled => f.write_str("extension disabled"),
            MissingReason::OutOfDate => f.write_str("extension out of date"),
            MissingReason::Error => f.write_str("extension error"),
        }
    }
}

impl fmt::Display for Probe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.state, self.reason) {
            (
                BridgeState::Ok {
                    protocol,
                    shell_version,
                },
                _,
            ) => {
                write!(f, "Ok protocol={protocol} shell={shell_version}")
            }
            (BridgeState::Incompatible { protocol }, _) => {
                write!(f, "Incompatible protocol={protocol}")
            }
            // NoOwner is the plain `Missing` of TASK-0.3.1's log-line list; the parenthetical
            // states only what the user can act on.
            (BridgeState::Missing, None | Some(MissingReason::NoOwner)) => f.write_str("Missing"),
            (BridgeState::Missing, Some(reason)) => write!(f, "Missing ({reason})"),
        }
    }
}
