//! Linuxxy core — the providing layer: the history store, search and the D-Bus contracts
//! the GTK app and the GNOME Shell bridge consume (CONSTITUTION §7).

/// The core crate's public version, shared with the app through `[workspace.package]`
/// so `App1.Version` and the binary always report the same string (API-CONTRACT.md).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod app1;
pub mod capture;
pub mod clock;
pub mod content;
pub mod error;
pub mod ocr;
pub mod order;
pub mod richtext;
pub mod rules;
pub mod search;
pub mod select;
pub mod store;
pub mod title;

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_is_not_empty() {
        assert!(!VERSION.is_empty());
    }
}
