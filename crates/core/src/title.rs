//! §5.3's title generation — the image fallback, the source-text precedence, the grapheme cut,
//! the special symbols (TASK-1.2.2; PROJECT-PLAN §5.3 rules 1–5). OCR (§5.3-A) is M3; until
//! then an image item keeps the fallback title.

use unicode_segmentation::UnicodeSegmentation;

use crate::content::{Content, HTML, RTF_NAMES, TEXT_PLAIN_STORED, URI_LIST};
use crate::richtext::{html_to_text, rtf_to_text};

/// PROJECT-PLAN §5.3 rule 3, C-011: at most 1,000 grapheme clusters, capped at 16 KiB total UTF-8.
pub const TITLE_MAX_BYTES: usize = 16_384;

/// Rules 1–5. Rule 1 wins whenever any `image/*` content is present, even when text types ride
/// along (a browser's "Copy image" offers both); otherwise the source text is the first
/// non-empty of the file URIs, the plain text, the RTF text, the HTML text and `existing_title`.
pub fn generate(
    contents: &[Content],
    existing_title: &str,
    show_special_symbols: bool,
    image_label: &str,
) -> String {
    if let Some(image) = contents
        .iter()
        .find(|content| content.mime_type.starts_with("image/"))
    {
        return match png_dimensions(&image.bytes) {
            Some((width, height)) => format!("{image_label} \u{00B7} {width}\u{00D7}{height}"),
            None => image_label.to_string(),
        };
    }
    let source = source_text(contents, existing_title);
    let cut = strip_bidi(&cut_text(&source).replace('\u{FFFC}', ""));
    if show_special_symbols {
        with_special_symbols(&cut)
    } else {
        cut.trim().to_string()
    }
}

/// Drops Unicode bidirectional override and isolate controls so hostile copied text cannot spoof
/// how a title, panel label, notification or terminal line reads visually (display only; stored
/// clipboard bytes stay untouched).
pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

pub fn strip_bidi(text: &str) -> String {
    text.chars().filter(|&c| !is_bidi_control(c)).collect()
}

/// PROJECT-PLAN §5.3 rule 3, C-011: at most 1,000 grapheme clusters, capped at 16 KiB of UTF-8 —
/// shared by titles and OCR's cleaned output (TASK-3.1.4).
pub fn cut_text(source: &str) -> String {
    let mut total_bytes = 0;
    let mut cut = String::with_capacity(source.len().min(TITLE_MAX_BYTES));
    for g in source.graphemes(true).take(1_000) {
        if total_bytes + g.len() > TITLE_MAX_BYTES {
            break;
        }
        cut.push_str(g);
        total_bytes += g.len();
    }
    cut
}

/// Whether rule 2 can take its source text from a content of this stored type.
pub(crate) fn is_source_type(mime_type: &str) -> bool {
    mime_type == URI_LIST
        || mime_type == TEXT_PLAIN_STORED
        || mime_type == HTML
        || RTF_NAMES.contains(&mime_type)
}

/// Rule 2's precedence, by stored name. "First non-empty" is literal emptiness, not blankness: a
/// text of three spaces is the source, which is exactly what Maccy's first title test needs.
fn source_text(contents: &[Content], existing_title: &str) -> String {
    let candidates = [
        contents
            .iter()
            .find(|content| content.mime_type == URI_LIST),
        contents
            .iter()
            .find(|content| content.mime_type == TEXT_PLAIN_STORED),
        contents
            .iter()
            .find(|content| RTF_NAMES.contains(&content.mime_type.as_str())),
        contents.iter().find(|content| content.mime_type == HTML),
    ];
    for content in candidates.into_iter().flatten() {
        let text = match content.mime_type.as_str() {
            URI_LIST => uri_list_text(&content.bytes),
            TEXT_PLAIN_STORED => String::from_utf8_lossy(&content.bytes).into_owned(),
            HTML => html_to_text(&content.bytes),
            _ => rtf_to_text(&content.bytes),
        };
        if !text.is_empty() {
            return text;
        }
    }
    existing_title.to_string()
}

/// RFC 2483: lines separated by CRLF or LF, `#` comment lines and empty lines skipped, each URI
/// percent-decoded to UTF-8 and joined with `\n`; a URI whose decoded bytes are not valid UTF-8
/// stays undecoded, like Maccy's `removingPercentEncoding` returning nil (TASK-1.2.2).
fn uri_list_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut uris: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        uris.push(percent_decode(line));
    }
    uris.join("\n")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|byte| hex_value(*byte)),
                bytes.get(i + 2).and_then(|byte| hex_value(*byte)),
            ) {
                decoded.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| input.to_string())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Rule 1's dimensions: the PNG `IHDR` only — signature at 0..8, `IHDR` at 12..16, width and
/// height big-endian at 16..24. Anything else omits the dimensions (TASK-1.2.2); no image crate.
pub(crate) fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || bytes[12..16] != *b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((width, height))
}

/// Rule 4: the leading and the trailing run of U+0020 become `·` — a text of only spaces has
/// one run, not two — then every `\n` and `\t` becomes its symbol; `\r` stays and nothing is
/// trimmed. Rule 5 (`show_special_symbols = false`) is `trim` in `generate`.
fn with_special_symbols(text: &str) -> String {
    let leading_end = text.len() - text.trim_start_matches(' ').len();
    let trailing_start = text.trim_end_matches(' ').len();
    let (leading, rest) = text.split_at(leading_end);
    let (middle, trailing) = if trailing_start >= leading_end {
        rest.split_at(trailing_start - leading_end)
    } else {
        ("", "")
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&"\u{00B7}".repeat(leading.chars().count()));
    out.push_str(&middle.replace('\n', "\u{23CE}").replace('\t', "\u{21E5}"));
    out.push_str(&"\u{00B7}".repeat(trailing.chars().count()));
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use unicode_segmentation::UnicodeSegmentation;

    use super::{generate, is_source_type};
    use crate::content::Content;

    fn content(mime_type: &str, bytes: &[u8]) -> Content {
        Content {
            mime_type: mime_type.to_string(),
            bytes: bytes.to_vec(),
        }
    }

    fn text_content(text: &str) -> Vec<Content> {
        vec![content("text/plain;charset=utf-8", text.as_bytes())]
    }

    fn title_of(text: &str) -> String {
        generate(&text_content(text), "", true, "Image")
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn maccy_s_two_title_tests_verbatim() {
        assert_eq!(
            title_of("   foo bar   "),
            "\u{00B7}\u{00B7}\u{00B7}foo bar\u{00B7}\u{00B7}\u{00B7}"
        );
        assert_eq!(title_of("\nfoo\nbar\n"), "\u{23CE}foo\u{23CE}bar\u{23CE}");
    }

    #[test]
    fn special_symbols_leave_carriage_returns_and_skip_after_newlines() {
        assert_eq!(title_of("\tfoo\r\n"), "\u{21E5}foo\r\u{23CE}");
        assert_eq!(title_of("\n  foo"), "\u{23CE}  foo");
        assert_eq!(title_of("   "), "\u{00B7}\u{00B7}\u{00B7}");
    }

    #[test]
    fn without_special_symbols_the_title_is_trimmed() {
        assert_eq!(
            generate(&text_content("   foo bar \n"), "", false, "Image"),
            "foo bar"
        );
    }

    #[test]
    fn the_cut_counts_graphemes_not_chars() {
        let long = "a".repeat(1_001);
        assert_eq!(title_of(&long).chars().count(), 1_000);

        let family = format!(
            "{}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
            "a".repeat(999)
        );
        let title = title_of(&family);
        assert_eq!(title.graphemes(true).count(), 1_000);
        assert!(title.ends_with("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"));
    }

    #[test]
    fn the_cut_is_also_capped_at_16kib_utf8() {
        let two_codepoint_e = "e\u{0301}".repeat(1_000);
        let title = title_of(&two_codepoint_e);
        assert_eq!(title.graphemes(true).count(), 1_000);
        assert_eq!(title.len(), 3_000);

        let emojis = "\u{1F600}".repeat(1_000);
        let title = title_of(&emojis);
        assert_eq!(title.graphemes(true).count(), 1_000);
        assert_eq!(title.len(), 4_000);

        let cluster_41 = format!("a{}", "\u{0301}".repeat(20));
        let text = cluster_41.repeat(1_000);
        let title = title_of(&text);
        assert_eq!(title.graphemes(true).count(), 399);
        assert_eq!(title.len(), 16_359);

        let massive_cluster = format!("a{}", "\u{0301}".repeat(10_000));
        assert_eq!(title_of(&massive_cluster), "");
    }

    #[test]
    fn object_replacement_characters_are_removed() {
        assert_eq!(title_of("a\u{FFFC}b"), "ab");
    }

    #[test]
    fn bidi_override_and_isolate_controls_are_stripped_from_titles() {
        assert_eq!(
            title_of("safe\u{202E}gpj.exe\u{202C}\u{2066}x\u{2069}\u{061C}"),
            "safegpj.exex"
        );
    }

    #[test]
    fn only_rule_2_types_are_source_types() {
        for name in [
            "text/uri-list",
            "text/plain;charset=utf-8",
            "text/html",
            "text/rtf",
            "application/rtf",
        ] {
            assert!(is_source_type(name), "{name}");
        }
        for name in ["image/png", "text/x-custom", "chromium/x-source-url"] {
            assert!(!is_source_type(name), "{name}");
        }
    }

    #[test]
    fn the_cut_comes_before_the_removal() {
        let text = format!("{}\u{FFFC}bc", "a".repeat(999));
        assert_eq!(title_of(&text), "a".repeat(999));
    }

    #[test]
    fn source_text_follows_rule_2_s_precedence() {
        let uri = content("text/uri-list", b"file:///from-uris");
        let plain = content("text/plain;charset=utf-8", b"from plain");
        let rtf = content("text/rtf", br"{\rtf1 from rtf}");
        let html = content("text/html", b"<b>from html</b>");

        assert_eq!(
            generate(&[plain.clone(), uri.clone()], "old", true, "Image"),
            "file:///from-uris"
        );
        assert_eq!(
            generate(&[rtf.clone(), plain.clone()], "old", true, "Image"),
            "from plain"
        );
        assert_eq!(
            generate(&[html.clone(), rtf.clone()], "old", true, "Image"),
            "from rtf"
        );
        assert_eq!(generate(&[html], "old", true, "Image"), "from html");
        assert_eq!(
            generate(&[content("text/html", b"")], "old", true, "Image"),
            "old"
        );
    }

    #[test]
    fn uri_lists_are_percent_decoded_line_by_line() {
        let uris = content(
            "text/uri-list",
            b"file:///home/u/a%20b.txt\r\n# a comment\r\nfile:///tmp/c",
        );
        assert_eq!(
            generate(std::slice::from_ref(&uris), "", true, "Image"),
            "file:///home/u/a b.txt\u{23CE}file:///tmp/c"
        );
        assert_eq!(
            generate(
                &[content("text/uri-list", b"file:///a%FF")],
                "",
                true,
                "Image"
            ),
            "file:///a%FF"
        );
        assert_eq!(
            generate(
                &[content("text/uri-list", b"file:///a%2fb%2Fc%")],
                "",
                true,
                "Image"
            ),
            "file:///a/b/c%"
        );
        assert_eq!(
            generate(
                &[content("text/uri-list", b"file:///a%2zb")],
                "",
                true,
                "Image"
            ),
            "file:///a%2zb"
        );
    }

    #[test]
    fn the_image_fallback_reads_the_png_ihdr() {
        let item = [content("image/png", &png(640, 480))];
        assert_eq!(
            generate(&item, "", true, "Image"),
            "Image \u{00B7} 640\u{00D7}480"
        );

        let jpeg = [content("image/jpeg", b"\xff\xd8\xff")];
        assert_eq!(generate(&jpeg, "", true, "Image"), "Image");

        let truncated = [content("image/png", b"\x89PNG")];
        assert_eq!(generate(&truncated, "", true, "Image"), "Image");

        let mut wrong_signature = png(640, 480);
        wrong_signature[1] = b'X';
        assert_eq!(
            generate(&[content("image/png", &wrong_signature)], "", true, "Image"),
            "Image"
        );

        let mut wrong_chunk = png(640, 480);
        wrong_chunk[12] = b'X';
        assert_eq!(
            generate(&[content("image/png", &wrong_chunk)], "", true, "Image"),
            "Image"
        );
    }

    #[test]
    fn an_image_item_beats_text_types_and_the_label_is_a_parameter() {
        let item = [
            content("text/html", b"<b>copy image</b>"),
            content("image/png", &png(16, 16)),
        ];
        assert_eq!(
            generate(&item, "", true, "Görsel"),
            "Görsel \u{00B7} 16\u{00D7}16"
        );
    }
}
