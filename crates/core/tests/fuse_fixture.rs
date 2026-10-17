#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::ops::RangeInclusive;
use std::path::PathBuf;

use linuxxy_core::search::fuse::{create_pattern, search, truncate_to_fuzzy_limit};
use serde_json::Value;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/fuse")
}

#[test]
fn fuse_port_matches_fuse_swift_1_4_0_fixture_to_1e_9() {
    let dir = fixture_dir();
    let inputs: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("inputs.json")).unwrap()).unwrap();
    let expected: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("expected.json")).unwrap()).unwrap();

    let titles: Vec<&str> = inputs["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let queries: Vec<&str> = inputs["queries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();

    let pairs = expected["pairs"].as_array().unwrap();
    assert!(
        pairs.len() >= 200,
        "expected at least 200 pairs, got {}",
        pairs.len()
    );

    for pair in pairs {
        let t_idx = pair["title_index"].as_u64().unwrap() as usize;
        let q_idx = pair["query_index"].as_u64().unwrap() as usize;
        let raw_title = titles[t_idx];
        let query = queries[q_idx];

        let pattern = create_pattern(query);
        let candidate = truncate_to_fuzzy_limit(raw_title);
        let actual = search(pattern.as_ref(), candidate);

        match (&pair["score"], actual) {
            (Value::Null, None) => {
                assert!(
                    pair["ranges"].as_array().unwrap().is_empty(),
                    "null score must have empty ranges at (title={t_idx}, query={q_idx})"
                );
            }
            (Value::Number(n), Some(res)) => {
                let exp_score = n.as_f64().unwrap();
                let diff = (res.score - exp_score).abs();
                assert!(
                    diff < 1e-9,
                    "score mismatch at (title={t_idx}, query={q_idx}): expected {exp_score}, got {} (diff={diff})",
                    res.score
                );
                let exp_ranges: Vec<RangeInclusive<usize>> = pair["ranges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| {
                        let arr = r.as_array().unwrap();
                        (arr[0].as_u64().unwrap() as usize)..=(arr[1].as_u64().unwrap() as usize)
                    })
                    .collect();
                assert_eq!(
                    res.ranges, exp_ranges,
                    "range mismatch at (title={t_idx}, query={q_idx})"
                );
            }
            (exp, act) => {
                panic!(
                    "hit/miss mismatch at (title={t_idx} {:?}, query={q_idx} {:?}): expected {exp:?}, got {act:?}",
                    raw_title, query
                );
            }
        }
    }
}
