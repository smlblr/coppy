//! The popup shortcut as KGlobalAccel holds it (§6.2, TASK-5.2.3): the key of Coppy's KWin action, who
//! else holds a key, and the two writes behind the buttons that name them. Keys are Qt's: modifier bits
//! plus the key code.

use std::future::Future;
use std::time::Duration;

use futures_lite::future;

/// KWin registers the action as `coppy.js` names it (C-101).
const COMPONENT: &str = "kwin";
const ACTION: &str = "coppy-popup";
const ACTION_ID: [&str; 4] = [COMPONENT, ACTION, "KWin", "Coppy: Open the popup"];
/// `SetPresent | NoAutoloading`. Without the second the stored key answers and nothing changes.
const WRITE: u32 = 6;
/// KGlobalAccel lives in KWin; past this a button gives up instead of holding the window.
const CALL_LIMIT: Duration = Duration::from_secs(1);

/// Another action that holds a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// Component, action, and the friendly name of each: what KGlobalAccel wants back.
    pub id: [String; 4],
    pub keys: Vec<i32>,
}

impl Holder {
    /// The action's name, with its program's when that says more.
    pub fn name(&self) -> String {
        let [component, action, program, friendly] = &self.id;
        let named = |name: &String, fallback: &String| match name.is_empty() {
            true => fallback.clone(),
            false => name.clone(),
        };
        let (action, program) = (named(friendly, action), named(program, component));
        if action == program {
            action
        } else {
            format!("{action} ({program})")
        }
    }

    fn without(&self, key: i32) -> Vec<i32> {
        self.keys.iter().copied().filter(|k| *k != key).collect()
    }
}

/// `globalShortcutsByKey`'s entry: action, its name, component, its name, context, its name, keys, defaults.
type Entry = (
    String,
    String,
    String,
    String,
    String,
    String,
    Vec<i32>,
    Vec<i32>,
);

fn foreign(entries: Vec<Entry>) -> Vec<Holder> {
    entries
        .into_iter()
        .filter(|entry| (entry.2.as_str(), entry.0.as_str()) != (COMPONENT, ACTION))
        .map(
            |(action, friendly, component, program, _, _, keys, _)| Holder {
                id: [component, action, program, friendly],
                keys,
            },
        )
        .collect()
}

async fn call<B, R>(
    connection: &zbus::Connection,
    (path, interface): (&str, &str),
    method: &str,
    body: &B,
) -> zbus::Result<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let reply = connection.call_method(
        Some("org.kde.kglobalaccel"),
        path,
        Some(interface),
        method,
        body,
    );
    future::or(async { reply.await?.body().deserialize() }, async {
        async_io::Timer::after(CALL_LIMIT).await;
        Err(zbus::Error::InputOutput(std::sync::Arc::new(
            std::io::ErrorKind::TimedOut.into(),
        )))
    })
    .await
}

const ACCEL: (&str, &str) = ("/kglobalaccel", "org.kde.KGlobalAccel");

/// Coppy's key. `None` while KWin has never registered the action, `Some(None)` when it has no key.
pub async fn current(connection: &zbus::Connection) -> zbus::Result<Option<Option<i32>>> {
    let names: Vec<String> = match call(
        connection,
        ("/component/kwin", "org.kde.kglobalaccel.Component"),
        "shortcutNames",
        &(),
    )
    .await
    {
        Ok(names) => names,
        // No component either: nothing in KWin has registered a shortcut yet.
        Err(zbus::Error::MethodError(..)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if !names.iter().any(|name| name == ACTION) {
        return Ok(None);
    }
    let keys: Vec<i32> = call(connection, ACCEL, "shortcut", &(&ACTION_ID[..],)).await?;
    Ok(Some(keys.into_iter().find(|key| *key != 0)))
}

/// Who holds `key` besides Coppy.
pub async fn holders(connection: &zbus::Connection, key: i32) -> zbus::Result<Vec<Holder>> {
    let sequence = (vec![key, 0, 0, 0],);
    let equal = (0i32,);
    call(
        connection,
        ACCEL,
        "globalShortcutsByKey",
        &(sequence, equal),
    )
    .await
    .map(foreign)
}

/// Gives Coppy `key` unless somebody holds it. Asked first: KGlobalAccel answers a held key by leaving
/// Coppy with none.
pub async fn set(connection: &zbus::Connection, key: i32) -> zbus::Result<bool> {
    if !holders(connection, key).await?.is_empty() {
        return Ok(false);
    }
    let keys: Vec<i32> = call(
        connection,
        ACCEL,
        "setShortcut",
        &(&ACTION_ID[..], vec![key], WRITE),
    )
    .await?;
    Ok(keys == [key])
}

/// Clears `key` from exactly this holder; its other keys stay (§16.4 item 3).
pub async fn take(connection: &zbus::Connection, holder: &Holder, key: i32) -> zbus::Result<()> {
    call(
        connection,
        ACCEL,
        "setForeignShortcut",
        &(&holder.id[..], holder.without(key)),
    )
    .await
}

/// Runs a button's write from GTK's thread, bounded by each call's limit.
pub fn wait<T>(work: impl Future<Output = T>) -> T {
    async_io::block_on(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALT_V: i32 = 0x0800_0056;

    fn entry(action: &str, friendly: &str, component: &str, program: &str, keys: &[i32]) -> Entry {
        let text = str::to_string;
        (
            text(action),
            text(friendly),
            text(component),
            text(program),
            text("default"),
            text("Default Context"),
            keys.to_vec(),
            Vec::new(),
        )
    }

    #[test]
    fn coppys_own_action_is_no_holder() {
        let held = foreign(vec![
            entry(
                "coppy-popup",
                "Coppy: Open the popup",
                "kwin",
                "KWin",
                &[ALT_V],
            ),
            entry("coppy-popup", "Other", "other", "Other", &[ALT_V]),
            entry("Overview", "Toggle Overview", "kwin", "KWin", &[ALT_V]),
        ]);
        let names: Vec<String> = held.iter().map(Holder::name).collect();
        assert_eq!(names, ["Other", "Toggle Overview (KWin)"]);
        assert_eq!(held[1].id, ["kwin", "Overview", "KWin", "Toggle Overview"]);
    }

    #[test]
    fn a_holder_without_friendly_names_shows_its_ids() {
        let held = foreign(vec![entry("run", "", "org.example", "", &[ALT_V])]);
        assert_eq!(held[0].name(), "run (org.example)");
    }

    #[test]
    fn taking_leaves_the_holders_other_keys() {
        let held = foreign(vec![entry("a", "A", "b", "B", &[1, ALT_V, 3])]);
        assert_eq!(held[0].without(ALT_V), [1, 3]);
    }
}
