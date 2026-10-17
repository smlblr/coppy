//! Boundary checks for every value the GNOME bridge sends (the M1 carried item, extended to the
//! popup members; TASK-2.2.3 — PHASE-2.2-PLAN §4 → Boundary checks).
//!
//! A violating event is dropped, never repaired: the bridge is trusted only as far as its caller
//! check goes, and an impostor that wins the name must not be able to smuggle values in. Logging
//! carries the field and the offending length or count only — never the value itself, which could
//! be crafted to forge log lines.

use tracing;

pub const MAX_ID_BYTES: usize = 255;
pub const MAX_MIME_TYPES: usize = 32;
pub const MAX_COORD: i32 = 32_767;

/// Why a bridge value was rejected. `detail` is the length or count when that is what failed, and
/// `None` for a character or range failure — nothing more may be logged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Violation {
    pub field: &'static str,
    pub detail: Option<usize>,
}

impl Violation {
    pub fn length(field: &'static str, len: usize) -> Self {
        Self {
            field,
            detail: Some(len),
        }
    }

    pub fn count(field: &'static str, count: usize) -> Self {
        Self {
            field,
            detail: Some(count),
        }
    }

    pub fn character(field: &'static str) -> Self {
        Self {
            field,
            detail: None,
        }
    }

    pub fn range(field: &'static str) -> Self {
        Self {
            field,
            detail: None,
        }
    }
}

/// The one log line a rejected value gets: the event, the field, and the length or count — never
/// any part of the value.
pub fn warn_rejected(event: &'static str, violation: Violation) {
    tracing::warn!(
        event,
        field = violation.field,
        detail = violation.detail,
        "bridge value rejected"
    );
}

/// An app id, WM class or MIME name: at most 255 bytes of printable ASCII (`0x20..=0x7E`).
/// Empty is allowed for app ids and WM classes — the contract says they may be `""`.
pub fn check_id(field: &'static str, value: &str) -> Result<(), Violation> {
    if value.len() > MAX_ID_BYTES {
        return Err(Violation::length(field, value.len()));
    }
    if !value.bytes().all(|byte| (0x20..=0x7E).contains(&byte)) {
        return Err(Violation::character(field));
    }
    Ok(())
}

/// A `SelectionChanged` offer: at most 32 MIME names, each a valid id. Over the cap the event is
/// dropped whole — truncation could cut off `x-kde-passwordManagerHint` and turn a secret into a
/// stored copy (§2.3); the cap is beside the core's `MAX_CAPTURE_TYPES`, which bounds reads only.
pub fn check_mime_types(mime_types: &[String]) -> Result<(), Violation> {
    if mime_types.len() > MAX_MIME_TYPES {
        return Err(Violation::count("mime_types", mime_types.len()));
    }
    for mime_type in mime_types {
        check_id("mime_type", mime_type)?;
    }
    Ok(())
}

/// A pointer or anchor coordinate within ±32,767 (`i16` logical coordinates; the stage's own
/// limit is far beyond any real monitor layout).
pub fn check_coord(field: &'static str, value: i32) -> Result<(), Violation> {
    if (-MAX_COORD..=MAX_COORD).contains(&value) {
        Ok(())
    } else {
        Err(Violation::range(field))
    }
}

/// A fraction: finite and within 0..=1 (the contract's `rel_x`/`rel_y` and `PopupMoved`).
pub fn check_rel(field: &'static str, value: f64) -> Result<(), Violation> {
    if value.is_finite() && (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(Violation::range(field))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn ids_accept_255_bytes_and_reject_256() {
        assert!(check_id("app_id", &"a".repeat(255)).is_ok());
        let too_long = check_id("app_id", &"a".repeat(256)).unwrap_err();
        assert_eq!(too_long, Violation::length("app_id", 256));
    }

    #[test]
    fn ids_reject_non_printable_ascii_and_non_ascii() {
        for bad in ["\u{7f}", "\n", "\t", "é", "app\u{0}id"] {
            assert!(
                check_id("wm_class", bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        assert!(check_id("app_id", "").is_ok(), "empty ids are allowed");
        assert!(check_id("app_id", "org.gnome.TextEditor").is_ok());
    }

    #[test]
    fn mime_lists_accept_32_names_and_reject_33_or_a_bad_name() {
        let ok: Vec<String> = (0..32).map(|i| format!("type/{i}")).collect();
        assert!(check_mime_types(&ok).is_ok());

        let too_many: Vec<String> = (0..33).map(|i| format!("type/{i}")).collect();
        assert_eq!(
            check_mime_types(&too_many).unwrap_err(),
            Violation::count("mime_types", 33)
        );

        let bad_name = vec!["text/plain".to_string(), "bad\u{7f}".to_string()];
        assert_eq!(
            check_mime_types(&bad_name).unwrap_err(),
            Violation::character("mime_type")
        );
    }

    #[test]
    fn coordinates_accept_the_i16_edges_and_reject_beyond() {
        assert!(check_coord("pointer_x", 32_767).is_ok());
        assert!(check_coord("pointer_x", -32_767).is_ok());
        assert!(check_coord("pointer_x", 0).is_ok());
        assert_eq!(
            check_coord("pointer_x", 32_768).unwrap_err(),
            Violation::range("pointer_x")
        );
        assert_eq!(
            check_coord("pointer_y", -32_768).unwrap_err(),
            Violation::range("pointer_y")
        );
    }

    #[test]
    fn fractions_accept_the_closed_unit_interval_and_reject_everything_else() {
        assert!(check_rel("rel_x", 0.0).is_ok());
        assert!(check_rel("rel_x", 1.0).is_ok());
        assert!(check_rel("rel_x", 0.5).is_ok());
        for bad in [-0.0001, 1.0001, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(check_rel("rel_y", bad).is_err(), "{bad} must be rejected");
        }
    }
}
