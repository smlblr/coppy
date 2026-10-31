//! Helper for scripts to inspect the SQLite history database in an isolated directory.
#![allow(clippy::unwrap_used)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use coppy_core::store::Store;

pub fn generate_e1_text(index: usize) -> Vec<u8> {
    match index % 10 {
        0 => format!("Copy #{index}: ASCII standard line alphanumeric 1234567890").into_bytes(),
        1 => format!("Copy #{index}: Accents: éàêîôûçñäöüß ÉÀÊÎÔÛÇÑÄÖÜ").into_bytes(),
        2 => format!("Copy #{index}: CJK: 漢字日本語のテスト 中文测试 한국어 테스트").into_bytes(),
        3 => format!("Copy #{index}: Emoji with ZWJ: 👨‍👩‍👧‍👦 👩‍💻 🏳️‍🌈 🏃🏽‍♀️ 🧙‍♂️").into_bytes(),
        4 => format!("Copy #{index}: Whitespace edges:   \t  hello world   \t  \n").into_bytes(),
        5 => {
            format!("Copy #{index}: CRLF newlines:\r\nLine A\r\nLine B\r\nLine C\r\n").into_bytes()
        }
        6 => format!("Copy #{index}: Symbols: © ® ™ § ¶ † ‡ • – — ≠ ≤ ≥ ≈ ÷").into_bytes(),
        7 => {
            let mut buf = format!("Copy #{index}: 64KiB line: ").into_bytes();
            buf.resize(65536, b'X');
            buf.push(b'\n');
            buf
        }
        8 => format!("Copy #{index}: Multi-line mixed:\nLine 1\n\tIndented Line 2\nLine 3\n")
            .into_bytes(),
        _ => format!("Copy #{index}: JSON snippet: {{\"index\": {index}, \"valid\": true}}")
            .into_bytes(),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!(
            "Usage: read_history <count|types|ocr|read|read_first|wait_for_count|print_e1_text|verify_e1|verify_blobs> <data_dir> [args...]"
        );
        std::process::exit(1);
    }

    let cmd = &args[1];

    if cmd == "print_e1_text" {
        if args.len() < 3 {
            eprintln!("Usage: read_history print_e1_text <index>");
            std::process::exit(1);
        }
        let index: usize = args[2].parse()?;
        let bytes = generate_e1_text(index);
        io::stdout().write_all(&bytes)?;
        return Ok(());
    }

    if args.len() < 3 {
        eprintln!("Usage: read_history {cmd} <data_dir> [args...]");
        std::process::exit(1);
    }
    let data_dir = PathBuf::from(&args[2]);

    match cmd.as_str() {
        "count" => {
            let store = Store::open_in_shared(&data_dir)?;
            let items = store.load_items(false)?;
            println!("{}", items.len());
        }
        "read" => {
            if args.len() < 5 {
                eprintln!("Usage: read_history read <data_dir> <item_id> <mime_type>");
                std::process::exit(1);
            }
            let item_id: i64 = args[3].parse()?;
            let mime_type = &args[4];
            let store = Store::open_in_shared(&data_dir)?;
            let bytes = store.read_content(item_id, mime_type)?;
            io::stdout().write_all(&bytes)?;
        }
        "types" => {
            // One line per item, id ascending: id, pin, number of copies, title, stored MIME types.
            let store = Store::open_in_shared(&data_dir)?;
            let mut items = store.load_items(false)?;
            items.sort_by_key(|i| i.id);
            for item in items {
                let mimes: Vec<&str> = item.contents.iter().map(|c| c.mime_type.as_str()).collect();
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    item.id,
                    item.pin.as_deref().unwrap_or("-"),
                    item.number_of_copies,
                    item.title.replace(['\t', '\n'], " "),
                    mimes.join(",")
                );
            }
        }
        "ocr" => {
            // One line per item, id ascending: id, `items.ocr_state` (0 pending, 1 recognised, 2
            // given up), title — what the E3 flow reads to know the worker finished (TASK-3.4.4).
            let db = data_dir.join("history.sqlite3");
            let connection = rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let mut statement =
                connection.prepare("SELECT id, ocr_state, title FROM items ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (id, state, title) = row?;
                println!("{id}\t{state}\t{}", title.replace(['\t', '\n'], " "));
            }
        }
        "read_first" => {
            if args.len() < 4 {
                eprintln!("Usage: read_history read_first <data_dir> <item_id>");
                std::process::exit(1);
            }
            let item_id: i64 = args[3].parse()?;
            let store = Store::open_in_shared(&data_dir)?;
            let items = store.load_items(false)?;
            let item = items
                .into_iter()
                .find(|i| i.id == item_id)
                .ok_or("item not found")?;
            let first = item.contents.into_iter().next().ok_or("no contents")?;
            let bytes = store.read_content(item_id, &first.mime_type)?;
            io::stdout().write_all(&bytes)?;
        }
        "wait_for_count" => {
            if args.len() < 5 {
                eprintln!(
                    "Usage: read_history wait_for_count <data_dir> <expected_count> <timeout_secs>"
                );
                std::process::exit(1);
            }
            let expected: usize = args[3].parse()?;
            let timeout_secs: u64 = args[4].parse()?;
            let deadline = Instant::now() + Duration::from_secs(timeout_secs);

            let mut last_count = 0;
            while Instant::now() < deadline {
                if let Ok(store) = Store::open_in_shared(&data_dir) {
                    if let Ok(items) = store.load_items(false) {
                        last_count = items.len();
                        if last_count >= expected {
                            println!("{last_count}");
                            return Ok(());
                        }
                    }
                }
                thread::sleep(Duration::from_millis(50));
            }
            eprintln!("Timed out waiting for count {expected}; last count was {last_count}");
            std::process::exit(2);
        }
        "verify_e1" => {
            let expected_count: usize = if args.len() >= 4 {
                args[3].parse()?
            } else {
                1000
            };

            let store = Store::open_in_shared(&data_dir)?;
            let mut items = store.load_items(false)?;
            // Order by ID ascending to match insertion order
            items.sort_by_key(|i| i.id);

            if items.len() < expected_count {
                eprintln!(
                    "E1 failure: store has {} items, expected at least {expected_count}",
                    items.len()
                );
                std::process::exit(1);
            }

            let mut prev_time = 0i64;
            for (i, item) in items.iter().take(expected_count).enumerate() {
                if i > 0 && item.first_copied_at <= prev_time {
                    eprintln!(
                        "E1 failure at index {i}: first_copied_at ({}) <= previous ({prev_time})",
                        item.first_copied_at
                    );
                    std::process::exit(1);
                }
                prev_time = item.first_copied_at;

                let expected_bytes = generate_e1_text(i);
                let actual_bytes = match store.read_content(item.id, "text/plain;charset=utf-8") {
                    Ok(b) => b,
                    Err(e) => {
                        eprintln!(
                            "E1 failure at index {i} (id={}): failed to read text/plain: {e:?}",
                            item.id
                        );
                        std::process::exit(1);
                    }
                };

                if actual_bytes != expected_bytes {
                    eprintln!(
                        "E1 failure at index {i} (id={}): byte mismatch! expected len {}, got len {}",
                        item.id,
                        expected_bytes.len(),
                        actual_bytes.len()
                    );
                    std::process::exit(1);
                }
            }

            println!(
                "OK: {expected_count} items verified in order, strictly increasing first_copied_at, byte-identical text."
            );
        }
        "verify_blobs" => {
            // An empty check proves nothing: the caller names how many blobs must exist.
            let min_blobs: usize = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(1);
            let store = Store::open_in_shared(&data_dir)?;
            let items = store.load_items(false)?;
            let blobs_dir = data_dir.join("blobs");

            let mut blob_count = 0;
            for item in items {
                for content in item.contents {
                    let hex_hash: String =
                        content.hash.iter().map(|b| format!("{b:02x}")).collect();
                    let prefix = &hex_hash[..2];
                    let blob_path = blobs_dir.join(prefix).join(&hex_hash);

                    if blob_path.exists() {
                        let bytes = fs::read(&blob_path)?;
                        let computed_hash = blake3::hash(&bytes);
                        if computed_hash.as_bytes() != &content.hash {
                            eprintln!(
                                "Blob hash mismatch for item {} mime {}: expected {}, computed {}",
                                item.id,
                                content.mime_type,
                                hex_hash,
                                computed_hash.to_hex()
                            );
                            std::process::exit(1);
                        }
                        if bytes.len() as i64 != content.size {
                            eprintln!(
                                "Blob size mismatch for item {}: expected {}, file {}",
                                item.id,
                                content.size,
                                bytes.len()
                            );
                            std::process::exit(1);
                        }
                        blob_count += 1;
                    } else if content.size > 256 * 1024 {
                        eprintln!(
                            "Missing blob file for item {} (size {}): {}",
                            item.id,
                            content.size,
                            blob_path.display()
                        );
                        std::process::exit(1);
                    }
                }
            }
            if blob_count < min_blobs {
                eprintln!("Only {blob_count} blob files found, expected at least {min_blobs}");
                std::process::exit(1);
            }
            println!("OK: {blob_count} blobs verified successfully");
        }
        other => {
            eprintln!("Unknown command: {other}");
            std::process::exit(1);
        }
    }
    Ok(())
}
