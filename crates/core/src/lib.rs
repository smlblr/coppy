//! Linuxxy core — the providing layer: the history store, search and the D-Bus contracts
//! the GTK app and the GNOME Shell bridge consume (CONSTITUTION §7).

/// The core crate's public version, shared with the app through `[workspace.package]`
/// so `App1.Version` and the binary always report the same string (API-CONTRACT.md).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
