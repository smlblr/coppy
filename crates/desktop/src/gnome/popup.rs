//! GNOME popup backend: trusted-sender subscriptions, the five bridge calls, and the boundary
//! checks on every value (TASK-2.2.3; ADR-005, API-CONTRACT).

use std::collections::HashMap;
use std::time::Duration;

use futures_lite::{Stream, StreamExt, future, stream};
use zbus::names::UniqueName;
use zbus::zvariant::{OwnedValue, Str};

use super::{BRIDGE_OBJECT_PATH, GnomeBridge1Proxy};
use crate::boundary::{self, Violation};
use crate::popup::{
    Combo, FocusToken, PasteOutcome, PopupBackend, PopupPosition, PresentOutcome, PresentRequest,
    ShortcutEvent, SlideOutcome, Target,
};

/// `present` waits the extension's own 1,000 ms plus slack; `paste` its 500 ms focus wait plus
/// slack; `TargetIsTerminal` is a quick property-style read; `slide` is bounded to 2 s.
const CALL_PRESENT: Duration = Duration::from_secs(2);
const CALL_PASTE: Duration = Duration::from_secs(2);
const CALL_TERMINAL: Duration = Duration::from_millis(500);
const CALL_SLIDE: Duration = Duration::from_secs(2);
const CALL_WRITE: Duration = Duration::from_secs(2);
/// A desktop with more monitors than this sends nothing the prediction should trust.
const MAX_WORK_AREAS: usize = 16;

/// The GNOME `PopupBackend`. Construct only from a [`crate::Probe`] whose state is
/// [`crate::BridgeState::Ok`]: `trusted_unique_name` is the connection `gnome::probe` verified as
/// GNOME Shell's own, and every call and subscription goes to that name, never the well-known one.
#[derive(Clone)]
pub struct GnomePopup {
    connection: zbus::Connection,
    trusted_unique_name: UniqueName<'static>,
}

impl GnomePopup {
    pub fn new(connection: zbus::Connection, trusted_unique_name: UniqueName<'static>) -> Self {
        Self {
            connection,
            trusted_unique_name,
        }
    }

    async fn proxy(&self) -> zbus::Result<GnomeBridge1Proxy<'static>> {
        GnomeBridge1Proxy::builder(&self.connection)
            .destination(self.trusted_unique_name.clone())?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
    }

    /// `WorkAreas`, one `(x, y, width, height)` per monitor, bounded; `None` from an extension
    /// without the property or on any failure, and for more rectangles than a desktop has monitors.
    pub async fn work_areas(&self) -> Option<Vec<(i32, i32, i32, i32)>> {
        let proxy = self.proxy().await.ok()?;
        let read = async { proxy.work_areas().await.ok() };
        let timed = future::or(read, async {
            async_io::Timer::after(CALL_TERMINAL).await;
            None
        });
        timed.await.and_then(checked_work_areas)
    }

    /// `TargetIsTerminal`, bounded; on timeout or failure the answer is `false` — the
    /// `KNOWN_TERMINALS` list still catches the listed terminals (§5.8).
    pub async fn target_is_terminal(&self, token: FocusToken) -> bool {
        let Ok(proxy) = self.proxy().await else {
            return false;
        };
        let call = async { proxy.target_is_terminal(token.0).await.ok() };
        let timed = future::or(call, async {
            async_io::Timer::after(CALL_TERMINAL).await;
            None
        });
        timed.await.unwrap_or(false)
    }

    /// `FocusTarget`, bounded (TASK-3.1.1): a token for the focused window now, with the
    /// boundary-checked identity. `None` is a bridge failure; token `0` is "no target".
    pub async fn focus_target(&self) -> Option<(FocusToken, String, String)> {
        let proxy = self.proxy().await.ok()?;
        let call = async { proxy.focus_target().await.ok() };
        let timed = future::or(call, async {
            async_io::Timer::after(CALL_WRITE).await;
            None
        });
        let (token, app_id, wm_class) = timed.await?;
        let violations = [
            boundary::check_id("app_id", &app_id),
            boundary::check_id("wm_class", &wm_class),
        ];
        if let Some(violation) = violations.into_iter().find_map(|result| result.err()) {
            boundary::warn_rejected("FocusTarget", violation);
            return None;
        }
        Some((FocusToken(token), app_id, wm_class))
    }

    /// `WriteSelection`, bounded (TASK-3.1.1): the shell owns the clipboard with one type.
    /// `false` is a refusal or a bridge failure; the caller has already checked the size.
    pub async fn write_selection(&self, mime_type: &str, bytes: Vec<u8>) -> bool {
        let Ok(proxy) = self.proxy().await else {
            return false;
        };
        let mime_type = mime_type.to_string();
        let call = async { proxy.write_selection(&mime_type, bytes).await.is_ok() };
        let timed = future::or(call, async {
            async_io::Timer::after(CALL_WRITE).await;
            false
        });
        timed.await
    }

    async fn subscribe(&self, member: &str) -> Option<zbus::MessageStream> {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(self.trusted_unique_name.as_str())
            .ok()?
            .interface("io.github.smlblr.Coppy.GnomeBridge1")
            .ok()?
            .member(member)
            .ok()?
            .path(BRIDGE_OBJECT_PATH)
            .ok()?
            .build();
        zbus::MessageStream::for_match_rule(rule, &self.connection, None)
            .await
            .ok()
    }
}

/// One decoded, boundary-clean `ShortcutActivated`, before the terminal answer is attached.
struct RawShortcut {
    token: u32,
    pointer: (i32, i32),
    app_id: String,
    wm_class: String,
}

/// The per-message sender re-check beside the match rule's `.sender(...)`: a match rule requests
/// filtering, it does not guarantee it, so the sender is checked on every message (as
/// `subscribe_selection_changed` does).
fn from_trusted(message: &zbus::Message, trusted: &str) -> bool {
    message.header().sender().map(|sender| sender.as_str()) == Some(trusted)
}

fn decode_shortcut(message: &zbus::Message, trusted: &str) -> Option<RawShortcut> {
    if !from_trusted(message, trusted) {
        return None;
    }
    let (token, pointer_x, pointer_y, app_id, wm_class): (u32, i32, i32, String, String) =
        message.body().deserialize().ok()?;
    let violations = [
        boundary::check_id("app_id", &app_id),
        boundary::check_id("wm_class", &wm_class),
        boundary::check_coord("pointer_x", pointer_x),
        boundary::check_coord("pointer_y", pointer_y),
    ];
    if let Some(violation) = violations.into_iter().find_map(|result| result.err()) {
        boundary::warn_rejected("ShortcutActivated", violation);
        return None;
    }
    Some(RawShortcut {
        token,
        pointer: (pointer_x, pointer_y),
        app_id,
        wm_class,
    })
}

fn decode_moved(message: &zbus::Message, trusted: &str) -> Option<(f64, f64)> {
    if !from_trusted(message, trusted) {
        return None;
    }
    let (rel_x, rel_y): (f64, f64) = message.body().deserialize().ok()?;
    if let Err(violation) = boundary::check_rel("rel_x", rel_x) {
        boundary::warn_rejected("PopupMoved", violation);
        return None;
    }
    if let Err(violation) = boundary::check_rel("rel_y", rel_y) {
        boundary::warn_rejected("PopupMoved", violation);
        return None;
    }
    Some((rel_x, rel_y))
}

/// What the app asks the extension's panel button to show (TASK-3.2.4-R3). `icon` is a theme icon
/// name, `menu` the five row labels in order: Open, Pause, Ignore next, Preferences, Quit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelIconState {
    pub visible: bool,
    pub icon: String,
    pub paused: bool,
    pub ignore_next: bool,
    pub label: String,
    pub menu: [String; 5],
}

/// A menu row the extension reports (*Open Coppy* arrives as `PanelIconActivated` again).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    Pause,
    IgnoreNext,
    Preferences,
    Quit,
}

impl PanelAction {
    fn from_wire(name: &str) -> Option<Self> {
        match name {
            "pause" => Some(Self::Pause),
            "ignore-next" => Some(Self::IgnoreNext),
            "preferences" => Some(Self::Preferences),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

fn decode_panel_action(message: &zbus::Message, trusted: &str) -> Option<PanelAction> {
    if !from_trusted(message, trusted) {
        return None;
    }
    let (name,): (String,) = message.body().deserialize().ok()?;
    let action = PanelAction::from_wire(&name);
    if action.is_none() {
        tracing::warn!(
            len = name.len(),
            "PanelMenuActivated carried an unknown action"
        );
    }
    action
}

fn panel_state_dict(state: &PanelIconState) -> Result<HashMap<String, OwnedValue>, Violation> {
    boundary::check_id("icon", &state.icon)?;
    let mut dict: HashMap<String, OwnedValue> = HashMap::new();
    dict.insert("visible".into(), OwnedValue::from(state.visible));
    dict.insert("paused".into(), OwnedValue::from(state.paused));
    dict.insert("ignore-next".into(), OwnedValue::from(state.ignore_next));
    dict.insert(
        "icon".into(),
        OwnedValue::from(Str::from(state.icon.as_str())),
    );
    dict.insert(
        "label".into(),
        OwnedValue::from(Str::from(state.label.as_str())),
    );
    let menu = zbus::zvariant::Array::from(
        state
            .menu
            .iter()
            .map(|label| Str::from(label.as_str()))
            .collect::<Vec<_>>(),
    );
    dict.insert(
        "menu".into(),
        OwnedValue::try_from(zbus::zvariant::Value::Array(menu))
            .map_err(|_| Violation::range("menu"))?,
    );
    Ok(dict)
}

impl GnomePopup {
    /// The extension's panel button: a left click carries a paste target and the button's
    /// bottom-left corner as `pointer` (§5.9 `panel-icon`).
    pub fn panel_icon_events(&self) -> impl Stream<Item = ShortcutEvent> {
        self.shortcut_stream("PanelIconActivated")
    }

    pub fn panel_menu_events(&self) -> impl Stream<Item = PanelAction> {
        let subscriber = self.clone();
        stream::once(())
            .then(move |()| {
                let subscriber = subscriber.clone();
                async move { subscriber.subscribe("PanelMenuActivated").await }
            })
            .map({
                let this = self.clone();
                move |subscription| this.clone().menu_pipeline(subscription)
            })
            .flatten()
    }

    /// Both panel streams, subscribed one after the other. Four match rules added at the same
    /// moment on the app's connection stalled a method reply for 10 s in one run of three (the
    /// ignore-next test, TASK-3.2.4-R3); one at a time did not.
    pub async fn panel_streams(
        &self,
    ) -> (
        impl Stream<Item = ShortcutEvent> + use<>,
        impl Stream<Item = PanelAction> + use<>,
    ) {
        let icons = self.subscribe("PanelIconActivated").await;
        let menus = self.subscribe("PanelMenuActivated").await;
        (
            self.clone().shortcut_pipeline(icons),
            self.clone().menu_pipeline(menus),
        )
    }

    fn menu_pipeline(
        self,
        subscription: Option<zbus::MessageStream>,
    ) -> impl Stream<Item = PanelAction> + use<> {
        let trusted = self.trusted_unique_name.as_str().to_owned();
        stream::iter(subscription)
            .flatten()
            .filter_map(|message| message.ok())
            .filter_map(move |message| decode_panel_action(&message, &trusted))
    }

    /// `SetPanelIcon`, bounded (TASK-3.2.4-R3). `false` is a refusal, a bridge failure or an
    /// extension without the member: the caller then keeps its own tray item.
    pub async fn set_panel_icon(&self, state: &PanelIconState) -> bool {
        let dict = match panel_state_dict(state) {
            Ok(dict) => dict,
            Err(violation) => {
                boundary::warn_rejected("SetPanelIcon", violation);
                return false;
            }
        };
        let Ok(proxy) = self.proxy().await else {
            return false;
        };
        let call = async { proxy.set_panel_icon(dict).await.is_ok() };
        let timed = future::or(call, async {
            async_io::Timer::after(CALL_WRITE).await;
            false
        });
        timed.await
    }
}

impl GnomePopup {
    /// A trusted-sender stream of `member`, a signal carrying `(u i i s s)`: a focus token, two
    /// coordinates, the window's app id and WM class. `ShortcutActivated` and `PanelIconActivated`
    /// share it (the second carries the button's anchor where the first has the pointer).
    fn shortcut_stream(&self, member: &'static str) -> impl Stream<Item = ShortcutEvent> {
        let subscriber = self.clone();
        stream::once(())
            .then(move |()| {
                let subscriber = subscriber.clone();
                async move { subscriber.subscribe(member).await }
            })
            .map({
                let this = self.clone();
                move |subscription| this.clone().shortcut_pipeline(subscription)
            })
            .flatten()
    }

    /// `ShortcutActivated` with the match rule already registered when this returns: a press sent
    /// after that reaches the stream. The plain stream subscribes on its first poll.
    pub async fn subscribed_shortcut_events(&self) -> impl Stream<Item = ShortcutEvent> + use<> {
        let subscription = self.subscribe("ShortcutActivated").await;
        self.clone().shortcut_pipeline(subscription)
    }

    /// The decoding half of [`Self::shortcut_stream`], over a subscription made earlier.
    fn shortcut_pipeline(
        self,
        subscription: Option<zbus::MessageStream>,
    ) -> impl Stream<Item = ShortcutEvent> + use<> {
        let trusted = self.trusted_unique_name.as_str().to_owned();
        let asker = self.clone();
        // The last token's terminal answer: a press that re-sends the stored token (the popup was
        // focused, §5.10) must keep it — asking again would answer false, the popup having focus.
        let last = std::rc::Rc::new(std::cell::Cell::new((0u32, false)));
        stream::iter(subscription)
            .flatten()
            .filter_map(|message| message.ok())
            .filter_map(move |message| decode_shortcut(&message, &trusted))
            .then(move |raw| {
                let asker = asker.clone();
                let last = std::rc::Rc::clone(&last);
                async move {
                    let is_terminal = if raw.token == 0 {
                        false
                    } else if last.get().0 == raw.token {
                        last.get().1
                    } else {
                        let answer = asker.target_is_terminal(FocusToken(raw.token)).await;
                        last.set((raw.token, answer));
                        answer
                    };
                    ShortcutEvent {
                        target: Target {
                            token: FocusToken(raw.token),
                            app_id: raw.app_id,
                            wm_class: raw.wm_class,
                            is_terminal,
                        },
                        pointer: raw.pointer,
                    }
                }
            })
    }
}

impl PopupBackend for GnomePopup {
    fn shortcut_events(&self) -> impl Stream<Item = ShortcutEvent> {
        self.shortcut_stream("ShortcutActivated")
    }

    fn moved_events(&self) -> impl Stream<Item = (f64, f64)> {
        let trusted = self.trusted_unique_name.as_str().to_owned();
        let subscriber = self.clone();
        stream::once(())
            .then(move |()| {
                let subscriber = subscriber.clone();
                async move { subscriber.subscribe("PopupMoved").await }
            })
            .filter_map(|subscription| subscription)
            .flatten()
            .filter_map(|message| message.ok())
            .filter_map(move |message| decode_moved(&message, &trusted))
    }
    async fn present(&self, request: &PresentRequest) -> PresentOutcome {
        let dict = match present_dict(request) {
            Ok(dict) => dict,
            Err(violation) => {
                // The extension would answer InvalidArgument; refuse before the caller does.
                boundary::warn_rejected("PresentPopup", violation);
                return PresentOutcome::Failed;
            }
        };
        let Ok(proxy) = self.proxy().await else {
            return PresentOutcome::Failed;
        };
        let call = async { proxy.present_popup(dict).await };
        let timed = future::or(async { Some(call.await) }, async {
            async_io::Timer::after(CALL_PRESENT).await;
            None
        });
        match timed.await {
            Some(Ok(result)) => match result.as_str() {
                "ok" => PresentOutcome::Placed,
                "no-window" => PresentOutcome::NoWindow,
                "degraded" => PresentOutcome::Degraded,
                other => {
                    tracing::warn!(len = other.len(), "PresentPopup answered an unknown result");
                    PresentOutcome::Failed
                }
            },
            Some(Err(error)) => {
                tracing::warn!(error = ?error, "PresentPopup failed");
                PresentOutcome::Failed
            }
            None => {
                tracing::warn!("PresentPopup timed out");
                PresentOutcome::Failed
            }
        }
    }

    async fn paste(&self, target: &Target, combo: Combo) -> PasteOutcome {
        let Ok(proxy) = self.proxy().await else {
            return PasteOutcome::Failed;
        };
        let wire = combo.as_wire();
        let call = async { proxy.return_focus_and_paste(target.token.0, wire).await };
        let timed = future::or(async { Some(call.await) }, async {
            async_io::Timer::after(CALL_PASTE).await;
            None
        });
        match timed.await {
            Some(Ok(result)) => match result.as_str() {
                "pasted" => PasteOutcome::Pasted,
                "focused" => PasteOutcome::Focused,
                "no-target" => PasteOutcome::NoTarget,
                "timeout" => PasteOutcome::Timeout,
                other => {
                    tracing::warn!(
                        len = other.len(),
                        "ReturnFocusAndPaste answered an unknown result"
                    );
                    PasteOutcome::Failed
                }
            },
            Some(Err(error)) => {
                tracing::warn!(error = ?error, "ReturnFocusAndPaste failed");
                PasteOutcome::Failed
            }
            None => {
                tracing::warn!("ReturnFocusAndPaste timed out");
                PasteOutcome::Failed
            }
        }
    }

    async fn slide(&self, extra_width: i32) -> SlideOutcome {
        let Ok(proxy) = self.proxy().await else {
            return SlideOutcome::Failed;
        };
        let call = async { proxy.slide_popup(extra_width).await };
        let timed = future::or(async { Some(call.await) }, async {
            async_io::Timer::after(CALL_SLIDE).await;
            None
        });
        match timed.await {
            Some(Ok(result)) => match result.as_str() {
                "right" => SlideOutcome::Right,
                "left" => SlideOutcome::Left,
                "no-window" => SlideOutcome::NoWindow,
                other => {
                    tracing::warn!(len = other.len(), "SlidePopup answered an unknown result");
                    SlideOutcome::Failed
                }
            },
            Some(Err(error)) => {
                tracing::warn!(error = ?error, "SlidePopup failed");
                SlideOutcome::Failed
            }
            None => {
                tracing::warn!("SlidePopup timed out");
                SlideOutcome::Failed
            }
        }
    }
}

/// The `a{sv}` request, validated before sending: `screen` must fit the wire's `i`, and the
/// fractions must be finite and within 0..=1 (the extension would answer InvalidArgument anyway).
fn present_dict(request: &PresentRequest) -> Result<HashMap<String, OwnedValue>, Violation> {
    let screen = i32::try_from(request.screen).map_err(|_| Violation::range("screen"))?;
    boundary::check_rel("rel_x", request.rel.0)?;
    boundary::check_rel("rel_y", request.rel.1)?;
    boundary::check_coord("anchor_x", request.anchor.0)?;
    boundary::check_coord("anchor_y", request.anchor.1)?;

    let mode = match request.position {
        PopupPosition::Cursor => "cursor",
        PopupPosition::PanelIcon => "panel-icon",
        PopupPosition::Window => "window",
        PopupPosition::Center => "center",
        PopupPosition::LastPosition => "last-position",
    };
    let mut dict: HashMap<String, OwnedValue> = HashMap::new();
    dict.insert("mode".into(), OwnedValue::from(Str::from(mode)));
    dict.insert("anchor_x".into(), OwnedValue::from(request.anchor.0));
    dict.insert("anchor_y".into(), OwnedValue::from(request.anchor.1));
    dict.insert("screen".into(), OwnedValue::from(screen));
    dict.insert("rel_x".into(), OwnedValue::from(request.rel.0));
    dict.insert("rel_y".into(), OwnedValue::from(request.rel.1));
    Ok(dict)
}

/// Every other bridge coordinate passes `check_coord`; a rectangle outside it would overflow the
/// popup's centring arithmetic, so it is dropped.
fn checked_work_areas(areas: Vec<(i32, i32, i32, i32)>) -> Option<Vec<(i32, i32, i32, i32)>> {
    if areas.len() > MAX_WORK_AREAS {
        return None;
    }
    let size = 1..=boundary::MAX_COORD;
    Some(
        areas
            .into_iter()
            .filter(|&(x, y, w, h)| {
                boundary::check_coord("x", x).is_ok()
                    && boundary::check_coord("y", y).is_ok()
                    && size.contains(&w)
                    && size.contains(&h)
            })
            .collect(),
    )
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn signal_from(sender: &str) -> zbus::Message {
        zbus::Message::signal(
            BRIDGE_OBJECT_PATH,
            "io.github.smlblr.Coppy.GnomeBridge1",
            "PopupMoved",
        )
        .and_then(|builder| builder.sender(sender))
        .and_then(|builder| builder.build(&(0.5f64, 0.5f64)))
        .expect("message")
    }

    // The match rule's `.sender()` and this re-check each stand alone: a test of the stream
    // passes while either one holds, so this pins the re-check by itself.
    #[test]
    fn from_trusted_accepts_only_the_trusted_sender() {
        assert!(from_trusted(&signal_from(":1.7"), ":1.7"));
        assert!(!from_trusted(&signal_from(":1.8"), ":1.7"));
    }

    #[test]
    fn work_areas_out_of_range_are_dropped_and_too_many_are_refused() {
        let good = (0, 32, 1920, 1048);
        assert_eq!(
            checked_work_areas(vec![
                good,
                (i32::MAX, 0, 1920, 1080),
                (0, 0, i32::MAX, 1080),
                (0, 0, 0, 1080),
                (-1920, 0, 1920, -1),
            ]),
            Some(vec![good])
        );
        assert_eq!(checked_work_areas(vec![good; MAX_WORK_AREAS + 1]), None);
        assert_eq!(
            checked_work_areas(vec![good; MAX_WORK_AREAS]).map(|a| a.len()),
            Some(MAX_WORK_AREAS)
        );
    }
}
