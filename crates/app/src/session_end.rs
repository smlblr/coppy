//! A GNOME logout stops the compositor, and GDK ends the process before any `SIGTERM` arrives,
//! so `clear-on-quit` runs from the session manager's `QueryEndSession` (TASK-3.2.1-R2,
//! ADR-019). GTK 4.22 no longer registers a session client itself.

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

/// Registers as a session client and calls `on_signal` for each signal the session manager sends
/// it. Only the name's owner counts: any bus peer can emit a `ClientPrivate` signal on a guessable
/// path (security review MEDIUM-1). The match is in place before `RegisterClient`, so a
/// `QueryEndSession` that follows at once is not lost. Returns when no session manager runs.
pub(crate) async fn register_and_watch<F, Fut>(conn: zbus::Connection, app_id: &str, on_signal: F)
where
    F: Fn(OwnedObjectPath, SessionSignal) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let owner = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(SM_NAME),
        )
        .await
        .ok()
        .and_then(|reply| reply.body().deserialize::<String>().ok());
    let Some(owner) = owner else {
        info!("no session manager to register with");
        return;
    };
    let Ok(rule) = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(owner.as_str())
        .and_then(|rule| rule.interface(CLIENT_INTERFACE))
    else {
        return;
    };
    let Ok(mut stream) = zbus::MessageStream::for_match_rule(rule.build(), &conn, None).await
    else {
        warn!("watching the session manager failed");
        return;
    };
    let startup_id = std::env::var("DESKTOP_AUTOSTART_ID").unwrap_or_default();
    let reply = conn
        .call_method(
            Some(owner.as_str()),
            SM_PATH,
            Some(SM_NAME),
            "RegisterClient",
            &(app_id, startup_id.as_str()),
        )
        .await;
    let client = match reply.and_then(|reply| reply.body().deserialize::<OwnedObjectPath>()) {
        Ok(path) => path,
        Err(error) => {
            info!(?error, "the session manager refused the registration");
            return;
        }
    };
    info!(path = %client.as_str(), "registered with the session manager");
    while let Some(message) = stream.next().await {
        let Ok(message) = message else {
            continue;
        };
        let header = message.header();
        if header.sender().map(|sender| sender.as_str()) != Some(owner.as_str())
            || header.path().map(|path| path.as_str()) != Some(client.as_str())
        {
            continue;
        }
        if let Some(signal) = header.member().and_then(|member| parse(member.as_str())) {
            on_signal(client.clone(), signal).await;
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
