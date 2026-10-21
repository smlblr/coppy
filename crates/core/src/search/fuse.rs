use std::collections::HashMap;
use std::ops::RangeInclusive;
use unicode_segmentation::UnicodeSegmentation;

const FUSE_LOCATION: usize = 0;
const FUSE_DISTANCE: usize = 100;
const FUSE_THRESHOLD: f64 = 0.7;
pub const FUZZY_TEXT_LIMIT: usize = 5_000;

#[derive(Clone)]
pub struct Pattern {
    pub text: String,
    pub len: usize,
    pub mask: i64,
    pub alphabet: HashMap<String, i64>,
    /// `alphabet` for one-byte (ASCII) graphemes, the common case, without hashing (TASK-2.4.2).
    pub ascii: [i64; 128],
}

impl Pattern {
    fn char_match(&self, grapheme: &str) -> i64 {
        match grapheme.as_bytes() {
            [b] if b.is_ascii() => self.ascii[usize::from(*b)],
            _ => self.alphabet.get(grapheme).copied().unwrap_or(0),
        }
    }
}

// The pattern is the user's query: `Debug` shows its length only (§16.5, Phase-2.1 security review L2).
impl std::fmt::Debug for Pattern {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Pattern")
            .field("len", &self.len)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FuseResult {
    pub score: f64,
    pub ranges: Vec<RangeInclusive<usize>>,
}

// Maccy slices with closed `[...offsetBy: 5000]`, keeping 5,001 graphemes (C-016).
pub fn truncate_to_fuzzy_limit(title: &str) -> &str {
    // Every grapheme is at least one byte: a title this short cannot pass the limit.
    if title.len() <= FUZZY_TEXT_LIMIT {
        return title;
    }
    match title.grapheme_indices(true).nth(FUZZY_TEXT_LIMIT + 1) {
        Some((byte_idx, _)) => &title[..byte_idx],
        None => title,
    }
}

// Swift's `<<` on 64-bit Int is a smart shift: amounts >= 64 yield 0 without trapping (TASK-2.1.2).
fn swift_shl(value: i64, amount: i64) -> i64 {
    if !(0..64).contains(&amount) {
        0
    } else {
        value.wrapping_shl(amount as u32)
    }
}

// Swift's `String.lowercased()` skips `Final_Sigma` word-end context (`'Σ'` -> `'σ'`, not `'ς'`) (`.agents/memory/search.md`).
fn swift_lowercased(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

pub fn create_pattern(a_string: &str) -> Option<Pattern> {
    let pattern = swift_lowercased(a_string);
    let graphemes: Vec<&str> = pattern.graphemes(true).collect();
    let len = graphemes.len();
    if len == 0 {
        return None;
    }
    let mut alphabet = HashMap::new();
    for (i, &c) in graphemes.iter().enumerate() {
        let entry = alphabet.entry(c.to_owned()).or_insert(0);
        *entry |= swift_shl(1, (len as i64) - (i as i64) - 1);
    }
    let mut ascii = [0i64; 128];
    for (grapheme, &bits) in &alphabet {
        if let [b] = grapheme.as_bytes() {
            if b.is_ascii() {
                ascii[usize::from(*b)] = bits;
            }
        }
    }
    Some(Pattern {
        text: pattern,
        len,
        mask: swift_shl(1, (len as i64) - 1),
        alphabet,
        ascii,
    })
}

pub fn search(pattern: Option<&Pattern>, a_string: &str) -> Option<FuseResult> {
    let pattern = pattern?;
    let result = search_inner(pattern, a_string);
    if result.score == 1.0 {
        None
    } else {
        Some(result)
    }
}

// Bitap reads at most the first `threshold * distance + pattern` graphemes (location 0) — the
// rest of a long title only matters where the pattern occurs verbatim (TASK-2.4.2, §14).
fn bitap_window(pattern: &Pattern) -> usize {
    FUSE_LOCATION + 70 + 2 * pattern.len.min(64) + 4
}

fn search_inner(pattern: &Pattern, a_string: &str) -> FuseResult {
    search_windowed(pattern, a_string, bitap_window(pattern))
}

#[allow(clippy::single_range_in_vec_init)]
fn search_windowed(pattern: &Pattern, a_string: &str, window: usize) -> FuseResult {
    let text = if a_string.is_ascii() {
        a_string.to_ascii_lowercase()
    } else {
        swift_lowercased(a_string)
    };
    // Past 64 graphemes `pattern.mask` is 0 (smart shift), so Bitap can never report a match and
    // Swift scores 1.0 unless the whole title equals the query; returning before segmentation keeps
    // a pasted 5,000-character query from costing seconds per keystroke (Phase-2.1 security M2).
    if pattern.len > 64 && pattern.text != text {
        return FuseResult {
            score: 1.0,
            ranges: Vec::new(),
        };
    }
    let mut graphemes = graphemes_of(&text, window + 1);
    if graphemes.len() > window {
        // A verbatim occurrence near or past the window's end marks the mask out there: take all.
        let cutoff = graphemes[window - pattern.len.min(64) - 2].0;
        if pattern.len > 64 || text[cutoff..].contains(pattern.text.as_str()) {
            graphemes = graphemes_of(&text, usize::MAX);
        }
    }
    let text_length = graphemes.len();

    if pattern.text == text {
        return FuseResult {
            score: 0.0,
            ranges: vec![0..=text_length - 1],
        };
    }

    let location = FUSE_LOCATION;
    let distance = FUSE_DISTANCE;
    let mut threshold = FUSE_THRESHOLD;

    let mut best_location = index_of(&text, &graphemes, &pattern.text, Some(location));
    let mut match_mask_arr = vec![0u8; text_length];

    let mut index = index_of(&text, &graphemes, &pattern.text, best_location);
    while let Some(i) = index {
        let s = calculate_score(pattern.len, 0, i, location, distance);
        threshold = threshold.min(s);
        best_location = Some(i + pattern.len);
        index = index_of(&text, &graphemes, &pattern.text, best_location);

        // A byte match can start inside a text grapheme (a query opening with ZWJ), leaving fewer
        // graphemes than the pattern has; clamp instead of panicking (Phase-2.1 security review M1).
        let end = (i + pattern.len).min(text_length);
        for slot in &mut match_mask_arr[i..end] {
            *slot = 1;
        }
    }

    let mut score = 1.0;
    let mut bin_max = pattern.len + text_length;
    let mut last_bit_arr: Vec<i64> = Vec::new();
    let text_count = text_length;
    // Each position's alphabet bits, looked up once instead of once per pattern row.
    let mut char_matches: Vec<Option<i64>> = vec![None; text_count];

    for i in 0..pattern.len {
        let mut bin_min = 0usize;
        let mut bin_mid = bin_max;

        while bin_min < bin_mid {
            if calculate_score(pattern.len, i, location, location + bin_mid, distance) <= threshold
            {
                bin_min = bin_mid;
            } else {
                bin_max = bin_mid;
            }
            bin_mid = ((bin_max - bin_min) / 2) + bin_min;
        }

        bin_max = bin_mid;
        let start = 1isize.max(location as isize - bin_mid as isize + 1) as usize;
        let finish = (location + bin_mid).min(text_length) + pattern.len;

        let mut bit_arr = vec![0i64; finish + 2];
        bit_arr[finish + 1] = swift_shl(1, i as i64).wrapping_sub(1);

        for j in (start..=finish).rev() {
            let current_location = j - 1;
            let char_match = if current_location < text_count {
                *char_matches[current_location]
                    .get_or_insert_with(|| pattern.char_match(graphemes[current_location].1))
            } else {
                0
            };

            if char_match != 0 {
                match_mask_arr[current_location] = 1;
            }

            bit_arr[j] = (swift_shl(bit_arr[j + 1], 1) | 1) & char_match;

            if i > 0 {
                bit_arr[j] |=
                    (swift_shl(last_bit_arr[j + 1] | last_bit_arr[j], 1) | 1) | last_bit_arr[j + 1];
            }

            if (bit_arr[j] & pattern.mask) != 0 {
                score = calculate_score(pattern.len, i, location, current_location, distance);
                if score <= threshold {
                    threshold = score;
                    if current_location <= location {
                        break;
                    }
                }
            }
        }

        if calculate_score(pattern.len, i + 1, location, location, distance) > threshold {
            break;
        }

        last_bit_arr = bit_arr;
    }

    FuseResult {
        score,
        ranges: find_ranges(&match_mask_arr),
    }
}

/// Without `\r` (CR LF is one grapheme) every ASCII byte is a grapheme of its own (UAX #29), so
/// the common title skips segmentation (§14, TASK-2.4.2).
fn graphemes_of(text: &str, take: usize) -> Vec<(usize, &str)> {
    if text.is_ascii() && !text.as_bytes().contains(&b'\r') {
        (0..text.len().min(take))
            .map(|i| (i, &text[i..=i]))
            .collect()
    } else {
        text.grapheme_indices(true).take(take).collect()
    }
}

fn calculate_score(pattern_length: usize, e: usize, x: usize, loc: usize, distance: usize) -> f64 {
    let accuracy = (e as f64) / (pattern_length as f64);
    let proximity = x.abs_diff(loc);
    accuracy + ((proximity as f64) / (distance as f64))
}

fn index_of(
    text: &str,
    graphemes: &[(usize, &str)],
    needle: &str,
    position: Option<usize>,
) -> Option<usize> {
    let pos = position?;
    let start_byte = graphemes.get(pos).map_or(text.len(), |&(b, _)| b);
    let rel_byte = text[start_byte..].find(needle)?;
    let match_byte = start_byte + rel_byte;
    let idx = graphemes.partition_point(|&(b, _)| b <= match_byte);
    Some(idx.saturating_sub(1))
}

fn find_ranges(mask: &[u8]) -> Vec<RangeInclusive<usize>> {
    let mut ranges = Vec::new();
    let mut start: isize = -1;
    for (n, &bit) in mask.iter().enumerate() {
        if start == -1 && bit == 1 {
            start = n as isize;
        } else if start != -1 && bit == 0 {
            ranges.push((start as usize)..=(n - 1));
            start = -1;
        }
    }
    if mask.last() == Some(&1) {
        ranges.push((start as usize)..=(mask.len() - 1));
    }
    ranges
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_window_assumes_threshold_times_distance_is_70_at_location_0() {
        assert_eq!(FUSE_LOCATION, 0);
        assert_eq!(FUSE_THRESHOLD * FUSE_DISTANCE as f64, 70.0);
    }

    #[test]
    fn ascii_graphemes_are_what_segmentation_returns() {
        for text in [
            "plain ascii",
            "a\r\nb",
            "\r",
            "tab\tand\x07bell",
            "",
            "\n\n",
        ] {
            let segmented: Vec<(usize, &str)> = text.grapheme_indices(true).collect();
            assert_eq!(graphemes_of(text, usize::MAX), segmented, "{text:?}");
        }
    }

    #[test]
    fn the_window_changes_no_score_and_no_range() {
        let long = |head: &str, tail: &str| format!("{head}{}{tail}", "xy ".repeat(400));
        let texts = [
            long("Quick brown fox ", "end"),
            long("nothing here ", "fox at the very end"),
            long("ﬁle Straße 👨‍👩‍👧‍👦 ", "Straße"),
            long("", "quick"),
            "short fox".to_string(),
        ];
        for query in [
            "fox",
            "quick",
            "qick brwn",
            "straße",
            "end",
            "xy",
            "zz",
            "👨‍👩‍👧‍👦",
        ] {
            let pattern = create_pattern(query).unwrap();
            for text in &texts {
                let windowed = search_windowed(&pattern, text, bitap_window(&pattern));
                let full = search_windowed(&pattern, text, usize::MAX - 1);
                assert_eq!(windowed.score.to_bits(), full.score.to_bits(), "{query:?}");
                assert_eq!(windowed.ranges, full.ranges, "{query:?}");
            }
        }
    }
}
