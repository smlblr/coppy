#![allow(
    clippy::single_range_in_vec_init,
    clippy::unwrap_used,
    clippy::expect_used
)]

use std::time::Instant;

use coppy_core::order::UnknownSetting;
use coppy_core::search::{
    SearchHit, SearchItem, SearchMode, Section, byte_ranges, fold_title, search, search_prepared,
};

fn make_items<'a>(titles: &[&'a str]) -> Vec<SearchItem<'a>> {
    titles
        .iter()
        .enumerate()
        .map(|(idx, &title)| SearchItem {
            id: (idx + 1) as i64,
            title,
            section: Section::Unpinned,
        })
        .collect()
}

#[test]
fn maccy_test_simple_search_lines_15_to_73() {
    let items = make_items(&["foo bar baz", "foo bar zaz", "xxx yyy zzz"]);

    // SearchTests.swift:23
    assert_eq!(
        search("", SearchMode::Exact, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![]
            },
            SearchHit {
                id: 2,
                ranges: vec![]
            },
            SearchHit {
                id: 3,
                ranges: vec![]
            },
        ]
    );

    // SearchTests.swift:28
    assert_eq!(
        search("z", SearchMode::Exact, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![10..11]
            },
            SearchHit {
                id: 2,
                ranges: vec![8..9]
            },
            SearchHit {
                id: 3,
                ranges: vec![8..9]
            },
        ]
    );

    // SearchTests.swift:45
    assert_eq!(
        search("foo", SearchMode::Exact, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..3]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..3]
            },
        ]
    );

    // SearchTests.swift:57
    assert_eq!(
        search("za", SearchMode::Exact, &items),
        vec![SearchHit {
            id: 2,
            ranges: vec![8..10]
        }]
    );

    // SearchTests.swift:64
    assert_eq!(
        search("yyy", SearchMode::Exact, &items),
        vec![SearchHit {
            id: 3,
            ranges: vec![4..7]
        }]
    );

    // SearchTests.swift:71
    assert_eq!(search("fbb", SearchMode::Exact, &items), vec![]);

    // SearchTests.swift:72
    assert_eq!(search("m", SearchMode::Exact, &items), vec![]);
}

#[test]
fn maccy_test_regexp_search_lines_159_to_232() {
    let items = make_items(&["foo bar baz", "foo bar zaz", "xxx yyy zzz"]);

    // SearchTests.swift:167
    assert_eq!(
        search("", SearchMode::Regexp, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![]
            },
            SearchHit {
                id: 2,
                ranges: vec![]
            },
            SearchHit {
                id: 3,
                ranges: vec![]
            },
        ]
    );

    // SearchTests.swift:172
    assert_eq!(
        search("z+", SearchMode::Regexp, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![10..11]
            },
            SearchHit {
                id: 2,
                ranges: vec![8..9]
            },
            SearchHit {
                id: 3,
                ranges: vec![8..11]
            },
        ]
    );

    // SearchTests.swift:189
    assert_eq!(
        search("z*", SearchMode::Regexp, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..0]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..0]
            },
            SearchHit {
                id: 3,
                ranges: vec![0..0]
            },
        ]
    );

    // SearchTests.swift:206
    assert_eq!(
        search("^foo", SearchMode::Regexp, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..3]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..3]
            },
        ]
    );

    // SearchTests.swift:216
    assert_eq!(
        search(" za", SearchMode::Regexp, &items),
        vec![SearchHit {
            id: 2,
            ranges: vec![7..10]
        }]
    );

    // SearchTests.swift:223
    assert_eq!(
        search("[y]+", SearchMode::Regexp, &items),
        vec![SearchHit {
            id: 3,
            ranges: vec![4..7]
        }]
    );

    // SearchTests.swift:230
    assert_eq!(search("fbb", SearchMode::Regexp, &items), vec![]);

    // SearchTests.swift:231
    assert_eq!(search("m", SearchMode::Regexp, &items), vec![]);
}

#[test]
fn empty_query_returns_all_items_in_input_order_without_ranges_in_all_modes() {
    let items = vec![
        SearchItem {
            id: 10,
            title: "pinned one",
            section: Section::Pinned,
        },
        SearchItem {
            id: 20,
            title: "unpinned two",
            section: Section::Unpinned,
        },
    ];
    let expected = vec![
        SearchHit {
            id: 10,
            ranges: vec![],
        },
        SearchHit {
            id: 20,
            ranges: vec![],
        },
    ];

    for mode in [
        SearchMode::Exact,
        SearchMode::Fuzzy,
        SearchMode::Regexp,
        SearchMode::Mixed,
    ] {
        assert_eq!(search("", mode, &items), expected);
    }
}

#[test]
fn exact_first_occurrence_case_folding_and_grapheme_boundaries() {
    let items = make_items(&["abcabc"]);
    assert_eq!(
        search("bc", SearchMode::Exact, &items),
        vec![SearchHit {
            id: 1,
            ranges: vec![1..3]
        }]
    );

    // Full folding (C-018): 'ß' folds to "ss", so STRASSE matches, and the range is the whole 'ß'.
    let strasse = make_items(&["Straße"]);
    assert_eq!(
        search("STRASSE", SearchMode::Exact, &strasse),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..6]
        }]
    );
    assert_eq!(
        search("ss", SearchMode::Exact, &strasse),
        vec![SearchHit {
            id: 1,
            ranges: vec![4..5]
        }]
    );

    // 's' would end inside 'ß''s two-character fold, so it does not match (C-018).
    let sharp_s_only = make_items(&["aß"]);
    assert_eq!(search("s", SearchMode::Exact, &sharp_s_only), vec![]);

    // A ligature folds to its letters: 'ﬁ' (U+FB01) -> "fi" (C-018).
    let ligature = make_items(&["\u{FB01}le"]);
    assert_eq!(
        search("FI", SearchMode::Exact, &ligature),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..1]
        }]
    );

    let capital_eszett = make_items(&["Stra\u{1E9E}e"]);
    assert_eq!(
        search("straße", SearchMode::Exact, &capital_eszett),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..6]
        }]
    );
    assert_eq!(
        search("\u{1E9E}", SearchMode::Exact, &strasse),
        vec![SearchHit {
            id: 1,
            ranges: vec![4..5]
        }]
    );

    // Cherokee small letters fold to uppercase in CaseFolding.txt (opposite of to_lowercase).
    let cherokee = make_items(&["\u{13F8}"]);
    assert_eq!(
        search("\u{13F0}", SearchMode::Exact, &cherokee),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..1]
        }]
    );

    let greek = make_items(&["λόγος"]);
    assert_eq!(
        search("Σ", SearchMode::Exact, &greek),
        vec![SearchHit {
            id: 1,
            ranges: vec![4..5]
        }]
    );

    // Full folding is locale-independent: 'I' -> 'i'; 'İ' folds to "i\u{0307}" (one grapheme), so a
    // bare 'i' still does not match it, and 'ı' folds to itself (C-018).
    let turkish_items = make_items(&["I", "i", "İ", "ı"]);
    assert_eq!(
        search("i", SearchMode::Exact, &turkish_items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..1]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..1]
            },
        ]
    );
    assert_eq!(
        search("I", SearchMode::Exact, &turkish_items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..1]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..1]
            },
        ]
    );
    assert_eq!(
        search("İ", SearchMode::Exact, &turkish_items),
        vec![SearchHit {
            id: 3,
            ranges: vec![0..1]
        }]
    );
    assert_eq!(
        search("ı", SearchMode::Exact, &turkish_items),
        vec![SearchHit {
            id: 4,
            ranges: vec![0..1]
        }]
    );
    // The full fold of 'İ' is "i\u{0307}" as one grapheme, so the query that spells it out matches.
    assert_eq!(
        search("i\u{0307}", SearchMode::Exact, &turkish_items),
        vec![SearchHit {
            id: 3,
            ranges: vec![0..1]
        }]
    );

    let decomposed_only = make_items(&["caf\u{0065}\u{0301}"]);
    assert_eq!(search("e", SearchMode::Exact, &decomposed_only), vec![]);

    let decomposed_then_plain = make_items(&["\u{0065}\u{0301}e"]);
    assert_eq!(
        search("e", SearchMode::Exact, &decomposed_then_plain),
        vec![SearchHit {
            id: 1,
            ranges: vec![1..2]
        }]
    );

    let zwj = make_items(&["a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}b"]);
    assert_eq!(
        search("b", SearchMode::Exact, &zwj),
        vec![SearchHit {
            id: 1,
            ranges: vec![2..3]
        }]
    );

    let crlf_and_multi = make_items(&["a\r\nb", "αβ αγ", "αβαβ"]);
    assert_eq!(
        search("b", SearchMode::Exact, &crlf_and_multi),
        vec![SearchHit {
            id: 1,
            ranges: vec![2..3]
        }]
    );
    assert_eq!(
        search("αγ", SearchMode::Exact, &crlf_and_multi),
        vec![SearchHit {
            id: 2,
            ranges: vec![3..5]
        }]
    );
    assert_eq!(
        search("αβ", SearchMode::Exact, &crlf_and_multi),
        vec![
            SearchHit {
                id: 2,
                ranges: vec![0..2]
            },
            SearchHit {
                id: 3,
                ranges: vec![0..2]
            },
        ]
    );
}

#[test]
fn regexp_case_sensitivity_first_match_invalid_empty_and_grapheme_widening() {
    let items = make_items(&["foo foo", "bbb", "a\u{0301}b"]);

    assert_eq!(search("Foo", SearchMode::Regexp, &items), vec![]);
    assert_eq!(
        search("foo", SearchMode::Regexp, &items),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..3]
        }]
    );
    assert_eq!(search("(", SearchMode::Regexp, &items), vec![]);

    let bbb_only = make_items(&["bbb"]);
    assert_eq!(
        search("a*", SearchMode::Regexp, &bbb_only),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..0]
        }]
    );

    let combining = make_items(&["x a\u{0301} y"]);
    assert_eq!(
        search("a", SearchMode::Regexp, &combining),
        vec![SearchHit {
            id: 1,
            ranges: vec![2..3]
        }]
    );
    assert_eq!(
        search("\u{0301}", SearchMode::Regexp, &combining),
        vec![SearchHit {
            id: 1,
            ranges: vec![2..3]
        }]
    );
}

#[test]
fn maccy_test_fuzzy_search_lines_75_to_157() {
    let titles = ["foo bar baz", "foo bar zaz", "xxx yyy zzz"];
    let items = make_items(&titles);

    let assert_score = |query: &str, title_idx: usize, expected: f64| {
        let pat = coppy_core::search::fuse::create_pattern(query);
        let res = coppy_core::search::fuse::search(pat.as_ref(), titles[title_idx]).unwrap();
        assert!(
            (res.score - expected).abs() < 1e-9,
            "query={query:?} title_idx={title_idx}: expected {expected}, got {}",
            res.score
        );
    };

    // SearchTests.swift:83
    assert_eq!(
        search("", SearchMode::Fuzzy, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![]
            },
            SearchHit {
                id: 2,
                ranges: vec![]
            },
            SearchHit {
                id: 3,
                ranges: vec![]
            },
        ]
    );

    // SearchTests.swift:88
    assert_eq!(
        search("z", SearchMode::Fuzzy, &items),
        vec![
            SearchHit {
                id: 2,
                ranges: vec![8..9, 10..11]
            },
            SearchHit {
                id: 3,
                ranges: vec![8..11]
            },
            SearchHit {
                id: 1,
                ranges: vec![10..11]
            },
        ]
    );
    assert_score("z", 1, 0.08);
    assert_score("z", 2, 0.08);
    assert_score("z", 0, 0.1);

    // SearchTests.swift:105
    assert_eq!(
        search("foo", SearchMode::Fuzzy, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..3]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..3]
            },
        ]
    );
    assert_score("foo", 0, 0.0);
    assert_score("foo", 1, 0.0);

    // SearchTests.swift:117
    assert_eq!(
        search("za", SearchMode::Fuzzy, &items),
        vec![
            SearchHit {
                id: 2,
                ranges: vec![5..6, 8..10]
            },
            SearchHit {
                id: 1,
                ranges: vec![5..6, 9..11]
            },
            SearchHit {
                id: 3,
                ranges: vec![8..11]
            },
        ]
    );
    assert_score("za", 1, 0.08);
    assert_score("za", 0, 0.54);
    assert_score("za", 2, 0.58);

    // SearchTests.swift:134
    assert_eq!(
        search("yyy", SearchMode::Fuzzy, &items),
        vec![SearchHit {
            id: 3,
            ranges: vec![4..7]
        }]
    );
    assert_score("yyy", 2, 0.04);

    // SearchTests.swift:141
    assert_eq!(
        search("fbb", SearchMode::Fuzzy, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..1, 4..5, 8..9]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..1, 4..5]
            },
        ]
    );
    assert_score("fbb", 0, 0.6666666666666666);
    assert_score("fbb", 1, 0.6666666666666666);

    // SearchTests.swift:156
    assert_eq!(search("m", SearchMode::Fuzzy, &items), vec![]);

    assert_eq!(
        search("foo bar baz", SearchMode::Fuzzy, &items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..11]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..11]
            },
        ]
    );
    assert!(coppy_core::search::fuse::create_pattern("").is_none());
    assert_eq!(coppy_core::search::fuse::search(None, "foo"), None);
}

#[test]
fn mixed_fallthrough_is_global_across_sections() {
    let items = vec![
        SearchItem {
            id: 1,
            title: "foo",
            section: Section::Pinned,
        },
        SearchItem {
            id: 2,
            title: "f.o",
            section: Section::Unpinned,
        },
    ];
    assert_eq!(
        search("f.o", SearchMode::Mixed, &items),
        vec![SearchHit {
            id: 2,
            ranges: vec![0..3]
        }]
    );

    let only_regexp = make_items(&["foo", "bar"]);
    assert_eq!(
        search("f.o", SearchMode::Mixed, &only_regexp),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..3]
        }]
    );

    let maccy_items = make_items(&["foo bar baz", "foo bar zaz", "xxx yyy zzz"]);
    assert_eq!(
        search("fbb", SearchMode::Mixed, &maccy_items),
        vec![
            SearchHit {
                id: 1,
                ranges: vec![0..1, 4..5, 8..9]
            },
            SearchHit {
                id: 2,
                ranges: vec![0..1, 4..5]
            },
        ]
    );
    assert_eq!(search("m", SearchMode::Mixed, &maccy_items), vec![]);
}

#[test]
fn sections_preserve_pinned_and_unpinned_partition_in_both_orders() {
    let pinned_first = vec![
        SearchItem {
            id: 1,
            title: "alpha",
            section: Section::Pinned,
        },
        SearchItem {
            id: 2,
            title: "match pin",
            section: Section::Pinned,
        },
        SearchItem {
            id: 3,
            title: "match unpinned 1",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 4,
            title: "beta",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 5,
            title: "match unpinned 2",
            section: Section::Unpinned,
        },
    ];
    let hits = search("match", SearchMode::Exact, &pinned_first);
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), vec![2, 3, 5]);

    let unpinned_first = vec![
        SearchItem {
            id: 3,
            title: "match unpinned 1",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 4,
            title: "beta",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 5,
            title: "match unpinned 2",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 1,
            title: "alpha",
            section: Section::Pinned,
        },
        SearchItem {
            id: 2,
            title: "match pin",
            section: Section::Pinned,
        },
    ];
    let hits_bottom = search("match", SearchMode::Exact, &unpinned_first);
    assert_eq!(
        hits_bottom.iter().map(|h| h.id).collect::<Vec<_>>(),
        vec![3, 5, 2]
    );

    let fuzzy_sections = vec![
        SearchItem {
            id: 10,
            title: "foo bar baz",
            section: Section::Pinned,
        },
        SearchItem {
            id: 20,
            title: "foo bar zaz",
            section: Section::Pinned,
        },
        SearchItem {
            id: 30,
            title: "foo bar baz",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 40,
            title: "foo bar zaz",
            section: Section::Unpinned,
        },
        SearchItem {
            id: 50,
            title: "xxx yyy zzz",
            section: Section::Unpinned,
        },
    ];
    let fuzzy_hits = search("z", SearchMode::Fuzzy, &fuzzy_sections);
    assert_eq!(
        fuzzy_hits.iter().map(|h| h.id).collect::<Vec<_>>(),
        vec![20, 10, 40, 50, 30]
    );
}

#[test]
fn highlight_cut_truncates_crossing_500_and_drops_at_or_beyond_500() {
    let crossing_title = format!("{}needle{}", "a".repeat(498), "b".repeat(96));
    assert_eq!(crossing_title.chars().count(), 600);
    let crossing_items = make_items(&[&crossing_title]);
    assert_eq!(
        search("needle", SearchMode::Exact, &crossing_items),
        vec![SearchHit {
            id: 1,
            ranges: vec![498..500]
        }]
    );

    let beyond_title = format!("{}needle{}", "a".repeat(520), "b".repeat(74));
    assert_eq!(beyond_title.chars().count(), 600);
    let beyond_items = make_items(&[&beyond_title]);
    assert_eq!(
        search("needle", SearchMode::Exact, &beyond_items),
        vec![SearchHit {
            id: 1,
            ranges: vec![]
        }]
    );
}

#[test]
fn byte_ranges_maps_grapheme_offsets_to_utf8_byte_offsets() {
    let title = "a\u{0065}\u{0301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}z";
    assert_eq!(
        byte_ranges(title, &[]),
        Vec::<std::ops::Range<usize>>::new()
    );

    let br = byte_ranges(title, &[0..1, 1..2, 2..3, 3..4, 1..3]);
    assert_eq!(title.get(br[0].clone()), Some("a"));
    assert_eq!(title.get(br[1].clone()), Some("\u{0065}\u{0301}"));
    assert_eq!(
        title.get(br[2].clone()),
        Some("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}")
    );
    assert_eq!(title.get(br[3].clone()), Some("z"));
    assert_eq!(
        title.get(br[4].clone()),
        Some("\u{0065}\u{0301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}")
    );
}

#[test]
fn search_mode_from_setting_parses_known_and_rejects_unknown() {
    assert_eq!(SearchMode::from_setting("exact"), Ok(SearchMode::Exact));
    assert_eq!(SearchMode::from_setting("fuzzy"), Ok(SearchMode::Fuzzy));
    assert_eq!(SearchMode::from_setting("regexp"), Ok(SearchMode::Regexp));
    assert_eq!(SearchMode::from_setting("mixed"), Ok(SearchMode::Mixed));
    assert_eq!(
        SearchMode::from_setting("invalid"),
        Err(UnknownSetting("invalid".to_owned()))
    );
}

#[test]
#[ignore = "timing report; §14's verdicts come from scripts/measure-popup.sh"]
fn timing_10020_titles_exact_and_regexp() {
    let owned: Vec<String> = (0..10_020)
        .map(|i| format!("clipboard history entry number {i} with some extra text payload"))
        .collect();
    let items: Vec<SearchItem<'_>> = owned
        .iter()
        .enumerate()
        .map(|(i, s)| SearchItem {
            id: (i + 1) as i64,
            title: s.as_str(),
            section: if i < 20 {
                Section::Pinned
            } else {
                Section::Unpinned
            },
        })
        .collect();

    let t0 = Instant::now();
    let exact_hits = search("entry number 999", SearchMode::Exact, &items);
    let exact_elapsed = t0.elapsed();

    let t1 = Instant::now();
    let regexp_hits = search("entry number 999[0-9]", SearchMode::Regexp, &items);
    let regexp_elapsed = t1.elapsed();

    let t2 = Instant::now();
    let fuzzy_hits = search("entry 999", SearchMode::Fuzzy, &items);
    let fuzzy_elapsed = t2.elapsed();

    assert_eq!(exact_hits.len(), 11);
    assert_eq!(regexp_hits.len(), 10);
    assert!(!fuzzy_hits.is_empty());
    eprintln!(
        "10,020 titles: exact={exact_elapsed:?}, regexp={regexp_elapsed:?}, fuzzy={fuzzy_elapsed:?}"
    );
}

// Phase-2.1 review: the 500-grapheme cut applies in every mode, and a match starting exactly at
// grapheme 500 is dropped.
#[test]
fn highlight_cut_applies_to_regexp_and_fuzzy_and_drops_a_match_at_exactly_500() {
    let at_500 = format!("{}needle", "a".repeat(500));
    let items = make_items(&[&at_500]);
    assert_eq!(
        search("needle", SearchMode::Exact, &items),
        vec![SearchHit {
            id: 1,
            ranges: vec![]
        }]
    );
    assert_eq!(
        search("needle", SearchMode::Regexp, &items),
        vec![SearchHit {
            id: 1,
            ranges: vec![]
        }]
    );

    let crossing = format!("{}needle", "a".repeat(498));
    let crossing_items = make_items(&[&crossing]);
    assert_eq!(
        search("needle", SearchMode::Regexp, &crossing_items),
        vec![SearchHit {
            id: 1,
            ranges: vec![498..500]
        }]
    );

    // Fuse marks every exact occurrence, so the second one at grapheme 500 must be cut.
    let twice = format!("needle{}needle", "x".repeat(494));
    let twice_items = make_items(&[&twice]);
    assert_eq!(
        search("needle", SearchMode::Fuzzy, &twice_items),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..6]
        }]
    );
}

// Phase-2.1 security review M1: a query whose first grapheme merges into a title grapheme used to
// slice past the end of the match mask and panic.
#[test]
fn fuzzy_query_starting_inside_a_title_grapheme_does_not_panic() {
    let family = make_items(&["\u{1F468}\u{200D}\u{1F466}"]);
    let _ = search("\u{200D}\u{1F466}", SearchMode::Fuzzy, &family);
    let heart = make_items(&["\u{2764}\u{FE0F}\u{200D}\u{1F525}"]);
    let _ = search("\u{FE0F}\u{200D}\u{1F525}", SearchMode::Fuzzy, &heart);
    let _ = search("\u{FE0F}\u{200D}\u{1F525}", SearchMode::Mixed, &heart);
}

// Phase-2.1 security review M2: past 64 graphemes only an identical title can match (Swift's
// smart shift zeroes the Bitap mask), and the result must not depend on the long-query shortcut.
#[test]
fn fuzzy_query_longer_than_64_graphemes_matches_only_an_identical_title() {
    let long = "x".repeat(70);
    let other = format!("{}y", "x".repeat(69));
    let items = make_items(&[&long, &other]);
    assert_eq!(
        search(&long, SearchMode::Fuzzy, &items),
        vec![SearchHit {
            id: 1,
            ranges: vec![0..70]
        }]
    );
    let pasted = "lorem ipsum ".repeat(420);
    let titles: Vec<String> = (0..1_000).map(|n| format!("title {n} lorem")).collect();
    let refs: Vec<&str> = titles.iter().map(String::as_str).collect();
    assert!(search(&pasted, SearchMode::Fuzzy, &make_items(&refs)).is_empty());
}

// Phase-2.1 security review L2: titles and queries never reach a Debug string.
#[test]
fn search_item_and_pattern_debug_hide_titles_and_queries() {
    let item = SearchItem {
        id: 7,
        title: "SECRET-TITLE",
        section: Section::Pinned,
    };
    assert!(!format!("{item:?}").contains("SECRET-TITLE"));
    let pattern = coppy_core::search::fuse::create_pattern("SECRET-QUERY").unwrap();
    let rendered = format!("{pattern:?}").to_lowercase();
    assert!(!rendered.contains("secret"), "{rendered}");
}

#[test]
fn prepared_folds_give_the_same_hits_as_folding_per_search() {
    // TASK-2.4.2: the cached-fold reject and the early-stopping fold must not change a single hit.
    let titles = [
        "Straße und STRASSE",
        "aßss",
        "e\u{301}cole école ÉCOLE",
        "👨‍👩‍👧‍👦 family 👨‍👩‍👧‍👦",
        "Türkçe İstanbul ıi",
        "ﬁle ﬁnal FILE",
        "plain ascii line",
        "no match here at all",
        "x".repeat(700)
            .as_str()
            .chars()
            .chain("Straße".chars())
            .collect::<String>()
            .leak(),
    ];
    let items: Vec<SearchItem<'_>> = titles
        .iter()
        .enumerate()
        .map(|(i, t)| SearchItem {
            id: i as i64 + 1,
            title: t,
            section: Section::Unpinned,
        })
        .collect();
    let folded: Vec<_> = titles.iter().map(|t| fold_title(t)).collect();
    for query in [
        "ss", "s", "straße", "STRASSE", "é", "e", "\u{301}", "école", "👩", "family", "i̇", "İ",
        "fi", "file", "ascii", "zzz", "xx", "xs", "xst", "x+S", "ı", "c.l", "^",
    ] {
        for mode in [SearchMode::Exact, SearchMode::Mixed, SearchMode::Regexp] {
            assert_eq!(
                search_prepared(query, mode, &items, Some(&folded)),
                search(query, mode, &items),
                "query {query:?} mode {mode:?}"
            );
        }
    }
    // A match that only completes after more graphemes were folded, behind a rejected one.
    let late = [SearchItem {
        id: 1,
        title: "sßs",
        section: Section::Unpinned,
    }];
    let hits = search_prepared("sss", SearchMode::Exact, &late, Some(&[fold_title("sßs")]));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].ranges, vec![0..2]);
    // The flags that pick the counting shortcuts.
    assert!(fold_title("plain ascii").one_to_one);
    assert!(fold_title("Türkçe ıi").one_to_one);
    let sharp = fold_title("Straße");
    assert!(sharp.single_char_graphemes && !sharp.one_to_one);
    let accent = fold_title("e\u{301}cole");
    assert!(!accent.single_char_graphemes && !accent.one_to_one);
    assert!(format!("{sharp:?}").contains("len: 7"));
}

#[test]
fn regexp_search_rejects_oversized_patterns() {
    let items = make_items(&["aaaa", "hello"]);
    let too_long = "a".repeat(coppy_core::rules::MAX_PATTERN_CHARS + 1);
    assert!(search(&too_long, SearchMode::Regexp, &items).is_empty());
    // Compiles under the regex crate's default 10 MiB limit, not under our 1 MiB limit.
    assert!(search(r"\pL{100}", SearchMode::Regexp, &items).is_empty());
    assert_eq!(search("hel+", SearchMode::Regexp, &items).len(), 1);
}
