//! `KWinBridge1`'s caller check and the script loader, on a real bus with a fake KWin.
#![cfg(feature = "kde")]
#![allow(clippy::unwrap_used)]

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coppy_desktop::kde::bridge::{self, INTERFACE, KWIN_NAME, OBJECT_PATH};
use coppy_desktop::kde::script::{ScriptStatus, keep_loaded};
use futures_lite::future::{block_on, or};

const PRESS: &str = r#"{"pointer":[5,6],"output":0,"outputs":[{"name":"V","geometry":[0,0,100,100],"work_area":[0,0,100,90]}],"window":{"id":"{1}","app_id":"org.kde.konsole","resource_class":"konsole","frame":[1,2,3,4]}}"#;

/// The name `org.kde.KWin` belongs to one test at a time.
static KWIN: Mutex<()> = Mutex::new(());

async fn call<B>(from: &zbus::Connection, app: &zbus::Connection, method: &str, body: &B) -> String
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let to = app.unique_name().unwrap().to_owned();
    match from
        .call_method(Some(to), OBJECT_PATH, Some(INTERFACE), method, body)
        .await
    {
        Ok(_) => "ok".to_string(),
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        Err(other) => panic!("{other}"),
    }
}

#[test]
fn only_the_owner_of_the_kwin_name_is_heard() {
    let _guard = KWIN.lock().unwrap_or_else(|e| e.into_inner());
    block_on(async {
        let app = zbus::Connection::session().await.unwrap();
        let link = bridge::serve(&app).await.unwrap();
        let kwin = zbus::Connection::session().await.unwrap();
        let denied = "io.github.smlblr.Coppy.Error.AccessDenied";

        // Before anyone owns the name, and for a stranger once KWin does.
        assert_eq!(call(&kwin, &app, "Hello", &(1i32,)).await, denied);
        kwin.request_name(KWIN_NAME).await.unwrap();
        let stranger = zbus::Connection::session().await.unwrap();
        assert_eq!(call(&stranger, &app, "Hello", &(1i32,)).await, denied);
        assert_eq!(
            call(&stranger, &app, "ShortcutActivated", &(PRESS,)).await,
            denied
        );
        let window = ("{2}", "org.kde.kate", "kate");
        assert_eq!(
            call(&stranger, &app, "ActiveWindowChanged", &window).await,
            denied
        );
        let outputs = r#"[{"name":"V","geometry":[0,0,100,100],"work_area":[0,10,100,90]}]"#;
        assert_eq!(
            call(&stranger, &app, "OutputsChanged", &(outputs,)).await,
            denied
        );
        assert!(link.outputs.lock().unwrap().is_empty());
        assert!(link.hellos.is_empty() && link.presses.is_empty());
        assert_eq!(link.active.get().app_id, "");

        assert_eq!(call(&kwin, &app, "Hello", &(1i32,)).await, "ok");
        assert_eq!(link.hellos.try_recv(), Ok(1));
        assert_eq!(
            call(&kwin, &app, "ShortcutActivated", &(PRESS,)).await,
            "ok"
        );
        assert_eq!(link.presses.try_recv().unwrap().pointer, (5, 6));
        assert_eq!(link.active.get().app_id, "org.kde.konsole");
        assert_eq!(
            call(&kwin, &app, "ActiveWindowChanged", &window).await,
            "ok"
        );
        assert_eq!(link.active.get().app_id, "org.kde.kate");

        assert_eq!(
            link.outputs.lock().unwrap()[0].work_area.height,
            90,
            "a press reports the outputs too"
        );
        assert_eq!(call(&kwin, &app, "OutputsChanged", &(outputs,)).await, "ok");
        assert_eq!(link.outputs.lock().unwrap()[0].work_area.y, 10);

        // A panel or nothing is active: the window stays a copy's source but takes no paste.
        assert!(link.active.focused().is_some());
        let none = ("", "", "");
        assert_eq!(call(&kwin, &app, "ActiveWindowChanged", &none).await, "ok");
        assert_eq!(link.active.focused(), None);
        assert_eq!(link.active.get().app_id, "org.kde.kate");

        let invalid = "org.freedesktop.DBus.Error.InvalidArgs";
        assert_eq!(
            call(&kwin, &app, "ShortcutActivated", &("{}",)).await,
            invalid
        );
        let bad = ("{3}", "a\nb", "x");
        assert_eq!(
            call(&kwin, &app, "ActiveWindowChanged", &bad).await,
            invalid
        );
        // Not the window before it: its rules would decide for this one's copies (C-112).
        assert!(link.active.get().unidentified);
        assert_eq!(link.active.get().app_id, "");
        assert_eq!(
            call(&kwin, &app, "ActiveWindowChanged", &window).await,
            "ok"
        );
        assert!(!link.active.get().unidentified);
        let nameless = PRESS.replace("\"konsole\"", "\"müsik.exe\"");
        assert_eq!(
            call(&kwin, &app, "ShortcutActivated", &(nameless.as_str(),)).await,
            "ok"
        );
        assert_eq!(link.presses.try_recv().unwrap().window, None);
        assert!(link.active.get().unidentified);
    });
}

/// KWin's `/Scripting`: the first `loadScript` after an unload still finds the old copy.
struct Scripting {
    calls: Arc<Mutex<Vec<String>>>,
    hello: Option<i32>,
    /// Loads that run a script which never greets, before the one that does.
    silent: std::sync::atomic::AtomicU32,
    app: String,
}

#[zbus::interface(name = "org.kde.kwin.Scripting")]
impl Scripting {
    #[zbus(name = "unloadScript")]
    fn unload_script(&self, name: &str) -> bool {
        self.calls.lock().unwrap().push(format!("unload {name}"));
        true
    }

    #[zbus(name = "loadScript")]
    fn load_script(&self, path: &str, name: &str) -> i32 {
        let mut calls = self.calls.lock().unwrap();
        let first = calls.last().is_some_and(|call| call.starts_with("unload"));
        calls.push(format!("load {path} {name}"));
        if first { -1 } else { 0 }
    }

    #[zbus(name = "start")]
    async fn start(&self, #[zbus(connection)] connection: &zbus::Connection) {
        self.calls.lock().unwrap().push("start".to_string());
        let silent = &self.silent;
        if silent.load(Ordering::Relaxed) > 0 {
            silent.fetch_sub(1, Ordering::Relaxed);
        } else if let Some(protocol) = self.hello {
            connection
                .call_method(
                    Some(self.app.as_str()),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "Hello",
                    &(protocol,),
                )
                .await
                .unwrap();
        }
    }
}

async fn fake_kwin(
    app: &zbus::Connection,
    hello: Option<i32>,
) -> (zbus::Connection, Arc<Mutex<Vec<String>>>) {
    fake_kwin_after(app, hello, 0).await
}

async fn fake_kwin_after(
    app: &zbus::Connection,
    hello: Option<i32>,
    silent: u32,
) -> (zbus::Connection, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let kwin = zbus::Connection::session().await.unwrap();
    let scripting = Scripting {
        calls: calls.clone(),
        hello,
        silent: silent.into(),
        app: app.unique_name().unwrap().to_string(),
    };
    kwin.object_server()
        .at("/Scripting", scripting)
        .await
        .unwrap();
    kwin.request_name(KWIN_NAME).await.unwrap();
    (kwin, calls)
}

async fn status_of(rx: &async_channel::Receiver<ScriptStatus>) -> ScriptStatus {
    or(async { rx.recv().await.unwrap() }, async {
        async_io::Timer::after(Duration::from_secs(8)).await;
        panic!("no script status");
    })
    .await
}

#[test]
fn the_script_is_loaded_again_for_each_new_kwin() {
    let _guard = KWIN.lock().unwrap_or_else(|e| e.into_inner());
    block_on(async {
        let app = zbus::Connection::session().await.unwrap();
        let link = bridge::serve(&app).await.unwrap();
        let (kwin, calls) = fake_kwin(&app, Some(1)).await;
        let (tx, rx) = async_channel::unbounded();
        let keeper = keep_loaded(app.clone(), "/x/coppy.js".into(), link.hellos.clone(), tx);
        let checks = async {
            assert_eq!(status_of(&rx).await, ScriptStatus::Running);
            assert_eq!(
                *calls.lock().unwrap(),
                [
                    "unload coppy",
                    "load /x/coppy.js coppy",
                    "load /x/coppy.js coppy",
                    "start"
                ]
            );
            kwin.release_name(KWIN_NAME).await.unwrap();

            // A KWin whose script never says Hello, then one that speaks another protocol.
            let (silent, calls) = fake_kwin(&app, None).await;
            assert!(matches!(status_of(&rx).await, ScriptStatus::Missing { .. }));
            assert_eq!(calls.lock().unwrap().last().unwrap(), "unload coppy");
            silent.release_name(KWIN_NAME).await.unwrap();
            let (newer, _) = fake_kwin(&app, Some(2)).await;
            let why = status_of(&rx).await;
            assert!(
                matches!(&why, ScriptStatus::Missing { why } if why.contains("protocol 2")),
                "{why:?}"
            );
            newer.release_name(KWIN_NAME).await.unwrap();
        };
        or(async { keeper.await.unwrap() }, checks).await;
    });
}

#[test]
fn a_script_that_did_not_greet_is_loaded_again_and_told_once() {
    let _guard = KWIN.lock().unwrap_or_else(|e| e.into_inner());
    block_on(async {
        let app = zbus::Connection::session().await.unwrap();
        let link = bridge::serve(&app).await.unwrap();
        let (kwin, calls) = fake_kwin_after(&app, Some(1), 2).await;
        let (tx, rx) = async_channel::unbounded();
        let keeper = keep_loaded(app.clone(), "/x/coppy.js".into(), link.hellos.clone(), tx);
        let checks = async {
            assert!(matches!(status_of(&rx).await, ScriptStatus::Missing { .. }));
            // Two silent loads of 3 s, with 1 s and 2 s between: the second loss is not told.
            let next = or(async { rx.recv().await.ok() }, async {
                async_io::Timer::after(Duration::from_secs(15)).await;
                None
            });
            assert_eq!(next.await, Some(ScriptStatus::Running));
            let starts = calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| *c == "start")
                .count();
            assert_eq!(starts, 3);
            kwin.release_name(KWIN_NAME).await.unwrap();
        };
        or(async { keeper.await.unwrap() }, checks).await;
    });
}
