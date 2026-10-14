//! Helper for scripts to inspect the SQLite history database in an isolated directory.
#![allow(clippy::unwrap_used)]

use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use linuxxy_core::store::Store;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: read_history <count|read|wait_for_count> <data_dir> [args...]");
        std::process::exit(1);
    }

    let cmd = &args[1];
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
        other => {
            eprintln!("Unknown command: {other}");
            std::process::exit(1);
        }
    }
    Ok(())
}
