//! Argument parsing (TASK-3.1.3): hand-written, no derive-macro crate (§5.12's table verbatim).
//! Every rejection here is a usage error — exit 1 — and `N = 0` is not one of them (D9 decides,
//! and it lives in `App1`).

use std::ffi::OsString;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Toggle,
    Get {
        number: u32,
        mime: Option<String>,
        json: bool,
    },
    Select {
        number: u32,
        paste: bool,
    },
    Delete {
        number: u32,
    },
    Clear {
        all: bool,
        yes: bool,
    },
    Help,
    Version,
}

pub const USAGE: &str = "usage: linuxxy [toggle | get [N] [--mime TYPE] [--json] | select N [--paste] | delete N | clear [--all] [--yes]]";

/// Parses argv without the program name.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut words = Vec::new();
    for arg in args {
        match arg.into_string() {
            Ok(word) => words.push(word),
            Err(_) => return Err(USAGE.to_string()),
        }
    }
    let Some(command) = words.first().cloned() else {
        return Err(USAGE.to_string());
    };
    let rest = &words[1..];
    match command.as_str() {
        "--help" | "-h" | "help" => Ok(Command::Help),
        "--version" | "-V" | "version" => Ok(Command::Version),
        "toggle" => match rest {
            [] => Ok(Command::Toggle),
            _ => Err(USAGE.to_string()),
        },
        "get" => {
            let mut number = 1;
            let mut seen_number = false;
            let mut mime = None;
            let mut json = false;
            let mut index = 0;
            while index < rest.len() {
                let word = rest[index].as_str();
                match word {
                    "--json" => {
                        if json {
                            return Err(USAGE.to_string());
                        }
                        json = true;
                    }
                    "--mime" => {
                        if mime.is_some() {
                            return Err(USAGE.to_string());
                        }
                        let Some(value) = rest.get(index + 1) else {
                            return Err(USAGE.to_string());
                        };
                        mime = Some(value.clone());
                        index += 1;
                    }
                    _ if word.starts_with("--") => return Err(USAGE.to_string()),
                    _ => {
                        if seen_number {
                            return Err(USAGE.to_string());
                        }
                        number = parse_number(word)?;
                        seen_number = true;
                    }
                }
                index += 1;
            }
            if json && mime.is_some() {
                return Err(USAGE.to_string());
            }
            Ok(Command::Get { number, mime, json })
        }
        "select" => {
            let mut paste = false;
            let mut number = None;
            for word in rest {
                match word.as_str() {
                    "--paste" => {
                        if paste {
                            return Err(USAGE.to_string());
                        }
                        paste = true;
                    }
                    _ if word.starts_with("--") => return Err(USAGE.to_string()),
                    _ => {
                        if number.is_some() {
                            return Err(USAGE.to_string());
                        }
                        number = Some(parse_number(word)?);
                    }
                }
            }
            match number {
                Some(number) => Ok(Command::Select { number, paste }),
                None => Err(USAGE.to_string()),
            }
        }
        "delete" => match rest {
            [number] if !number.starts_with("--") => Ok(Command::Delete {
                number: parse_number(number)?,
            }),
            _ => Err(USAGE.to_string()),
        },
        "clear" => {
            let mut all = false;
            let mut yes = false;
            for word in rest {
                match word.as_str() {
                    "--all" if !all => all = true,
                    "--yes" if !yes => yes = true,
                    _ => return Err(USAGE.to_string()),
                }
            }
            Ok(Command::Clear { all, yes })
        }
        _ => Err(USAGE.to_string()),
    }
}

fn parse_number(word: &str) -> Result<u32, String> {
    word.parse::<u32>().map_err(|_| USAGE.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn parse_words(words: &[&str]) -> Result<Command, String> {
        parse(words.iter().map(OsString::from))
    }

    #[test]
    fn every_valid_form_parses() {
        assert_eq!(parse_words(&["toggle"]), Ok(Command::Toggle));
        assert_eq!(
            parse_words(&["get"]),
            Ok(Command::Get {
                number: 1,
                mime: None,
                json: false
            })
        );
        assert_eq!(
            parse_words(&["get", "7"]),
            Ok(Command::Get {
                number: 7,
                mime: None,
                json: false
            })
        );
        assert_eq!(
            parse_words(&["get", "0", "--json"]),
            Ok(Command::Get {
                number: 0,
                mime: None,
                json: true
            })
        );
        assert_eq!(
            parse_words(&["get", "2", "--mime", "image/png"]),
            Ok(Command::Get {
                number: 2,
                mime: Some("image/png".to_string()),
                json: false
            })
        );
        assert_eq!(
            parse_words(&["select", "3"]),
            Ok(Command::Select {
                number: 3,
                paste: false
            })
        );
        assert_eq!(
            parse_words(&["select", "3", "--paste"]),
            Ok(Command::Select {
                number: 3,
                paste: true
            })
        );
        assert_eq!(
            parse_words(&["delete", "9"]),
            Ok(Command::Delete { number: 9 })
        );
        assert_eq!(
            parse_words(&["clear"]),
            Ok(Command::Clear {
                all: false,
                yes: false
            })
        );
        assert_eq!(
            parse_words(&["clear", "--all", "--yes"]),
            Ok(Command::Clear {
                all: true,
                yes: true
            })
        );
        assert_eq!(parse_words(&["--version"]), Ok(Command::Version));
        assert_eq!(parse_words(&["--help"]), Ok(Command::Help));
    }

    #[test]
    fn every_invalid_form_is_a_usage_error() {
        for words in [
            &["get", "--json", "--mime", "text/plain"][..],
            &["get", "--mime"][..],
            &["select"][..],
            &["select", "x"][..],
            &["select", "1", "2"][..],
            &["delete", "1", "2"][..],
            &["delete"][..],
            &["--bogus"][..],
            &["clear", "--yes", "--yes"][..],
            &["toggle", "1"][..],
            &["get", "1", "2"][..],
        ] {
            assert_eq!(parse_words(words), Err(USAGE.to_string()), "{words:?}");
        }
    }
}
