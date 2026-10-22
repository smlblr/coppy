#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;

use linuxxy_core::select::{
    Action, Modifiers, OfferEntry, OfferSource, action_for, gnome_copied_files, write_back_offer,
};
use linuxxy_core::store::{StoredContent, StoredItem};

fn item_with(contents: Vec<(&str, &[u8])>) -> StoredItem {
    StoredItem {
        id: 1,
        application: None,
        first_copied_at: 1_000,
        last_copied_at: 1_000,
        number_of_copies: 1,
        pin: None,
        title: "t".to_string(),
        title_is_alias: false,
        contents: contents
            .into_iter()
            .map(|(mime, bytes)| StoredContent {
                mime_type: mime.to_string(),
                hash: *blake3::hash(bytes).as_bytes(),
                size: bytes.len() as i64,
                value: Some(bytes.to_vec()),
            })
            .collect(),
    }
}

#[test]
fn twenty_defined_cells_match_section_5_7_verbatim() {
    let none = Modifiers {
        ctrl: false,
        alt: false,
        shift: false,
    };
    let ctrl = Modifiers {
        ctrl: true,
        alt: false,
        shift: false,
    };
    let alt = Modifiers {
        ctrl: false,
        alt: true,
        shift: false,
    };
    let alt_shift = Modifiers {
        ctrl: false,
        alt: true,
        shift: true,
    };
    let ctrl_shift = Modifiers {
        ctrl: true,
        alt: false,
        shift: true,
    };

    let copy = Action {
        copy: true,
        paste: false,
        plain: false,
    };
    let copy_plain = Action {
        copy: true,
        paste: false,
        plain: true,
    };
    let paste = Action {
        copy: true,
        paste: true,
        plain: false,
    };
    let paste_plain = Action {
        copy: true,
        paste: true,
        plain: true,
    };

    let rows: &[(Modifiers, [Action; 4])] = &[
        (none, [copy, copy_plain, paste, paste_plain]),
        (ctrl, [copy, copy, paste, paste_plain]),
        (alt, [paste, paste_plain, copy, copy]),
        (alt_shift, [paste_plain, paste, copy, copy]),
        (ctrl_shift, [copy, copy, paste_plain, paste]),
    ];

    let cells = [(false, false), (false, true), (true, false), (true, true)];
    for (mods, expected) in rows {
        for (idx, &(pbd, rfd)) in cells.iter().enumerate() {
            let actual = action_for(*mods, pbd, rfd);
            assert_eq!(actual, expected[idx], "mods={mods:?} pbd={pbd} rfd={rfd}");
            assert!(actual.copy);
        }
    }
}

#[test]
fn undefined_modifier_combinations_fall_back_to_copy() {
    let undefined = [
        Modifiers {
            ctrl: false,
            alt: false,
            shift: true,
        },
        Modifiers {
            ctrl: true,
            alt: true,
            shift: false,
        },
        Modifiers {
            ctrl: true,
            alt: true,
            shift: true,
        },
    ];
    for mods in undefined {
        for pbd in [false, true] {
            for rfd in [false, true] {
                let actual = action_for(mods, pbd, rfd);
                assert_eq!(
                    actual,
                    Action {
                        copy: true,
                        paste: false,
                        plain: false,
                    },
                    "mods={mods:?} pbd={pbd} rfd={rfd}"
                );
                assert!(actual.copy);
            }
        }
    }
}

#[test]
fn offer_for_plain_text_item_has_the_two_mime_names_then_marker() {
    let item = item_with(vec![("text/plain;charset=utf-8", b"hello")]);
    let offer = write_back_offer(&item, false);
    // C-032: no X11 names — the XWayland bridge maps UTF8_STRING and STRING itself.
    let expected = ["text/plain;charset=utf-8", "text/plain"];
    assert_eq!(offer.len(), 3);
    for (entry, &name) in offer[..2].iter().zip(&expected) {
        assert_eq!(entry.mime_type, name);
        assert_eq!(
            entry.source,
            OfferSource::Stored {
                mime_type: "text/plain;charset=utf-8".to_string()
            }
        );
    }
    assert_eq!(
        offer[2],
        OfferEntry {
            mime_type: "application/x-linuxxy".to_string(),
            source: OfferSource::Marker,
        }
    );
}

#[test]
fn offer_for_rich_text_includes_aliases_and_filters_to_plain_when_requested() {
    let item = item_with(vec![
        ("text/html", b"<b>hi</b>"),
        ("text/plain;charset=utf-8", b"hi"),
        ("text/rtf", br"{\rtf1 hi}"),
    ]);
    let full = write_back_offer(&item, false);
    let names: Vec<&str> = full.iter().map(|e| e.mime_type.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "text/html",
            "text/plain;charset=utf-8",
            "text/plain",
            "text/rtf",
            "application/rtf",
            "application/x-linuxxy",
        ]
    );
    assert_eq!(
        full[3].source,
        OfferSource::Stored {
            mime_type: "text/rtf".to_string()
        }
    );

    let plain_only = write_back_offer(&item, true);
    let plain_names: Vec<&str> = plain_only.iter().map(|e| e.mime_type.as_str()).collect();
    assert_eq!(
        plain_names,
        vec![
            "text/plain;charset=utf-8",
            "text/plain",
            "application/x-linuxxy",
        ]
    );

    // Also test stored `application/rtf` so both RTF names resolve to the stored row.
    let app_rtf = item_with(vec![("application/rtf", br"{\rtf1 hi}")]);
    let app_rtf_offer = write_back_offer(&app_rtf, false);
    let app_rtf_names: Vec<&str> = app_rtf_offer.iter().map(|e| e.mime_type.as_str()).collect();
    assert_eq!(
        app_rtf_names,
        vec!["application/rtf", "text/rtf", "application/x-linuxxy"]
    );
}

#[test]
fn offer_for_image_item_is_unchanged_by_plain() {
    let item = item_with(vec![("image/png", b"\x89PNG")]);
    let normal = write_back_offer(&item, false);
    let plain = write_back_offer(&item, true);
    assert_eq!(normal, plain);
    assert_eq!(
        normal,
        vec![
            OfferEntry {
                mime_type: "image/png".to_string(),
                source: OfferSource::Stored {
                    mime_type: "image/png".to_string(),
                },
            },
            OfferEntry {
                mime_type: "application/x-linuxxy".to_string(),
                source: OfferSource::Marker,
            },
        ]
    );
}

#[test]
fn offer_for_files_item_derives_gnome_and_kde_aliases_without_trailing_newline() {
    let item = item_with(vec![("text/uri-list", b"file:///a\r\nfile:///b\r\n")]);
    let offer = write_back_offer(&item, false);
    assert_eq!(
        offer,
        vec![
            OfferEntry {
                mime_type: "text/uri-list".to_string(),
                source: OfferSource::Stored {
                    mime_type: "text/uri-list".to_string(),
                },
            },
            OfferEntry {
                mime_type: "x-special/gnome-copied-files".to_string(),
                source: OfferSource::Derived(b"copy\nfile:///a\nfile:///b".to_vec()),
            },
            OfferEntry {
                mime_type: "application/x-kde-cutselection".to_string(),
                source: OfferSource::Derived(b"0".to_vec()),
            },
            OfferEntry {
                mime_type: "application/x-linuxxy".to_string(),
                source: OfferSource::Marker,
            },
        ]
    );

    let with_comment = item_with(vec![("text/uri-list", b"# comment\r\nfile:///a\r\n")]);
    let comment_offer = write_back_offer(&with_comment, true);
    assert_eq!(
        comment_offer[1],
        OfferEntry {
            mime_type: "x-special/gnome-copied-files".to_string(),
            source: OfferSource::Derived(b"copy\nfile:///a".to_vec()),
        }
    );
}

#[test]
fn extra_stored_types_are_offered_and_dropped_under_plain_with_unique_names() {
    let item = item_with(vec![
        ("text/plain;charset=utf-8", b"hello"),
        ("chromium/x-source-url", b"https://example.com"),
        ("chromium/x-source-url", b"https://duplicate.example.com"),
        ("application/x-linuxxy", b"ignored"),
    ]);
    let full = write_back_offer(&item, false);
    let seen: HashSet<&str> = full.iter().map(|e| e.mime_type.as_str()).collect();
    assert_eq!(seen.len(), full.len());
    assert!(seen.contains("chromium/x-source-url"));
    assert_eq!(
        full.last().unwrap(),
        &OfferEntry {
            mime_type: "application/x-linuxxy".to_string(),
            source: OfferSource::Marker,
        }
    );

    let plain = write_back_offer(&item, true);
    let plain_seen: HashSet<&str> = plain.iter().map(|e| e.mime_type.as_str()).collect();
    assert!(!plain_seen.contains("chromium/x-source-url"));
    assert_eq!(plain_seen.len(), plain.len());
}

// Phase-2.1 security review L5: a uri-list whose bytes were not loaded (a blob, or an item read
// without values) must not become an empty `gnome-copied-files`; the app derives it on request.
#[test]
fn files_alias_without_loaded_bytes_is_derived_on_request_not_empty() {
    let mut item = item_with(vec![("text/uri-list", b"file:///a\r\n")]);
    item.contents[0].value = None;
    let offer = write_back_offer(&item, false);
    let copied = offer
        .iter()
        .find(|entry| entry.mime_type == "x-special/gnome-copied-files")
        .unwrap();
    assert_eq!(
        copied.source,
        OfferSource::GnomeCopiedFilesFrom {
            mime_type: "text/uri-list".to_string()
        }
    );
    assert_eq!(
        gnome_copied_files(b"file:///a\r\n"),
        b"copy\nfile:///a".to_vec()
    );
}

// Phase-2.1 security review L2: file URIs never reach a Debug string.
#[test]
fn offer_debug_shows_sizes_not_uris() {
    let item = item_with(vec![("text/uri-list", b"file:///home/SECRET-PATH\r\n")]);
    let rendered = format!("{:?}", write_back_offer(&item, false));
    assert!(!rendered.contains("SECRET-PATH"), "{rendered}");
}

#[test]
fn every_offer_source_variant_has_a_redacted_debug() {
    let rendered = format!(
        "{:?} {:?} {:?} {:?}",
        OfferSource::Stored {
            mime_type: "text/html".to_string()
        },
        OfferSource::Derived(b"SECRET-BYTES".to_vec()),
        OfferSource::GnomeCopiedFilesFrom {
            mime_type: "text/uri-list".to_string()
        },
        OfferSource::Marker,
    );
    assert_eq!(
        rendered,
        "Stored { mime_type: \"text/html\" } Derived { size: 12 } \
         GnomeCopiedFilesFrom { mime_type: \"text/uri-list\" } Marker"
    );
}

#[test]
fn offer_leaves_x11_target_names_to_the_xwayland_bridge() {
    // C-032: a stored X11 name such as Firefox's COMPOUND_TEXT is not re-offered.
    let item = item_with(vec![
        ("text/plain;charset=utf-8", b"hi"),
        ("COMPOUND_TEXT", b"hi"),
        ("text/x-moz-url-priv", b"https://example.org"),
    ]);
    let names: Vec<String> = write_back_offer(&item, false)
        .into_iter()
        .map(|e| e.mime_type)
        .collect();
    assert_eq!(
        names,
        vec![
            "text/plain;charset=utf-8",
            "text/plain",
            "text/x-moz-url-priv",
            "application/x-linuxxy"
        ]
    );
}

/// C-035: an item captured before Qt's raw image was dropped still pastes as its PNG only.
#[test]
fn a_stored_qt_raw_image_is_never_offered() {
    let item = item_with(vec![
        ("image/png", b"png"),
        ("application/x-qt-image", b"raw"),
    ]);
    let names: Vec<String> = write_back_offer(&item, false)
        .into_iter()
        .map(|e| e.mime_type)
        .collect();
    assert_eq!(names, ["image/png", "application/x-linuxxy"]);
}
