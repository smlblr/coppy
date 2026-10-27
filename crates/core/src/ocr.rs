//! §5.3-A's OCR surface (TASK-3.1.4): the language table, the command line and the output
//! cleaning. Nothing here runs Tesseract — the app's worker does, and `prlimit`/`nice`/`ionice`
//! wrappers keep its memory cap and priority out of `unsafe` (`unsafe_code = "forbid"`).

use std::time::Duration;

/// Images over 25 megapixels are skipped (fallback title kept, state `2`).
pub const MAX_PIXELS: u64 = 25_000_000;

/// Tesseract's address-space cap: a forged header in a format Leptonica sniffs could otherwise
/// allocate gigabytes (TASK-3.1.4-R1, security MEDIUM 2; a 25 MP page peaks near 300 MB).
pub const MEMORY_CAP_BYTES: u64 = 1_073_741_824;

/// One run is killed after this (the worker's watchdog, the only timer it ever adds).
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Maccy's 43 App Intents locales → Tesseract's traineddata names. Only the codes Tesseract
/// publishes (`apt-cache search tesseract-ocr-`) — a locale it lacks maps to nothing.
pub const TESSERACT_CODES: &[(&str, &str)] = &[
    ("ar", "ara"),
    ("be", "bel"),
    ("bn", "ben"),
    ("bs", "bos"),
    ("ca", "cat"),
    ("ckb", "kmr"),
    ("cs", "ces"),
    ("de", "deu"),
    ("el", "ell"),
    ("en", "eng"),
    ("eo", "epo"),
    ("es", "spa"),
    ("fa", "fas"),
    ("fi", "fin"),
    ("fr", "fra"),
    ("he", "heb"),
    ("hi", "hin"),
    ("hr", "hrv"),
    ("hu", "hun"),
    ("id", "ind"),
    ("it", "ita"),
    ("ja", "jpn"),
    ("km", "khm"),
    ("ko", "kor"),
    ("lt", "lit"),
    ("lv", "lav"),
    ("nb", "nor"),
    ("nl", "nld"),
    ("pl", "pol"),
    ("pt", "por"),
    ("pt-BR", "por"),
    ("ro", "ron"),
    ("ru", "rus"),
    ("sl", "slv"),
    ("sv", "swe"),
    ("ta", "tam"),
    ("th", "tha"),
    ("tr", "tur"),
    ("uk", "ukr"),
    ("uz", "uzb"),
    ("vi", "vie"),
    ("zh-Hans", "chi_sim"),
    ("zh-Hant", "chi_tra"),
];

/// `eng` plus the system locale's code when that traineddata is installed (§5.3-A): `tr_TR.UTF-8`
/// → `tr` → `tur`. The result is a `+`-joined Tesseract language list.
pub fn languages(installed: &[String], locale: &str) -> String {
    let language = locale_language(locale);
    let code = match language.as_str() {
        "zh_CN" | "zh_SG" => "chi_sim",
        "zh_TW" | "zh_HK" => "chi_tra",
        _ => TESSERACT_CODES
            .iter()
            .find(|(name, _)| *name == language)
            .map(|(_, code)| *code)
            .unwrap_or(""),
    };
    let installed_code =
        !code.is_empty() && code != "eng" && installed.iter().any(|item| item == code);
    if installed_code {
        format!("eng+{code}")
    } else {
        "eng".to_string()
    }
}

/// `tr_TR.UTF-8` → `tr`, `zh_CN.UTF-8` → `zh_CN`, `pt_BR` → `pt-BR`'s table entry.
fn locale_language(locale: &str) -> String {
    let locale = locale.split('.').next().unwrap_or(locale);
    let locale = locale.split('@').next().unwrap_or(locale);
    match locale.split_once('_') {
        // Maccy's table spells its regional Chinese and Portuguese entries with a dash.
        Some((language, "CN")) => format!("{language}_CN"),
        Some((language, "TW")) => format!("{language}_TW"),
        Some(("pt", region)) => format!("pt-{region}"),
        Some((language, _region)) => language.to_string(),
        None => locale.to_string(),
    }
}

/// The PNG's IHDR size (title.rs's parser), exposed for the worker's 25 MP skip.
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    crate::title::png_dimensions(bytes)
}

/// The wrapper tools, already resolved to absolute paths by the caller (TASK-3.1.4-R2): an
/// inherited `PATH` with an empty entry must never run `$HOME/prlimit` on clipboard bytes.
pub struct ToolPaths<'a> {
    pub prlimit: &'a std::path::Path,
    pub nice: &'a std::path::Path,
    pub ionice: &'a std::path::Path,
    pub tesseract: &'a std::path::Path,
}

/// The exact command line: `prlimit`/`nice`/`ionice` exec Tesseract, so the child's PID is
/// Tesseract's and a kill reaches it. The image goes in on stdin, never as a path (§16.4 item 5).
pub fn command(tools: &ToolPaths<'_>, langs: &str) -> Vec<String> {
    let cap = format!("--as={MEMORY_CAP_BYTES}");
    [
        tools.prlimit.to_string_lossy().into_owned(),
        cap,
        "--".to_string(),
        tools.nice.to_string_lossy().into_owned(),
        "-n".to_string(),
        "19".to_string(),
        tools.ionice.to_string_lossy().into_owned(),
        "-c3".to_string(),
        tools.tesseract.to_string_lossy().into_owned(),
        "-".to_string(),
        "-".to_string(),
        "-l".to_string(),
        langs.to_string(),
    ]
    .to_vec()
}

/// Tesseract's stdout as the title source (§5.3-A): UTF-8 lossy, lines trimmed and non-empty
/// lines joined with `"\n"`, then D21's cut (1,000 graphemes / 16 KiB) and nothing else.
pub fn clean(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let joined: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if joined.is_empty() {
        return None;
    }
    let cut = crate::title::cut_text(&joined.join("\n"));
    if cut.is_empty() { None } else { Some(cut) }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn languages_adds_the_locale_code_only_when_installed() {
        let installed = |codes: &[&str]| -> Vec<String> {
            codes.iter().map(|code| (*code).to_string()).collect()
        };
        assert_eq!(
            languages(&installed(&["eng", "tur", "osd"]), "tr_TR.UTF-8"),
            "eng+tur"
        );
        assert_eq!(languages(&installed(&["eng"]), "tr_TR.UTF-8"), "eng");
        assert_eq!(languages(&installed(&["eng", "deu"]), "en_US.UTF-8"), "eng");
        assert_eq!(
            languages(&installed(&["eng", "chi_sim"]), "zh_CN.UTF-8"),
            "eng+chi_sim"
        );
        assert_eq!(
            languages(&installed(&["eng", "chi_tra"]), "zh_TW.UTF-8"),
            "eng+chi_tra"
        );
        assert_eq!(
            languages(&installed(&["eng", "por"]), "pt_BR.UTF-8"),
            "eng+por"
        );
        assert_eq!(
            languages(&installed(&["eng", "nor"]), "nb_NO.UTF-8"),
            "eng+nor"
        );
        assert_eq!(languages(&installed(&["eng", "tur"]), "xx_YY.UTF-8"), "eng");
        assert_eq!(languages(&installed(&["eng"]), ""), "eng");
    }

    #[test]
    fn command_is_the_exact_wrapper_vector() {
        let tools = ToolPaths {
            prlimit: std::path::Path::new("/usr/bin/prlimit"),
            nice: std::path::Path::new("/usr/bin/nice"),
            ionice: std::path::Path::new("/usr/bin/ionice"),
            tesseract: std::path::Path::new("/usr/bin/tesseract"),
        };
        assert_eq!(
            command(&tools, "eng+tur"),
            vec![
                "/usr/bin/prlimit",
                "--as=1073741824",
                "--",
                "/usr/bin/nice",
                "-n",
                "19",
                "/usr/bin/ionice",
                "-c3",
                "/usr/bin/tesseract",
                "-",
                "-",
                "-l",
                "eng+tur"
            ]
        );
    }

    #[test]
    fn clean_joins_trimmed_lines_and_cuts_long_output() {
        assert_eq!(
            clean(b"  first  \n\n second\n").as_deref(),
            Some("first\nsecond")
        );
        assert_eq!(clean(b"   \n\t\n"), None);
        assert!(
            clean(&[0xFF, 0xFE, b'\n']).is_some(),
            "invalid UTF-8 is replaced, not fatal"
        );
        let twenty_thousand = "a\n".repeat(20_000);
        let cut = clean(twenty_thousand.as_bytes()).unwrap();
        assert_eq!(cut.graphemes(), 1_000);
        let multi = "é".repeat(20_000);
        let cut = clean(multi.as_bytes()).unwrap();
        assert!(cut.len() <= title::TITLE_MAX_BYTES);
    }

    use crate::title;
    use unicode_segmentation::UnicodeSegmentation;

    trait Count {
        fn graphemes(&self) -> usize;
    }

    impl Count for String {
        fn graphemes(&self) -> usize {
            UnicodeSegmentation::graphemes(self.as_str(), true).count()
        }
    }
}
