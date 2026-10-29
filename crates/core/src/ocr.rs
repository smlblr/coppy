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

/// `eng` first, then every other installed traineddata except `osd` (§5.3-A, TASK-3.1.4-R3):
/// installing a pack is the user asking for it to be read, whatever the desktop's locale.
pub fn languages(installed: &[String]) -> String {
    let mut langs = vec!["eng"];
    langs.extend(
        installed
            .iter()
            .map(String::as_str)
            .filter(|code| !matches!(*code, "eng" | "osd")),
    );
    langs.join("+")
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
    fn languages_are_english_then_every_installed_pack_but_osd() {
        let installed = |codes: &[&str]| -> Vec<String> {
            codes.iter().map(|code| (*code).to_string()).collect()
        };
        assert_eq!(languages(&installed(&["eng", "osd", "tur"])), "eng+tur");
        assert_eq!(
            languages(&installed(&["deu", "eng", "osd", "tur"])),
            "eng+deu+tur"
        );
        assert_eq!(languages(&installed(&["eng"])), "eng");
        assert_eq!(languages(&installed(&["osd"])), "eng");
        assert_eq!(languages(&installed(&[])), "eng");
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
