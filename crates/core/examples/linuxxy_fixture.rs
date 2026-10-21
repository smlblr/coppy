//! Generates the §14 benchmark fixture store (10,000 unpinned text items plus 20 pins by default)
//! through `History::add` with `history_size = u16::MAX` — deliberately beyond §4.4's 1–999 range
//! (§14: "ten times Maccy's 999 ceiling, as headroom"); opening with default `history-size = 200`
//! trims it, so M2 measurements open it with `u16::MAX` or `LINUXXY_HISTORY_SIZE` (TASK-1.3.4).

use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{DB_FILENAME, History, HistorySettings};
use linuxxy_core::title;

const APPS: [&str; 7] = [
    "org.gnome.TextEditor",
    "firefox_firefox",
    "google-chrome",
    "com.microsoft.VSCode",
    "org.libreoffice",
    "org.gnome.Ptyxis",
    "org.gnome.Nautilus",
];

const SCRIPTS: [&str; 6] = [
    "quick brown fox jumps over the lazy dog",
    "Café résumé naïve façade œuvre",
    "Türkçe karakter testi: ıİğĞüÜşŞöÖçÇ pijama",
    "Größe Straße Fußgängerübergang Weißbier",
    "日本語のテキストと中文测试と한국어 텍스트",
    "Emoji sequence: 🚀✨👨\u{200D}👩\u{200D}👧\u{200D}👦🔥📦",
];

/// `stress` is M1's adversarial mix (every title mixes scripts, ZWJ emoji, `ß`); `typical` is
/// the everyday mix §14's budgets are defined on (C-033).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Stress,
    Typical,
}

#[derive(Debug)]
pub struct FixtureConfig {
    pub dir: PathBuf,
    pub items: usize,
    pub pins: usize,
    pub seed: u64,
    pub profile: Profile,
}

#[derive(Debug)]
pub struct SteppingClock {
    current_ms: AtomicI64,
}

impl SteppingClock {
    pub fn new(start_ms: i64) -> Self {
        Self {
            current_ms: AtomicI64::new(start_ms),
        }
    }

    pub fn step_sec(&self) -> i64 {
        self.current_ms.fetch_add(1_000, Ordering::SeqCst)
    }
}

impl Clock for &SteppingClock {
    fn now_ms(&self) -> i64 {
        self.current_ms.load(Ordering::SeqCst)
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

pub fn generate_text(seed: u64, index: usize, pinned: bool) -> String {
    let h = splitmix64(seed ^ (index as u64).wrapping_mul(0x517c_c1b7_2722_0a95));
    let script = SCRIPTS[(h as usize) % SCRIPTS.len()];
    let tag = if pinned { "PIN" } else { "ITEM" };

    match index % 20 {
        0 => {
            // ~4 KiB long entry for search and storage realism (§14).
            let base = format!("[{tag}-{index:05}-{h:016x}] {script} ");
            let repeats = (4096 / base.len()).max(1);
            base.repeat(repeats)
        }
        5 | 15 => format!(
            "[{tag}-{index:05}-{h:08x}]\nLine 1: {script}\nLine 2: second line of item {index}\nLine 3: end"
        ),
        _ => {
            let extra = (h % 5) as usize;
            let mut out = format!("[{tag}-{index:05}-{h:012x}] {script}");
            for k in 0..extra {
                out.push_str(&format!(
                    " · segment-{k}-{}",
                    SCRIPTS[(index + k) % SCRIPTS.len()]
                ));
            }
            out
        }
    }
}

const WORDS: [&str; 24] = [
    "the", "meeting", "notes", "release", "build", "review", "please", "check", "invoice",
    "deploy", "config", "update", "client", "server", "report", "draft", "today", "error", "fixed",
    "branch", "ticket", "summary", "address", "agenda",
];
const LATIN: [&str; 6] = [
    "Café crème",
    "Größe",
    "naïve façade",
    "İstanbul şubesi",
    "Ağustos toplantısı",
    "garçon",
];

/// PROJECT-PLAN §14's typical history (C-033): 70 % short ASCII prose, URLs, paths and code;
/// 15 % accented Latin or Turkish; 5 % multi-line snippets; 4 % CJK; 3 % emoji; 2 % ~4 KiB text;
/// 1 % hex colours and numbers.
pub fn generate_typical(seed: u64, index: usize, pinned: bool) -> String {
    let h = splitmix64(
        seed ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(pinned) << 63,
    );
    let word = |k: u64| WORDS[(splitmix64(h ^ k) as usize) % WORDS.len()];
    let sentence = |n: u64| (0..n).map(word).collect::<Vec<_>>().join(" ");
    let tag = if pinned { "pin" } else { "item" };
    match h % 100 {
        0..=39 => format!("{} {tag} {index}", sentence(3 + h % 10)),
        40..=51 => format!("https://example.org/{}/{index}?q={}", word(1), word(2)),
        52..=61 => format!("/home/user/projects/{}/src/{}_{index}.rs", word(3), word(4)),
        62..=69 => format!(
            "let {}_{index} = {}(&{}, {});",
            word(5),
            word(6),
            word(7),
            h % 997
        ),
        70..=84 => format!(
            "{} {} {tag} {index}",
            LATIN[(h as usize / 7) % LATIN.len()],
            sentence(2 + h % 6)
        ),
        85..=89 => (0..3 + h % 8)
            .map(|line| format!("{} {tag} {index}.{line}", sentence(4 + (h >> line) % 6)))
            .collect::<Vec<_>>()
            .join("\n"),
        90..=93 => format!("日本語のメモ {index} 中文笔记 한국어 메모"),
        94..=96 => format!("{} 🚀✨ {tag} {index} 👨\u{200D}👩\u{200D}👧", sentence(2)),
        97..=98 => {
            let base = format!("{} {tag} {index}. ", sentence(12));
            base.repeat((4096 / base.len()).max(1))
        }
        _ => format!("#{:06x} {tag} {index}", h & 0xff_ffff),
    }
}

fn item_text(config: &FixtureConfig, index: usize, pinned: bool) -> String {
    match config.profile {
        Profile::Stress => generate_text(config.seed, index, pinned),
        Profile::Typical => generate_typical(config.seed, index, pinned),
    }
}

pub fn parse_args<I>(args: I) -> Result<FixtureConfig, String>
where
    I: IntoIterator<Item = String>,
{
    let mut dir: Option<PathBuf> = None;
    let mut items: usize = 10_000;
    let mut pins: usize = 20;
    let mut seed: u64 = 1;
    let mut profile = Profile::Stress;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--dir" => {
                let v = iter.next().ok_or("missing value for --dir")?;
                dir = Some(PathBuf::from(v));
            }
            "--items" => {
                let v = iter.next().ok_or("missing value for --items")?;
                items = v.parse().map_err(|e| format!("invalid --items: {e}"))?;
            }
            "--pins" => {
                let v = iter.next().ok_or("missing value for --pins")?;
                pins = v.parse().map_err(|e| format!("invalid --pins: {e}"))?;
            }
            "--seed" => {
                let v = iter.next().ok_or("missing value for --seed")?;
                seed = v.parse().map_err(|e| format!("invalid --seed: {e}"))?;
            }
            "--profile" => {
                profile = match iter.next().as_deref() {
                    Some("stress") => Profile::Stress,
                    Some("typical") => Profile::Typical,
                    other => return Err(format!("invalid --profile: {other:?} (stress|typical)")),
                };
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if pins > 26 {
        return Err("cannot generate more than 26 distinct single-letter pins (a..=z)".to_string());
    }

    let dir = dir.ok_or("missing required --dir <path>")?;
    Ok(FixtureConfig {
        dir,
        items,
        pins,
        seed,
        profile,
    })
}

pub fn generate_fixture(config: &FixtureConfig) -> Result<(), Box<dyn std::error::Error>> {
    let clock = SteppingClock::new(1_700_000_000_000);
    let settings = HistorySettings {
        history_size: u16::MAX,
        max_bytes: linuxxy_core::store::STORE_BYTES_CEILING,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    };

    let mut history = History::open(&config.dir, &clock, settings.clone())?;

    for i in 0..config.pins {
        let letter = char::from(b'a' + (i as u8)).to_string();
        let text = item_text(config, i, true);
        let contents = vec![Content {
            mime_type: "text/plain;charset=utf-8".to_string(),
            bytes: text.into_bytes(),
        }];
        let item_title = title::generate(&contents, "", true, "Image");
        let ts = clock.step_sec();
        let app = APPS[i % APPS.len()].to_string();

        history.add(NewItem {
            application: Some(app),
            first_copied_at: ts,
            last_copied_at: ts,
            number_of_copies: 1,
            pin: Some(letter),
            title: item_title,
            title_is_alias: false,
            contents,
        })?;
    }

    for i in 0..config.items {
        let text = item_text(config, i, false);
        let contents = vec![Content {
            mime_type: "text/plain;charset=utf-8".to_string(),
            bytes: text.into_bytes(),
        }];
        let item_title = title::generate(&contents, "", true, "Image");
        let ts = clock.step_sec();
        let app = APPS[(i + config.pins) % APPS.len()].to_string();

        history.add(NewItem {
            application: Some(app),
            first_copied_at: ts,
            last_copied_at: ts,
            number_of_copies: 1,
            pin: None,
            title: item_title,
            title_is_alias: false,
            contents,
        })?;
    }

    drop(history);

    // Reopen once so History::open's repair_pin_order populates meta.pin_order (TASK-1.3.4).
    let reopened = History::open(&config.dir, &clock, settings)?;
    drop(reopened);

    verify_pin_order(&config.dir, config.pins)?;
    Ok(())
}

fn verify_pin_order(dir: &Path, expected_pins: usize) -> Result<(), Box<dyn std::error::Error>> {
    if expected_pins == 0 {
        return Ok(());
    }
    let db_path = dir.join(DB_FILENAME);
    let conn = rusqlite::Connection::open(db_path)?;
    let raw: String = conn.query_row(
        "SELECT value FROM meta WHERE key = 'pin_order'",
        [],
        |row| row.get(0),
    )?;
    let parsed: Vec<String> = serde_json::from_str(&raw)?;
    if parsed.len() != expected_pins {
        return Err(format!(
            "meta.pin_order has {} entries, expected {expected_pins}",
            parsed.len()
        )
        .into());
    }
    Ok(())
}

#[allow(dead_code)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = parse_args(env::args().skip(1))?;
    let started = Instant::now();
    generate_fixture(&config)?;
    let elapsed = started.elapsed();
    let db_path = config.dir.join(DB_FILENAME);
    let size_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    println!(
        "linuxxy-fixture: generated {} unpinned + {} pinned in {:.2}s (db_bytes={})",
        config.items,
        config.pins,
        elapsed.as_secs_f64(),
        size_bytes
    );
    Ok(())
}
