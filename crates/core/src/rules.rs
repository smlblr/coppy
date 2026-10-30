//! §5.1's decision half as pure functions: the PRIMARY guard and steps 1, 2, 3, 5 and 6, each
//! returning a decision with its reason (TASK-1.2.1; PROJECT-PLAN §5.1, §5.13 D5/D6).
//! No byte is read, no setting written and no clock consulted here — `capture` runs these around
//! the reads in §5.1's exact order.

use std::borrow::Cow;

use regex::{Regex, RegexBuilder};

use crate::content::{
    ChosenType, Content, Group, HTML, RTF_NAMES, SECRET_HINT, TEXT_PLAIN_STORED, choose_types,
};
use crate::richtext::{html_to_text, rtf_to_text};

/// Which selection a change happened on (PROJECT-PLAN §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Clipboard,
    Primary,
}

/// The fields of `GnomeBridge1.SelectionChanged`, desktop-neutral (PHASE-1.2-PLAN §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionEvent {
    pub serial: u64,
    pub selection: Selection,
    pub mime_types: Vec<String>,
    pub app_id: String,
    pub wm_class: String,
    pub from_coppy: bool,
}

/// The capture-relevant settings as a snapshot the app fills from GSettings — the core never
/// reads GSettings (MILESTONE-1-PLAN §4). `image_label` is the app's translated word "Image"
/// (the core has no gettext); `show_special_symbols` is read by `title`.
#[derive(Debug, Clone)]
pub struct CaptureSettings {
    pub ignore_events: bool,
    pub ignore_only_next_event: bool,
    pub ignored_types: Vec<String>,
    pub enabled_types: Vec<Group>,
    pub ignored_apps: Vec<String>,
    pub ignore_all_apps_except_listed: bool,
    pub ignore_regexp: IgnoreRegexps,
    pub show_special_symbols: bool,
    pub image_label: String,
}

/// Why a copy was dropped, named so tests can assert *why* and logs can say it without contents
/// (PHASE-1.2-PLAN §2). `Paused` here is the user's "ignore events"; a *write* failure is
/// `CaptureOutcome::Paused` in `capture` — the two names deliberately differ (TASK-1.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NotClipboard,
    Paused,
    SecretMarker,
    IgnoredType,
    NothingWanted,
    IgnoredApp,
    Empty,
    IgnoredByRegexp,
    NoContent,
}

/// What the app must write back to GSettings; the core never writes settings itself
/// (MILESTONE-1-PLAN §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEffect {
    ClearIgnoreFlags,
}

/// The ignore-regexps compiled once per settings snapshot — never per copy (TASK-1.2.1).
#[derive(Debug, Clone, Default)]
pub struct IgnoreRegexps {
    patterns: Vec<Regex>,
}

/// A pattern the `regex` crate refused; the Settings window shows these in M3 (§5.13 D5, D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidPattern {
    pub index: usize,
    pub pattern: String,
    pub error: String,
}

/// What `IgnoreRegexps::compile` had to skip, in the user's order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegexReport {
    pub invalid: Vec<InvalidPattern>,
}

/// A pattern longer than this (in characters) is reported invalid, and a compiled one may use at
/// most `PATTERN_SIZE_LIMIT` bytes: the Preferences window recompiles every pattern on the GTK
/// thread after each edit (DR-36).
pub const MAX_PATTERN_CHARS: usize = 1_000;
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

impl IgnoreRegexps {
    /// Compiles each pattern case-sensitively and unanchored; an invalid one is left out and
    /// recorded, and the patterns after it still compile and still apply (D5) — look-around and
    /// back-references fail here the same way (D6). Patterns are settings, so the report may
    /// carry them.
    pub fn compile(patterns: &[String]) -> (Self, RegexReport) {
        let mut compiled = Vec::new();
        let mut report = RegexReport::default();
        for (index, pattern) in patterns.iter().enumerate() {
            let result = if pattern.chars().count() > MAX_PATTERN_CHARS {
                Err(format!(
                    "the pattern is longer than {MAX_PATTERN_CHARS} characters"
                ))
            } else {
                RegexBuilder::new(pattern)
                    .size_limit(PATTERN_SIZE_LIMIT)
                    .dfa_size_limit(PATTERN_SIZE_LIMIT)
                    .build()
                    .map_err(|error| error.to_string())
            };
            match result {
                Ok(regex) => compiled.push(regex),
                Err(error) => report.invalid.push(InvalidPattern {
                    index,
                    pattern: pattern.clone(),
                    error,
                }),
            }
        }
        (Self { patterns: compiled }, report)
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.patterns.iter().any(|pattern| pattern.is_match(text))
    }
}

/// §5.1's first line: PRIMARY is never captured in v1.
pub fn check_selection(selection: Selection) -> Result<(), SkipReason> {
    match selection {
        Selection::Clipboard => Ok(()),
        Selection::Primary => Err(SkipReason::NotClipboard),
    }
}

/// §5.1 step 1: paused capture, and "ignore next" consumes itself exactly once — the returned
/// effect is how the app clears both flags (TASK-1.2.3).
pub fn check_paused(
    settings: &CaptureSettings,
) -> Result<(), (SkipReason, Option<SettingsEffect>)> {
    if !settings.ignore_events {
        return Ok(());
    }
    if settings.ignore_only_next_event {
        return Err((SkipReason::Paused, Some(SettingsEffect::ClearIgnoreFlags)));
    }
    Err((SkipReason::Paused, None))
}

/// §5.1 step 2 on the whole offer, before any byte is read: the secret marker wins, then the
/// ignored types, then §4.3 normalisation. `ignored_types` matches the offered names, never the
/// normalised ones (TASK-1.2.1).
pub fn check_offer(
    offered: &[String],
    settings: &CaptureSettings,
) -> Result<Vec<ChosenType>, SkipReason> {
    if offered.iter().any(|name| name == SECRET_HINT) {
        return Err(SkipReason::SecretMarker);
    }
    if offered
        .iter()
        .any(|name| settings.ignored_types.contains(name))
    {
        return Err(SkipReason::IgnoredType);
    }
    let wanted = choose_types(offered, &settings.enabled_types);
    if wanted.is_empty() {
        return Err(SkipReason::NothingWanted);
    }
    Ok(wanted)
}

/// §5.1 step 3: the focused window at copy time is one string — `app_id` first, `wm_class` as
/// the fallback, `None` when both are empty (then the filter does not apply, §15 item 15).
pub fn source_app<'a>(app_id: &'a str, wm_class: &'a str) -> Option<&'a str> {
    if !app_id.is_empty() {
        Some(app_id)
    } else if !wm_class.is_empty() {
        Some(wm_class)
    } else {
        None
    }
}

/// §5.1 step 3's inverted filter, written exactly as the spec's `!=` on the two booleans:
/// `except_listed = false` drops the listed apps, `true` drops everything not listed.
pub fn check_app(app: Option<&str>, settings: &CaptureSettings) -> Result<(), SkipReason> {
    let Some(app) = app else {
        return Ok(());
    };
    let listed = settings.ignored_apps.iter().any(|ignored| ignored == app);
    if settings.ignore_all_apps_except_listed != listed {
        return Err(SkipReason::IgnoredApp);
    }
    Ok(())
}

/// The decoded `text/plain;charset=utf-8` content and nothing else — HTML, RTF and URI lists are
/// never "the text" (§5.1).
pub fn plain_text(contents: &[Content]) -> Option<Cow<'_, str>> {
    contents
        .iter()
        .find(|content| content.mime_type == TEXT_PLAIN_STORED)
        .map(|content| String::from_utf8_lossy(&content.bytes))
}

/// §5.1 step 5: blank plain text is dropped only when the rich text is blank too; no text
/// content at all (an image- or files-only copy) is never empty.
pub fn check_empty(contents: &[Content]) -> Result<(), SkipReason> {
    let Some(text) = plain_text(contents) else {
        return Ok(());
    };
    if !text.trim().is_empty() {
        return Ok(());
    }
    let rich = contents.iter().any(|content| {
        let rendered = match content.mime_type.as_str() {
            HTML => html_to_text(&content.bytes),
            name if RTF_NAMES.contains(&name) => rtf_to_text(&content.bytes),
            _ => return false,
        };
        !rendered.trim().is_empty()
    });
    if rich { Ok(()) } else { Err(SkipReason::Empty) }
}

/// §5.1 step 6 on the plain text only; no text → nothing to match (TASK-1.2.1).
pub fn check_regexps(contents: &[Content], regexps: &IgnoreRegexps) -> Result<(), SkipReason> {
    if let Some(text) = plain_text(contents) {
        if regexps.is_match(&text) {
            return Err(SkipReason::IgnoredByRegexp);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{
        CaptureSettings, IgnoreRegexps, Selection, SettingsEffect, SkipReason, check_app,
        check_empty, check_offer, check_paused, check_regexps, check_selection, plain_text,
        source_app,
    };
    use crate::content::{Content, Group, SECRET_HINT, X11_META};

    fn settings() -> CaptureSettings {
        CaptureSettings {
            ignore_events: false,
            ignore_only_next_event: false,
            ignored_types: Vec::new(),
            enabled_types: vec![Group::Text, Group::Images, Group::Files],
            ignored_apps: Vec::new(),
            ignore_all_apps_except_listed: false,
            ignore_regexp: IgnoreRegexps::default(),
            show_special_symbols: true,
            image_label: "Image".to_string(),
        }
    }

    fn content(mime_type: &str, bytes: &[u8]) -> Content {
        Content {
            mime_type: mime_type.to_string(),
            bytes: bytes.to_vec(),
        }
    }

    fn offered(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn selection_guard_accepts_only_the_clipboard() {
        assert_eq!(check_selection(Selection::Clipboard), Ok(()));
        assert_eq!(
            check_selection(Selection::Primary),
            Err(SkipReason::NotClipboard)
        );
    }

    #[test]
    fn paused_capture_consumes_ignore_next_once() {
        let mut settings = settings();
        assert_eq!(check_paused(&settings), Ok(()));

        settings.ignore_events = true;
        assert_eq!(check_paused(&settings), Err((SkipReason::Paused, None)));

        settings.ignore_only_next_event = true;
        assert_eq!(
            check_paused(&settings),
            Err((SkipReason::Paused, Some(SettingsEffect::ClearIgnoreFlags)))
        );

        settings.ignore_events = false;
        assert_eq!(check_paused(&settings), Ok(()));
    }

    #[test]
    fn secret_marker_wins_over_every_other_reason() {
        let mut settings = settings();
        settings.ignored_types = vec!["text/plain".to_string()];
        let offer = offered(&[SECRET_HINT, "text/plain", "image/png"]);
        assert_eq!(
            check_offer(&offer, &settings),
            Err(SkipReason::SecretMarker)
        );
    }

    #[test]
    fn ignored_types_match_the_offered_names_before_normalisation() {
        let mut settings = settings();
        settings.ignored_types = vec!["UTF8_STRING".to_string()];
        assert_eq!(
            check_offer(&offered(&["UTF8_STRING", "image/png"]), &settings),
            Err(SkipReason::IgnoredType)
        );

        settings.ignored_types = vec!["text/plain;charset=utf-8".to_string()];
        assert!(check_offer(&offered(&["UTF8_STRING"]), &settings).is_ok());
    }

    #[test]
    fn nothing_wanted_for_meta_only_or_disabled_offers() {
        let all = settings();
        assert_eq!(
            check_offer(&offered(&X11_META), &all),
            Err(SkipReason::NothingWanted)
        );

        let mut disabled = settings();
        disabled.enabled_types = vec![Group::Images];
        assert_eq!(
            check_offer(&offered(&["text/plain", "text/html"]), &disabled),
            Err(SkipReason::NothingWanted)
        );
        assert_eq!(
            check_offer(&offered(&["image/png"]), &disabled)
                .expect("an image is wanted")
                .len(),
            1
        );
    }

    #[test]
    fn source_app_picks_the_first_non_empty() {
        assert_eq!(source_app("a", "b"), Some("a"));
        assert_eq!(source_app("", "b"), Some("b"));
        assert_eq!(source_app("", ""), None);
    }

    #[test]
    fn app_filter_covers_all_four_cells_and_the_unknown_app() {
        let mut settings = settings();
        settings.ignored_apps = vec!["bad.app".to_string()];

        assert_eq!(
            check_app(Some("bad.app"), &settings),
            Err(SkipReason::IgnoredApp)
        );
        assert_eq!(check_app(Some("good.app"), &settings), Ok(()));

        settings.ignore_all_apps_except_listed = true;
        assert_eq!(check_app(Some("bad.app"), &settings), Ok(()));
        assert_eq!(
            check_app(Some("good.app"), &settings),
            Err(SkipReason::IgnoredApp)
        );

        assert_eq!(check_app(None, &settings), Ok(()));
        settings.ignore_all_apps_except_listed = false;
        assert_eq!(check_app(None, &settings), Ok(()));
    }

    #[test]
    fn empty_check_follows_the_plain_text_and_rich_text_rules() {
        assert_eq!(
            check_empty(&[content("text/plain;charset=utf-8", b"hi")]),
            Ok(())
        );
        assert_eq!(
            check_empty(&[content("text/plain;charset=utf-8", b"  \n\t")]),
            Err(SkipReason::Empty)
        );
        assert_eq!(
            check_empty(&[
                content("text/plain;charset=utf-8", b""),
                content("text/html", b"<b>hi</b>")
            ]),
            Ok(())
        );
        assert_eq!(
            check_empty(&[
                content("text/plain;charset=utf-8", b" "),
                content("text/rtf", br"{\rtf1 hi}")
            ]),
            Ok(())
        );
        assert_eq!(
            check_empty(&[
                content("text/plain;charset=utf-8", b" "),
                content("application/rtf", br"{\rtf1 hi}")
            ]),
            Ok(())
        );
        assert_eq!(
            check_empty(&[
                content("text/plain;charset=utf-8", b" "),
                content("text/html", b"<p>&nbsp;</p>")
            ]),
            Err(SkipReason::Empty)
        );
        assert_eq!(check_empty(&[content("image/png", b"\x89PNG")]), Ok(()));
        assert_eq!(
            check_empty(&[content("text/uri-list", b"file:///a")]),
            Ok(())
        );
    }

    #[test]
    fn plain_text_reads_only_the_stored_plain_name() {
        let contents = [
            content("text/uri-list", b"file:///a"),
            content("text/plain;charset=utf-8", b"hi"),
        ];
        assert_eq!(plain_text(&contents).as_deref(), Some("hi"));
        assert_eq!(plain_text(&[content("text/html", b"<b>hi</b>")]), None);
    }

    #[test]
    fn regexps_are_case_sensitive_and_unanchored() {
        let (regexps, report) = IgnoreRegexps::compile(&["^secret".to_string()]);
        assert!(report.invalid.is_empty());
        assert_eq!(
            check_regexps(
                &[content("text/plain;charset=utf-8", b"secret value")],
                &regexps
            ),
            Err(SkipReason::IgnoredByRegexp)
        );
        assert_eq!(
            check_regexps(
                &[content("text/plain;charset=utf-8", b"a secret")],
                &regexps
            ),
            Ok(())
        );

        let (regexps, _) = IgnoreRegexps::compile(&["Secret".to_string()]);
        assert_eq!(
            check_regexps(&[content("text/plain;charset=utf-8", b"secret")], &regexps),
            Ok(())
        );
    }

    #[test]
    fn an_invalid_pattern_is_reported_and_later_patterns_still_run() {
        let (regexps, report) = IgnoreRegexps::compile(&["(".to_string(), "foo".to_string()]);
        assert_eq!(report.invalid.len(), 1);
        assert_eq!(report.invalid[0].index, 0);
        assert_eq!(report.invalid[0].pattern, "(");
        assert!(!report.invalid[0].error.is_empty());
        assert_eq!(
            check_regexps(&[content("text/plain;charset=utf-8", b"xfooy")], &regexps),
            Err(SkipReason::IgnoredByRegexp)
        );

        let (regexps, report) =
            IgnoreRegexps::compile(&["(?=x)".to_string(), "(a)\\1".to_string()]);
        assert_eq!(report.invalid.len(), 2);
        assert_eq!(
            check_regexps(&[content("text/plain;charset=utf-8", b"x")], &regexps),
            Ok(())
        );
    }

    #[test]
    fn a_pattern_that_compiles_too_large_or_is_too_long_is_invalid() {
        let patterns = [
            "\\pL{2000}".to_string(),
            // Compiles under the regex crate's default 10 MiB limit, not under ours.
            "\\pL{100}".to_string(),
            "a".repeat(super::MAX_PATTERN_CHARS + 1),
            "a".repeat(super::MAX_PATTERN_CHARS),
            "^secret".to_string(),
        ];
        let (regexps, report) = IgnoreRegexps::compile(&patterns);
        let invalid: Vec<usize> = report.invalid.iter().map(|p| p.index).collect();
        assert_eq!(invalid, [0, 1, 2]);
        assert!(
            report.invalid[1].error.contains("size limit"),
            "{}",
            report.invalid[1].error
        );
        assert_eq!(
            check_regexps(&[content("text/plain;charset=utf-8", b"secret")], &regexps),
            Err(SkipReason::IgnoredByRegexp),
            "the patterns after a refused one still apply"
        );
    }

    #[test]
    fn an_empty_pattern_list_is_valid_and_matches_nothing() {
        let (regexps, report) = IgnoreRegexps::compile(&[]);
        assert!(report.invalid.is_empty());
        assert_eq!(
            check_regexps(
                &[content("text/plain;charset=utf-8", b"anything")],
                &regexps
            ),
            Ok(())
        );
    }

    #[test]
    fn no_text_content_is_never_regexp_ignored() {
        let (regexps, _) = IgnoreRegexps::compile(&[".".to_string()]);
        assert_eq!(
            check_regexps(&[content("image/png", b"x")], &regexps),
            Ok(())
        );
    }
}
