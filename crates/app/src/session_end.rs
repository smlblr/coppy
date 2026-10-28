//! A GNOME logout stops the compositor, and GDK ends the process before any `SIGTERM` arrives,
//! so `clear-on-quit` runs from the session manager's `EndSession` (TASK-3.2.1-R2). GTK 4.22
//! no longer registers a session client itself.

use futures_lite::StreamExt;
use tracing::{info, warn};
use zbus::zvariant::OwnedObjectPath;

pub(crate) const SM_NAME: &str = "org.gnome.SessionManager";
pub(crate) const SM_PATH: &str = "/org/gnome/SessionManager";
pub(crate) const CLIENT_INTERFACE: &str = "org.gnome.SessionManager.ClientPrivate";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionSignal {
    QueryEnd,
    End,
    Cancel,
    Stop,
}

fn parse(member: &str) -> Option<SessionSignal> {
    match member {
        "QueryEndSession" => Some(SessionSignal::QueryEnd),
        "EndSession" => Some(SessionSignal::End),
        "CancelEndSession" => Some(SessionSignal::Cancel),
        "Stop" => Some(SessionSignal::Stop),
        _ => None,
    }
}

/// Registers as a session client; `None` when no session manager runs (KDE, a headless test).
pub(crate) async fn register(conn: &zbus::Connection, app_id: &str) -> Option<OwnedObjectPath> {
    let startup_id = std::env::var("DESKTOP_AUTOSTART_ID").unwrap_or_default();
    let reply = conn
        .call_method(
            Some(SM_NAME),
            SM_PATH,
            Some(SM_NAME),
            "RegisterClient",
            &(app_id, startup_id.as_str()),
        )
        .await;
    match reply.and_then(|reply| reply.body().deserialize::<OwnedObjectPath>()) {
        Ok(path) => {
            info!(path = %path.as_str(), "registered with the session manager");
            Some(path)
        }
        Err(error) => {
            info!(?error, "no session manager to register with");
            None
        }
    }
}

/// Answers the session manager; it waits for this before ending the session.
pub(crate) async fn respond(conn: &zbus::Connection, client: &OwnedObjectPath) {
    if let Err(error) = conn
        .call_method(
            Some(SM_NAME),
            client.as_str(),
            Some(CLIENT_INTERFACE),
            "EndSessionResponse",
            &(true, ""),
        )
        .await
    {
        warn!(?error, "answering the session manager failed");
    }
}

/// Calls `on_signal` for each signal the session manager sends this client, until the stream ends.
pub(crate) async fn watch<F, Fut>(conn: zbus::Connection, client: OwnedObjectPath, on_signal: F)
where
    F: Fn(SessionSignal) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let Ok(rule) = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(CLIENT_INTERFACE)
        .and_then(|rule| rule.path(client.as_str()))
    else {
        return;
    };
    let Ok(mut stream) = zbus::MessageStream::for_match_rule(rule.build(), &conn, None).await
    else {
        warn!("watching the session manager failed");
        return;
    };
    while let Some(Ok(message)) = stream.next().await {
        let header = message.header();
        if let Some(signal) = header.member().and_then(|member| parse(member.as_str())) {
            on_signal(signal).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_client_signals_are_recognised() {
        assert_eq!(parse("QueryEndSession"), Some(SessionSignal::QueryEnd));
        assert_eq!(parse("EndSession"), Some(SessionSignal::End));
        assert_eq!(parse("CancelEndSession"), Some(SessionSignal::Cancel));
        assert_eq!(parse("Stop"), Some(SessionSignal::Stop));
        assert_eq!(parse("Other"), None);
    }
}
