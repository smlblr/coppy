//! HTML and RTF to plain text — small, dependency-light routines (TASK-1.2.1) that answer
//! "is there non-blank text?" (§5.1 step 5) and feed §5.3 rule 2's title source text.

/// Drops tags, drops `<script>`/`<style>` bodies, decodes the six named entities and numeric
/// escapes. Unknown entities stay literal; malformed input returns what it has (TASK-1.2.1).
pub fn html_to_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_ascii_lowercase();
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        let Some(offset) = text[i..].find('<') else {
            decode_entities(&text[i..], &mut out);
            break;
        };
        let lt = i + offset;
        decode_entities(&text[i..lt], &mut out);
        let Some(tag_end) = text[lt..].find('>') else {
            // an unterminated tag: keep the rest as text rather than guess where it ends
            decode_entities(&text[lt..], &mut out);
            break;
        };
        let tag = &text[lt + 1..lt + tag_end];
        let gt = lt + tag_end + 1;
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if !tag.starts_with('/') && (name == "script" || name == "style") {
            match find_close_tag(&lower[gt..], &name) {
                Some(end) => i = gt + end,
                None => break,
            }
        } else {
            i = gt;
        }
    }
    out
}

/// The index just past the matching `</name…>`; `None` when the tag never closes.
fn find_close_tag(hay: &str, name: &str) -> Option<usize> {
    let needle = format!("</{name}");
    let mut from = 0;
    loop {
        let at = from + hay[from..].find(&needle)?;
        let after = at + needle.len();
        match hay[after..].chars().next() {
            Some('>') => return Some(after + 1),
            Some(c) if c.is_ascii_whitespace() => {
                return hay[after..].find('>').map(|end| after + end + 1);
            }
            Some(_) => from = after,
            None => return None,
        }
    }
}

fn decode_entities(segment: &str, out: &mut String) {
    let mut rest = segment;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        match decode_entity(&rest[at..]) {
            Some((decoded, len)) => {
                out.push(decoded);
                rest = &rest[at + len..];
            }
            None => {
                out.push('&');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
}

/// The longest entity this decoder knows, `&#x10FFFF;`, plus slack for leading zeros.
const ENTITY_MAX: usize = 12;

/// `(decoded char, bytes consumed)` for an entity starting at `&`; `None` keeps it literal.
fn decode_entity(rest: &str) -> Option<(char, usize)> {
    // a search to the end of the text made a body of `&`s quadratic (Phase-1.2 review)
    let end = rest
        .bytes()
        .take(ENTITY_MAX)
        .position(|byte| byte == b';')?;
    let name = &rest[1..end];
    let decoded = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse::<u32>().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((decoded, end + 1))
}

/// Destination groups whose content is never text (RTF 1.9: `\*` ignorable destinations).
const SKIP_GROUPS: [&str; 4] = ["fonttbl", "colortbl", "stylesheet", "info"];

#[derive(Clone, Copy)]
struct GroupState {
    suppressed: bool,
    uc: u32,
}

impl Default for GroupState {
    fn default() -> Self {
        Self {
            suppressed: false,
            uc: 1,
        }
    }
}

/// Drops destination groups and control words, maps `\par`/`\line`/`\tab`, reads `\'hh` as
/// Windows-1252 and `\uN` as Unicode with its fallback skipped (`\ucN` sets the count); every
/// other control word and its delimiting space go, braces go. Malformed input returns what it
/// has (TASK-1.2.1).
pub fn rtf_to_text(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut groups: Vec<GroupState> = vec![GroupState::default()];
    let mut skip_fallback = 0u32;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                let mut state = groups.last().copied().unwrap_or_default();
                let rest = &bytes[i + 1..];
                let skip = rest.starts_with(b"\\*")
                    || rest
                        .strip_prefix(b"\\")
                        .and_then(|word| control_word(word, 0))
                        .is_some_and(|(word, _, _)| SKIP_GROUPS.contains(&word));
                if skip {
                    state.suppressed = true;
                }
                groups.push(state);
                i += 1;
            }
            b'}' => {
                if groups.len() > 1 {
                    groups.pop();
                }
                i += 1;
            }
            b'\\' => {
                if let Some((word, parameter, end)) = control_word(bytes, i + 1) {
                    let suppressed = groups.last().copied().unwrap_or_default().suppressed;
                    match word {
                        "par" | "line" => {
                            if !suppressed {
                                out.push('\n');
                            }
                        }
                        "tab" => {
                            if !suppressed {
                                out.push('\t');
                            }
                        }
                        "u" => {
                            let code = parameter.unwrap_or(0);
                            let code = if code < 0 { code + 65_536 } else { code } as u32;
                            if !suppressed {
                                if let Some(c) = char::from_u32(code) {
                                    out.push(c);
                                }
                            }
                            skip_fallback = groups.last().copied().unwrap_or_default().uc;
                        }
                        "uc" => {
                            if let Some(state) = groups.last_mut() {
                                state.uc = parameter.unwrap_or(1).max(0) as u32;
                            }
                        }
                        _ => {}
                    }
                    i = end;
                } else {
                    match bytes.get(i + 1) {
                        Some(b'\\' | b'{' | b'}') => {
                            if !groups.last().copied().unwrap_or_default().suppressed {
                                out.push(bytes[i + 1] as char);
                            }
                            i += 2;
                        }
                        Some(b'\'') => {
                            if let (Some(hi), Some(lo)) =
                                (hex_digit(bytes.get(i + 2)), hex_digit(bytes.get(i + 3)))
                            {
                                if skip_fallback > 0 {
                                    skip_fallback -= 1;
                                } else if !groups.last().copied().unwrap_or_default().suppressed {
                                    out.push(windows_1252(hi * 16 + lo));
                                }
                                i += 4;
                            } else {
                                break;
                            }
                        }
                        Some(_) => {
                            i += 2; // control symbol: \*, \<newline>, \~ … — dropped
                        }
                        None => break, // trailing backslash
                    }
                }
            }
            _ => {
                if skip_fallback > 0 {
                    skip_fallback -= 1;
                    i += 1;
                } else if groups.last().copied().unwrap_or_default().suppressed {
                    i += 1;
                } else {
                    let len = utf8_len(bytes[i]).min(bytes.len() - i);
                    match std::str::from_utf8(&bytes[i..i + len]) {
                        Ok(text) => {
                            out.push_str(text);
                            i += len;
                        }
                        Err(_) => {
                            i += 1;
                        }
                    }
                }
            }
        }
    }
    out
}

/// The word at `start` (the first letter after a backslash), its optional signed parameter and
/// the index after its single delimiting space; `None` for a control symbol (TASK-1.2.1).
fn control_word(bytes: &[u8], start: usize) -> Option<(&str, Option<i32>, usize)> {
    if !bytes.get(start)?.is_ascii_alphabetic() {
        return None;
    }
    let mut end = start;
    while bytes.get(end).is_some_and(u8::is_ascii_alphabetic) {
        end += 1;
    }
    let word = std::str::from_utf8(&bytes[start..end]).ok()?;
    let negative = bytes.get(end) == Some(&b'-');
    let mut cursor = if negative { end + 1 } else { end };
    let digits = cursor;
    while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
        cursor += 1;
    }
    let parameter = if cursor > digits {
        let value: i32 = std::str::from_utf8(&bytes[digits..cursor])
            .ok()?
            .parse()
            .ok()?;
        Some(if negative { -value } else { value })
    } else {
        None
    };
    let end = if bytes.get(cursor) == Some(&b' ') {
        cursor + 1
    } else {
        cursor
    };
    Some((word, parameter, end))
}

fn hex_digit(byte: Option<&u8>) -> Option<u8> {
    let byte = *byte?;
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `\'hh` bytes are Windows-1252; its five unassigned slots become U+FFFD (TASK-1.2.1).
fn windows_1252(byte: u8) -> char {
    match byte {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        0x81 | 0x8D | 0x8F | 0x90 | 0x9D => '\u{FFFD}',
        other => char::from(other),
    }
}

fn utf8_len(byte: u8) -> usize {
    match byte {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{html_to_text, rtf_to_text};

    #[test]
    fn html_drops_tags_and_keeps_text() {
        assert_eq!(html_to_text(b"<b>hi</b>"), "hi");
        assert_eq!(html_to_text(b"a < b > c"), "a  c");
    }

    #[test]
    fn html_drops_script_and_style_bodies_case_insensitively() {
        assert_eq!(html_to_text(b"a<script>var x = 1 < 2;</script>b"), "ab");
        assert_eq!(html_to_text(b"A<STYLE>p {}</STYLE>B"), "AB");
        assert_eq!(html_to_text(b"<script>never closed"), "");
        assert_eq!(html_to_text(b"<script>a</scriptX>b</script>c"), "c");
        assert_eq!(html_to_text(b"<script>a</script >b"), "b");
        assert_eq!(html_to_text(b"<script>x</script"), "");
    }

    #[test]
    fn html_decodes_the_named_entities() {
        assert_eq!(html_to_text(b"&amp;&lt;&gt;&quot;&apos;"), "&<>\"'");
        assert_eq!(html_to_text(b"<p>&nbsp;</p>"), "\u{a0}");
        assert!(html_to_text(b"<p>&nbsp;</p>").trim().is_empty());
    }

    #[test]
    fn html_decodes_numeric_entities() {
        assert_eq!(html_to_text(b"&#65;&#x42;&#X43;"), "ABC");
        assert_eq!(html_to_text(b"&#x20AC;"), "\u{20AC}");
        assert_eq!(html_to_text(b"&#x10FFFF;"), "\u{10FFFF}");
    }

    #[test]
    fn a_body_of_ampersands_decodes_in_linear_time() {
        // Wall-clock bounds turn into flaky tests on a loaded machine (TASK-3.1.3-R2). The
        // ratio of two sizes cancels the machine's speed and instrumentation overhead; a
        // quadratic decoder turns four times the input into sixteen times the work.
        let decode = |bytes: usize| {
            let mut body = vec![b'&'; bytes];
            body.push(b';');
            let started = std::time::Instant::now();
            let text = html_to_text(&body);
            assert_eq!(text.len(), body.len());
            started.elapsed().as_nanos().max(1_000)
        };
        let small = decode(256 * 1024);
        let large = decode(1024 * 1024);
        assert!(
            large < small * 8,
            "256 KiB took {small:?}, 1 MiB took {large:?}: not linear"
        );
    }

    #[test]
    fn html_keeps_unknown_or_invalid_entities_literal() {
        assert_eq!(
            html_to_text(b"&foo;&#xD800;&#x110000;&#x;&#12a;&"),
            "&foo;&#xD800;&#x110000;&#x;&#12a;&"
        );
    }

    #[test]
    fn html_returns_what_it_has_on_truncated_input() {
        assert_eq!(html_to_text(b"a<b"), "a<b");
        assert_eq!(html_to_text(b"<b"), "<b");
    }

    #[test]
    fn rtf_drops_destination_groups() {
        assert_eq!(rtf_to_text(br"{\rtf1{\fonttbl{\f0 Arial;}}hi}"), "hi");
        assert_eq!(rtf_to_text(br"{\colortbl;\red255\green0\blue0;}x"), "x");
        assert_eq!(rtf_to_text(br"{\stylesheet{\s0 Normal;}}x"), "x");
        assert_eq!(rtf_to_text(br"{\info{\title Secret}}x"), "x");
        assert_eq!(rtf_to_text(br"{\*\unknown stuff}kept"), "kept");
    }

    #[test]
    fn rtf_maps_control_words_to_whitespace() {
        assert_eq!(rtf_to_text(br"a\par b\line c\tab d"), "a\nb\nc\td");
        assert_eq!(rtf_to_text(br"a\b bold\b0"), "abold");
        assert_eq!(rtf_to_text(br"\fs24 Hi \cf1 there"), "Hi there");
    }

    #[test]
    fn rtf_reads_windows_1252_bytes() {
        assert_eq!(rtf_to_text(br"caf\'e9"), "caf\u{e9}");
        assert_eq!(rtf_to_text(br"\'E9"), "\u{e9}");
        assert_eq!(rtf_to_text(br"\'a0"), "\u{a0}");
        assert_eq!(rtf_to_text(br"\'ff"), "\u{ff}");
        let expected: [char; 32] = [
            '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
            '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}',
            '\u{017D}', '\u{FFFD}', '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}',
            '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}',
            '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
        ];
        for (offset, expected) in expected.iter().enumerate() {
            let byte = 0x80 + offset as u8;
            let rtf = format!("\\'{byte:02x}");
            assert_eq!(
                rtf_to_text(rtf.as_bytes()),
                expected.to_string(),
                "byte {byte:#04x}"
            );
        }
    }

    #[test]
    fn rtf_reads_unicode_and_skips_the_fallback() {
        assert_eq!(rtf_to_text(br"\u8364?"), "\u{20AC}");
        assert_eq!(rtf_to_text(br"\u-57172?"), "\u{20AC}");
        assert_eq!(rtf_to_text(br"\uc2\u8364?x y"), "\u{20AC} y");
        assert_eq!(rtf_to_text(br"\u55357?"), ""); // a surrogate is no scalar value
        assert_eq!(rtf_to_text(br"\u8364\'e9x"), "\u{20AC}x"); // the fallback may be a \'hh byte
        assert_eq!(rtf_to_text(br"{\fonttbl\u8364?}x"), "x"); // \u inside a dropped group stays dropped
    }

    #[test]
    fn rtf_handles_escaped_braces_and_backslash() {
        assert_eq!(rtf_to_text(br"a\\b\{\}c"), "a\\b{}c");
    }

    #[test]
    fn rtf_returns_what_it_has_on_malformed_input() {
        assert_eq!(rtf_to_text(b"}{a}"), "a");
        assert_eq!(rtf_to_text(b"{a"), "a");
        assert_eq!(rtf_to_text(br"a\'e"), "a");
        assert_eq!(rtf_to_text(br"a\'zz"), "a");
        assert_eq!(rtf_to_text(br"a\"), "a");
        assert_eq!(rtf_to_text(b"a\xffb"), "ab");
        assert_eq!(
            rtf_to_text("h\u{e9}\u{20AC}\u{1F600}".as_bytes()),
            "h\u{e9}\u{20AC}\u{1F600}"
        );
    }
}
