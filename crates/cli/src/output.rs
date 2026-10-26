//! Output formatting (TASK-3.1.3): §5.12's JSON line with RFC 3339 UTC timestamps (milliseconds,
//! no date crate — civil-from-days), and the plain-text rules the caller applies.

use std::collections::HashMap;

use zbus::zvariant::OwnedValue;

/// Epoch milliseconds → `2026-10-22T14:03:07.123Z`.
pub fn rfc3339_utc(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        of_day / 3600,
        (of_day % 3600) / 60,
        of_day % 60,
    )
}

/// Howard Hinnant's civil-from-days: days since 1970-01-01 → (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn text(item: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    String::try_from(item.get(key)?.clone()).ok()
}

fn integer(item: &HashMap<String, OwnedValue>, key: &str) -> Option<i64> {
    i64::try_from(item.get(key)?.clone()).ok()
}

/// One `Get` dictionary → §5.12's JSON object, keys in the contract's order, absent keys `null`,
/// `text` never printed (C-036).
pub fn json_line(item: &HashMap<String, OwnedValue>) -> String {
    let quote = |value: &str| serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    let option = |value: Option<String>| match value {
        Some(value) => quote(&value),
        None => "null".to_string(),
    };
    let title = option(text(item, "title"));
    let application = option(text(item, "application"));
    let first = integer(item, "first_copied_at").unwrap_or(0);
    let last = integer(item, "last_copied_at").unwrap_or(0);
    let copies = item
        .get("number_of_copies")
        .and_then(|value| u32::try_from(value.clone()).ok())
        .unwrap_or(0);
    let pin = option(text(item, "pin"));
    let types = match item.get("types").cloned() {
        Some(value) => match Vec::<String>::try_from(value) {
            Ok(types) => {
                let quoted: Vec<String> = types.iter().map(|mime| quote(mime)).collect();
                format!("[{}]", quoted.join(","))
            }
            Err(_) => "[]".to_string(),
        },
        None => "[]".to_string(),
    };
    format!(
        "{{\"title\":{title},\"application\":{application},\"first_copied_at\":\"{}\",\"last_copied_at\":\"{}\",\"number_of_copies\":{copies},\"pin\":{pin},\"types\":{types}}}",
        rfc3339_utc(first),
        rfc3339_utc(last),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn s(text: &str) -> OwnedValue {
        OwnedValue::from(zbus::zvariant::Str::from(text))
    }

    fn list(items: &[&str]) -> OwnedValue {
        let values: Vec<String> = items.iter().map(|item| (*item).to_string()).collect();
        OwnedValue::try_from(&zbus::zvariant::Value::from(values)).unwrap()
    }

    fn dict(entries: &[(&str, OwnedValue)]) -> HashMap<String, OwnedValue> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn rfc3339_formats_epoch_and_a_leap_day() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339_utc(1_729_605_787_123), "2024-10-22T14:03:07.123Z");
        assert_eq!(rfc3339_utc(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
    }

    #[test]
    fn json_line_matches_the_contract_for_pins_and_absent_keys() {
        let pinned = dict(&[
            ("title", s("hello")),
            ("application", s("org.gnome.TextEditor")),
            ("first_copied_at", 1_729_605_787_123i64.into()),
            ("last_copied_at", 1_729_605_787_124i64.into()),
            ("number_of_copies", 2u32.into()),
            ("pin", s("p")),
            ("types", list(&["text/plain;charset=utf-8"])),
        ]);
        assert_eq!(
            json_line(&pinned),
            "{\"title\":\"hello\",\"application\":\"org.gnome.TextEditor\",\"first_copied_at\":\"2024-10-22T14:03:07.123Z\",\"last_copied_at\":\"2024-10-22T14:03:07.124Z\",\"number_of_copies\":2,\"pin\":\"p\",\"types\":[\"text/plain;charset=utf-8\"]}"
        );

        let bare = dict(&[
            ("title", s("Image · 2×2")),
            ("first_copied_at", 0i64.into()),
            ("last_copied_at", 0i64.into()),
            ("number_of_copies", 1u32.into()),
            ("types", list(&["image/png"])),
        ]);
        assert_eq!(
            json_line(&bare),
            "{\"title\":\"Image · 2×2\",\"application\":null,\"first_copied_at\":\"1970-01-01T00:00:00.000Z\",\"last_copied_at\":\"1970-01-01T00:00:00.000Z\",\"number_of_copies\":1,\"pin\":null,\"types\":[\"image/png\"]}"
        );

        let pinned_without_letter = dict(&[
            ("title", s("x")),
            ("first_copied_at", 0i64.into()),
            ("last_copied_at", 0i64.into()),
            ("number_of_copies", 1u32.into()),
            ("pin", s("")),
            ("types", list(&[])),
        ]);
        assert!(json_line(&pinned_without_letter).contains("\"pin\":\"\""));
    }
}
