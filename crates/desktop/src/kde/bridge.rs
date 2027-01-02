//! `KWinBridge1`: what Coppy's KWin script tells the app (ADR-024; `API-CONTRACT.md` of Phase-5.2).

use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use zbus::message::Header;
use zbus::names::BusName;

use crate::boundary::{self, Violation, check_coord, check_id};
use crate::placement::{Output, Rect};

pub const OBJECT_PATH: &str = "/io/github/smlblr/Coppy/KWinBridge1";
/// The `#[interface]` literal, repeated here for callers; `tests/kwin_bridge.rs` uses it.
pub const INTERFACE: &str = "io.github.smlblr.Coppy.KWinBridge1";
pub const KWIN_NAME: &str = "org.kde.KWin";
pub const PROTOCOL: i32 = 1;

const MAX_PRESS_BYTES: usize = 8 * 1024;
const MAX_OUTPUTS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PressWindow {
    pub id: String,
    pub app_id: String,
    pub resource_class: String,
    pub frame: Rect,
}

/// One press of the popup shortcut, as KWin saw the session at that moment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Press {
    pub pointer: (i32, i32),
    /// The output under the pointer, an index into `outputs`.
    pub output: usize,
    pub outputs: Vec<Output>,
    /// `None` when no window that can be pasted into is active.
    pub window: Option<PressWindow>,
}

fn check_rect(field: &'static str, rect: &Rect) -> Result<(), Violation> {
    for value in [rect.x, rect.y, rect.width, rect.height] {
        check_coord(field, value)?;
    }
    if rect.width <= 0 || rect.height <= 0 {
        return Err(Violation::range(field));
    }
    Ok(())
}

fn check_outputs(outputs: &[Output]) -> Result<(), Violation> {
    if outputs.is_empty() || outputs.len() > MAX_OUTPUTS {
        return Err(Violation::count("outputs", outputs.len()));
    }
    for output in outputs {
        check_id("output name", &output.name)?;
        check_rect("output geometry", &output.geometry)?;
        check_rect("work area", &output.work_area)?;
    }
    Ok(())
}

/// `OutputsChanged`: the press's own `outputs`, under the same bounds.
pub fn parse_outputs(json: &str) -> Result<Vec<Output>, Violation> {
    if json.len() > MAX_PRESS_BYTES {
        return Err(Violation::length("outputs", json.len()));
    }
    let outputs: Vec<Output> =
        serde_json::from_str(json).map_err(|_| Violation::character("outputs"))?;
    check_outputs(&outputs)?;
    Ok(outputs)
}

/// A window whose ids break the bounds is left out and named beside the press (C-112).
pub fn parse_press(json: &str) -> Result<(Press, Option<Violation>), Violation> {
    if json.len() > MAX_PRESS_BYTES {
        return Err(Violation::length("press", json.len()));
    }
    let mut press: Press = serde_json::from_str(json).map_err(|_| Violation::character("press"))?;
    check_coord("pointer", press.pointer.0)?;
    check_coord("pointer", press.pointer.1)?;
    check_outputs(&press.outputs)?;
    if press.output >= press.outputs.len() {
        return Err(Violation::range("output"));
    }
    let mut unidentified = None;
    if let Some(window) = &press.window {
        check_rect("window frame", &window.frame)?;
        unidentified = check_window(&window.id, &window.app_id, &window.resource_class).err();
    }
    if unidentified.is_some() {
        press.window = None;
    }
    Ok((press, unidentified))
}

fn check_window(id: &str, app_id: &str, resource_class: &str) -> Result<(), Violation> {
    check_id("window id", id)?;
    check_id("app_id", app_id)?;
    check_id("resource class", resource_class)
}

/// The window that last became active; empty strings until the script reports one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveWindow {
    pub id: String,
    pub app_id: String,
    pub resource_class: String,
    /// Its ids broke the bounds: a copy made in it is dropped, as on GNOME (C-112).
    pub unidentified: bool,
}

impl ActiveWindow {
    fn unidentified() -> Self {
        Self {
            unidentified: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Default)]
struct Reported {
    window: ActiveWindow,
    /// False while a panel, a launcher, Coppy itself or nothing is active: keys would not reach `window`.
    focused: bool,
    /// Counts the reports: the popup itself is never reported, so a paste can only tell that the focus came
    /// back from a report made after the popup closed (C-113).
    reports: u64,
}

/// Written on zbus's executor, read by the capture thread for each copy and by a paste.
#[derive(Debug, Clone)]
pub struct SharedActive {
    reported: Arc<Mutex<Reported>>,
    changed: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

impl Default for SharedActive {
    fn default() -> Self {
        Self {
            reported: Arc::default(),
            changed: async_channel::bounded(1),
        }
    }
}

impl SharedActive {
    pub fn get(&self) -> ActiveWindow {
        self.lock().window.clone()
    }

    pub fn set(&self, window: ActiveWindow) {
        {
            let mut reported = self.lock();
            reported.window = window;
            reported.focused = true;
            reported.reports += 1;
        }
        let _ = self.changed.0.force_send(());
    }

    /// No window that can be pasted into is active; a copy still belongs to the last one.
    pub fn lost_focus(&self) {
        let mut reported = self.lock();
        reported.focused = false;
        reported.reports += 1;
    }

    /// The window that gets the keys now, when it is one KWin named.
    pub fn focused(&self) -> Option<ActiveWindow> {
        let reported = self.lock();
        (reported.focused && !reported.window.id.is_empty()).then(|| reported.window.clone())
    }

    pub fn reports(&self) -> u64 {
        self.lock().reports
    }

    /// Returns once KWin reports `id` active after the first `mark` reports. For one waiter at a time.
    pub async fn returned_to(&self, id: &str, mark: u64) {
        loop {
            {
                let reported = self.lock();
                if reported.reports > mark && reported.focused && reported.window.id == id {
                    return;
                }
            }
            let _ = self.changed.1.recv().await;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Reported> {
        self.reported.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The outputs and their work areas as KWin last reported them; empty until it has.
pub type SharedOutputs = Arc<Mutex<Vec<Output>>>;

/// The app's end of a served bridge.
#[derive(Clone)]
pub struct KWinLink {
    /// The protocol of each `Hello`, for [`super::script`].
    pub hellos: async_channel::Receiver<i32>,
    pub presses: async_channel::Receiver<Press>,
    pub active: SharedActive,
    pub outputs: SharedOutputs,
}

impl KWinLink {
    /// A link nothing will ever arrive on.
    pub fn unserved() -> Self {
        Self {
            hellos: async_channel::bounded(1).1,
            presses: async_channel::bounded(1).1,
            active: SharedActive::default(),
            outputs: SharedOutputs::default(),
        }
    }
}

/// The contract's two refusals. zbus's derive cannot mix its own names with `org.freedesktop.DBus`'s.
#[derive(Debug)]
enum Refusal {
    AccessDenied,
    InvalidArgs(&'static str),
}

impl zbus::DBusError for Refusal {
    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<zbus::Message> {
        let text = self.description().unwrap_or_default();
        zbus::Message::error(call, self.name())?.build(&(text,))
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        zbus::names::ErrorName::from_static_str_unchecked(match self {
            Self::AccessDenied => "io.github.smlblr.Coppy.Error.AccessDenied",
            Self::InvalidArgs(_) => "org.freedesktop.DBus.Error.InvalidArgs",
        })
    }

    fn description(&self) -> Option<&str> {
        Some(match self {
            Self::AccessDenied => "only KWin may call this interface",
            Self::InvalidArgs(field) => field,
        })
    }
}

fn refuse(event: &'static str) -> impl Fn(Violation) -> Refusal {
    move |violation| {
        boundary::warn_rejected(event, violation);
        Refusal::InvalidArgs(violation.field)
    }
}

struct KWinBridge1 {
    hellos: async_channel::Sender<i32>,
    presses: async_channel::Sender<Press>,
    active: SharedActive,
    outputs: SharedOutputs,
}

/// ADR-005's rule, mirrored: the sender must own `org.kde.KWin` now, not when the app started.
async fn check_caller(connection: &zbus::Connection, header: &Header<'_>) -> Result<(), Refusal> {
    let owner = async {
        zbus::fdo::DBusProxy::new(connection)
            .await
            .ok()?
            .get_name_owner(BusName::from_static_str(KWIN_NAME).ok()?)
            .await
            .ok()
    }
    .await;
    match (owner, header.sender()) {
        (Some(owner), Some(sender)) if owner.as_str() == sender.as_str() => Ok(()),
        _ => {
            tracing::warn!("KWinBridge1 call refused: the sender does not own {KWIN_NAME}");
            Err(Refusal::AccessDenied)
        }
    }
}

#[zbus::interface(name = "io.github.smlblr.Coppy.KWinBridge1")]
impl KWinBridge1 {
    async fn hello(
        &self,
        protocol: i32,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refusal> {
        check_caller(connection, &header).await?;
        let _ = self.hellos.force_send(protocol);
        Ok(())
    }

    async fn shortcut_activated(
        &self,
        press: &str,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refusal> {
        check_caller(connection, &header).await?;
        let (press, unidentified) = parse_press(press).map_err(refuse("ShortcutActivated"))?;
        if let Some(violation) = unidentified {
            boundary::warn_rejected("ShortcutActivated", violation);
            self.active.set(ActiveWindow::unidentified());
        }
        if let Some(window) = &press.window {
            self.active.set(ActiveWindow {
                id: window.id.clone(),
                app_id: window.app_id.clone(),
                resource_class: window.resource_class.clone(),
                unidentified: false,
            });
        }
        self.outputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&press.outputs);
        // Full means the main loop is stuck: presses it could only replay late are dropped.
        let _ = self.presses.try_send(press);
        Ok(())
    }

    async fn active_window_changed(
        &self,
        window_id: &str,
        app_id: &str,
        resource_class: &str,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refusal> {
        check_caller(connection, &header).await?;
        if window_id.is_empty() {
            tracing::debug!("kde: no window has the focus");
            self.active.lost_focus();
            return Ok(());
        }
        if let Err(violation) = check_window(window_id, app_id, resource_class) {
            self.active.set(ActiveWindow::unidentified());
            return Err(refuse("ActiveWindowChanged")(violation));
        }
        tracing::debug!(app_id, "kde: active window changed");
        self.active.set(ActiveWindow {
            id: window_id.to_string(),
            app_id: app_id.to_string(),
            resource_class: resource_class.to_string(),
            unidentified: false,
        });
        Ok(())
    }

    async fn outputs_changed(
        &self,
        outputs: &str,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refusal> {
        check_caller(connection, &header).await?;
        let outputs = parse_outputs(outputs).map_err(refuse("OutputsChanged"))?;
        tracing::debug!(count = outputs.len(), work_area = ?outputs[0].work_area, "kde: outputs changed");
        *self.outputs.lock().unwrap_or_else(PoisonError::into_inner) = outputs;
        Ok(())
    }

    #[zbus(property)]
    fn protocol_version(&self) -> u32 {
        PROTOCOL.unsigned_abs()
    }
}

/// Serves the bridge. Call it before the app requests its bus name: the press that activates the
/// app is delivered as soon as the name has an owner.
pub async fn serve(connection: &zbus::Connection) -> zbus::Result<KWinLink> {
    let (hellos_tx, hellos) = async_channel::bounded(1);
    let (presses_tx, presses) = async_channel::bounded(8);
    let active = SharedActive::default();
    let outputs = SharedOutputs::default();
    connection
        .object_server()
        .at(
            OBJECT_PATH,
            KWinBridge1 {
                hellos: hellos_tx,
                presses: presses_tx,
                active: active.clone(),
                outputs: outputs.clone(),
            },
        )
        .await?;
    Ok(KWinLink {
        hellos,
        presses,
        active,
        outputs,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"pointer":[960,540],"output":0,
        "outputs":[{"name":"Virtual-0","geometry":[0,0,1920,1080],"work_area":[0,0,1920,1036]}],
        "window":{"id":"{dcad8f87-1}","app_id":"org.kde.konsole","resource_class":"konsole","frame":[718,382,484,316]}}"#;

    fn violation(json: &str) -> &'static str {
        parse_press(json).unwrap_err().field
    }

    fn with_outputs(count: usize) -> String {
        let output = r#"{"name":"V","geometry":[0,0,10,10],"work_area":[0,0,10,10]}"#;
        format!(
            r#"{{"pointer":[0,0],"output":0,"outputs":[{}],"window":null}}"#,
            vec![output; count].join(",")
        )
    }

    #[test]
    fn the_contracts_example_parses() {
        let (press, unidentified) = parse_press(EXAMPLE).unwrap();
        assert!(unidentified.is_none());
        assert_eq!(press.pointer, (960, 540));
        assert_eq!(press.outputs[press.output].work_area.height, 1036);
        assert_eq!(press.window.unwrap().app_id, "org.kde.konsole");
        assert_eq!(parse_press(&with_outputs(16)).unwrap().0.window, None);
    }

    #[test]
    fn a_press_outside_the_bounds_is_refused() {
        assert_eq!(
            violation(&format!("{EXAMPLE}{}", " ".repeat(8192))),
            "press"
        );
        assert_eq!(violation("{}"), "press");
        assert_eq!(violation(&with_outputs(0)), "outputs");
        assert_eq!(violation(&with_outputs(17)), "outputs");
        let change = |from: &str, to: &str| {
            assert!(EXAMPLE.contains(from), "{from}");
            violation(&EXAMPLE.replace(from, to))
        };
        assert_eq!(change("\"output\":0", "\"output\":1"), "output");
        assert_eq!(change("\"output\":0", "\"output\":-1"), "press");
        assert_eq!(change("[960,540]", "[40000,540]"), "pointer");
        assert_eq!(change("[0,0,1920,1036]", "[0,0,1920,0]"), "work area");
        assert_eq!(
            change("[0,0,1920,1080]", "[0,0,1920,99999]"),
            "output geometry"
        );
        assert_eq!(
            change("[718,382,484,316]", "[718,382,-1,316]"),
            "window frame"
        );
    }

    #[test]
    fn reported_outputs_have_the_presss_bounds() {
        let list = |count: usize| {
            let output = r#"{"name":"V","geometry":[0,0,10,10],"work_area":[0,2,10,8]}"#;
            format!("[{}]", vec![output; count].join(","))
        };
        assert_eq!(parse_outputs(&list(16)).unwrap()[15].work_area.y, 2);
        let refused = |json: &str| parse_outputs(json).unwrap_err().field;
        assert_eq!(refused(&list(0)), "outputs");
        assert_eq!(refused(&list(17)), "outputs");
        assert_eq!(refused("{}"), "outputs");
        assert_eq!(
            refused(&format!("{}{}", list(1), " ".repeat(8192))),
            "outputs"
        );
        assert_eq!(
            refused(&list(1).replace("[0,2,10,8]", "[0,2,10,0]")),
            "work area"
        );
    }

    #[test]
    fn a_window_with_unusable_ids_costs_the_target_not_the_press() {
        let long = "x".repeat(256);
        for (from, to, field) in [
            ("org.kde.konsole", "org\\nkde", "app_id"),
            ("\"konsole\"", "\"müsik.exe\"", "resource class"),
            ("{dcad8f87-1}", long.as_str(), "window id"),
        ] {
            assert!(EXAMPLE.contains(from), "{from}");
            let (press, unidentified) = parse_press(&EXAMPLE.replace(from, to)).unwrap();
            assert_eq!(press.window, None);
            assert_eq!(press.pointer, (960, 540));
            assert_eq!(unidentified.unwrap().field, field);
        }
    }
}
