//! Row widget, formatting, hex color swatch and highlight attributes (TASK-2.3.2; SCR-01).

use std::ops::Range;

use gtk4::gdk::{self, RGBA};
use gtk4::pango::{self, AttrColor, AttrInt, AttrList};
use unicode_segmentation::UnicodeSegmentation;

use super::settings::HighlightMatch;

/// Maximum number of graphemes displayed in a row title (C-023; §5.13).
pub const MAX_DISPLAY_GRAPHEMES: usize = 500;

/// Cuts a title to at most [`MAX_DISPLAY_GRAPHEMES`] extended grapheme clusters.
pub fn cut_display_title(title: &str) -> String {
    let mut graphemes = title.graphemes(true);
    let mut end = 0;
    for _ in 0..MAX_DISPLAY_GRAPHEMES {
        if let Some(g) = graphemes.next() {
            end += g.len();
        } else {
            return title.to_string();
        }
    }
    title[..end].to_string()
}

/// D7 swatch parser: returns `Some(RGBA)` if the whole title is a valid hex colour.
///
/// Must be `#?` + 3, 4, 6 or 8 hex digits, AND start with `#` or contain a letter a–f/A–F.
pub fn parse_hex_color(title: &str) -> Option<RGBA> {
    let s = title.trim();
    let has_hash = s.starts_with('#');
    let hex_part = if has_hash { &s[1..] } else { s };

    let len = hex_part.len();
    if len != 3 && len != 4 && len != 6 && len != 8 {
        return None;
    }

    if !hex_part.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    // Must start with # or contain a letter a-f/A-F (so plain integers like 123 or 2024 don't swatch)
    let has_hex_letter = hex_part.chars().any(|c| matches!(c, 'a'..='f' | 'A'..='F'));
    if !has_hash && !has_hex_letter {
        return None;
    }

    let parse_hex_byte = |h1: u8, h2: u8| -> f32 {
        let val = (hex_val(h1) << 4) | hex_val(h2);
        val as f32 / 255.0
    };

    let bytes = hex_part.as_bytes();
    match len {
        3 => {
            let r = parse_hex_byte(bytes[0], bytes[0]);
            let g = parse_hex_byte(bytes[1], bytes[1]);
            let b = parse_hex_byte(bytes[2], bytes[2]);
            Some(RGBA::new(r, g, b, 1.0))
        }
        4 => {
            let r = parse_hex_byte(bytes[0], bytes[0]);
            let g = parse_hex_byte(bytes[1], bytes[1]);
            let b = parse_hex_byte(bytes[2], bytes[2]);
            let a = parse_hex_byte(bytes[3], bytes[3]);
            Some(RGBA::new(r, g, b, a))
        }
        6 => {
            let r = parse_hex_byte(bytes[0], bytes[1]);
            let g = parse_hex_byte(bytes[2], bytes[3]);
            let b = parse_hex_byte(bytes[4], bytes[5]);
            Some(RGBA::new(r, g, b, 1.0))
        }
        8 => {
            let r = parse_hex_byte(bytes[0], bytes[1]);
            let g = parse_hex_byte(bytes[2], bytes[3]);
            let b = parse_hex_byte(bytes[4], bytes[5]);
            let a = parse_hex_byte(bytes[6], bytes[7]);
            Some(RGBA::new(r, g, b, a))
        }
        _ => None,
    }
}

fn hex_val(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}

/// Builds Pango attributes for matched search ranges based on the highlight setting.
pub fn build_highlight_attributes(
    ranges: &[Range<usize>],
    style: HighlightMatch,
    match_color: Option<RGBA>,
    on_match_color: Option<RGBA>,
) -> AttrList {
    let attr_list = AttrList::new();
    if ranges.is_empty() {
        return attr_list;
    }

    for range in ranges {
        let start = range.start as u32;
        let end = range.end as u32;

        match style {
            HighlightMatch::Bold => {
                let mut attr = AttrInt::new_weight(pango::Weight::Bold);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attr_list.insert(attr);
            }
            HighlightMatch::Italic => {
                let mut attr = AttrInt::new_style(pango::Style::Italic);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attr_list.insert(attr);
            }
            HighlightMatch::Underline => {
                let mut attr = AttrInt::new_underline(pango::Underline::Single);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attr_list.insert(attr);
            }
            HighlightMatch::Color => {
                if let Some(bg) = match_color {
                    let mut attr = AttrColor::new_background(
                        (bg.red() * 65535.0) as u16,
                        (bg.green() * 65535.0) as u16,
                        (bg.blue() * 65535.0) as u16,
                    );
                    attr.set_start_index(start);
                    attr.set_end_index(end);
                    attr_list.insert(attr);
                }
                if let Some(fg) = on_match_color {
                    let mut attr = AttrColor::new_foreground(
                        (fg.red() * 65535.0) as u16,
                        (fg.green() * 65535.0) as u16,
                        (fg.blue() * 65535.0) as u16,
                    );
                    attr.set_start_index(start);
                    attr.set_end_index(end);
                    attr_list.insert(attr);
                }
            }
        }
    }

    attr_list
}

/// Formats key hint into modifier text ("Ctrl+") and key text ("1", "B").
pub fn format_key_hint(hint_char: Option<char>) -> Option<(String, String)> {
    hint_char.map(|c| {
        let key_str = c.to_uppercase().to_string();
        let mod_label = if gtk4::is_initialized() {
            gtk4::accelerator_get_label(gdk::Key::VoidSymbol, gdk::ModifierType::CONTROL_MASK)
                .replace("<Primary>", "Ctrl+")
                .replace("Control+", "Ctrl+")
        } else {
            "Ctrl+".to_string()
        };
        (mod_label, key_str)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_d7_swatch_rules() {
        // Must swatch
        assert!(parse_hex_color("#123").is_some());
        assert!(parse_hex_color("fff").is_some());
        assert!(parse_hex_color("abcd").is_some());
        assert!(parse_hex_color("#FF8800").is_some());
        assert!(parse_hex_color("#ff880080").is_some());

        // Must not swatch
        assert!(parse_hex_color("123").is_none());
        assert!(parse_hex_color("2024").is_none());
        assert!(parse_hex_color("#12345").is_none());
        assert!(parse_hex_color("##fff").is_none());
        assert!(parse_hex_color("ggg").is_none());
        assert!(parse_hex_color("#ff 88 00").is_none());
    }

    #[test]
    fn test_500_grapheme_cut() {
        let short = "Hello World";
        assert_eq!(cut_display_title(short), short);

        // 600 graphemes
        let repeated = "e\u{0301}".repeat(600); // é as combining sequence
        let cut = cut_display_title(&repeated);
        assert_eq!(cut.graphemes(true).count(), 500);
    }

    #[test]
    fn test_key_hint_formatting() {
        let (m, k) = match format_key_hint(Some('1')) {
            Some(res) => res,
            None => panic!("hint should exist"),
        };
        assert!(m.contains("Ctrl") || m.contains("Strg"));
        assert_eq!(k, "1");

        let (_m, k) = match format_key_hint(Some('b')) {
            Some(res) => res,
            None => panic!("hint should exist"),
        };
        assert_eq!(k, "B");

        assert!(format_key_hint(None).is_none());
    }
}
