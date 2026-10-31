//! The `App1` D-Bus service — the app's half of CONSTITUTION §14's health check
//! (TASK-0.1.4; PROJECT-PLAN §2.4, `Phase-0.1-Backend-Foundations/API-CONTRACT.md`) and the
//! CLI's window into the history (TASK-3.1.2; this folder's `API-CONTRACT.md`).

use std::collections::HashMap;
use std::future::Future;
use std::os::unix::fs::FileTypeExt;
use std::pin::Pin;

use zbus::fdo::RequestNameFlags;
use zbus::zvariant::{OwnedFd, OwnedValue, Value};
use zbus::{DBusError, interface};

/// The app's well-known bus name; owning it is Coppy's single-instance mechanism, so the GTK
/// application runs `NON_UNIQUE` and zbus holds the name (PHASE-0.1-PLAN §2).
pub const BUS_NAME: &str = "io.github.smlblr.Coppy";

/// Owned once the app listens for the shell's `ShortcutActivated`: the extension replays a press it
/// kept while it started the app only then (ADR-023, `C-061`).
pub const READY_BUS_NAME: &str = "io.github.smlblr.Coppy.Ready";

/// The `App1` interface name. `#[interface]` needs a literal, so `tests/app1.rs` asserts the
/// served interface carries this constant; every caller uses it instead of its own copy.
pub const INTERFACE: &str = "io.github.smlblr.Coppy.App1";

/// The object path `App1` is served at (PROJECT-PLAN §2.4).
pub const OBJECT_PATH: &str = "/io/github/smlblr/Coppy";

/// `App1`'s named errors (API-CONTRACT's table). The prefix is the wire name's body, so the
/// names leave this enum and never a call site's string.
#[derive(DBusError, Debug)]
#[zbus(prefix = "io.github.smlblr.Coppy.Error")]
pub enum App1Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    InvalidArgument(String),
    NotFound(String),
    NoSuchType(String),
    TooLarge(String),
    BridgeUnavailable(String),
}

impl From<zbus::zvariant::Error> for App1Error {
    fn from(error: zbus::zvariant::Error) -> Self {
        Self::ZBus(zbus::Error::Variant(error))
    }
}

/// One item as `App1.Get`'s `a{sv}` dictionary (API-CONTRACT → `Get`'s `item`): absent options
/// are absent keys, not empty strings (`pin` is `""` for a pin without a letter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemView {
    pub title: String,
    pub application: Option<String>,
    pub first_copied_at: i64,
    pub last_copied_at: i64,
    pub number_of_copies: u32,
    pub pin: Option<String>,
    pub types: Vec<String>,
    pub text: Option<String>,
}

/// What the app implements (ADR-004: the core keeps no GTK or GLib). Every method answers
/// through a future, so a handler can hand the request to the GTK main context and await its
/// reply without ever blocking the zbus executor (TASK-2.3.3-R1/R2).
pub trait App1Handler: Send + Sync + 'static {
    fn get(&self, number: u32, selected: bool) -> App1Future<ItemView>;
    fn select(&self, number: u32, paste: bool) -> App1Future<String>;
    fn read_content(&self, number: u32, mime_type: String, file: std::fs::File) -> App1Future<u64>;
    fn delete(&self, number: u32) -> App1Future<()>;
    fn clear(&self, all: bool) -> App1Future<()>;
}

/// The boxed future every [`App1Handler`] method returns (object-safe, and `Send` because the
/// zbus executor hands calls to a thread pool).
pub type App1Future<T> = Pin<Box<dyn Future<Output = Result<T, App1Error>> + Send + 'static>>;

/// `number` is 1-based over the display list (§5.13 D9): `0` and `count + 1` are both refusals.
/// The rule lives here only, so the CLI and every handler answer alike.
pub fn resolve_number(number: u32, count: usize) -> Result<usize, App1Error> {
    if number == 0 || number as usize > count {
        return Err(App1Error::NotFound(format!("No item {number}")));
    }
    Ok(number as usize - 1)
}

/// `ReadContent`'s MIME name: RFC 6838 restricted names plus parameters (API-CONTRACT).
pub fn validate_mime_type(mime_type: &str) -> Result<(), App1Error> {
    let name_ok = !mime_type.is_empty()
        && mime_type.len() <= 255
        && mime_type.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'&'
                        | b'^'
                        | b'_'
                        | b'.'
                        | b'+'
                        | b'='
                        | b';'
                        | b'/'
                        | b'-'
                )
        });
    if name_ok {
        Ok(())
    } else {
        Err(App1Error::InvalidArgument(
            "Invalid argument: mime_type".to_string(),
        ))
    }
}

/// `ReadContent`'s fd must be a pipe or a regular file the caller opened for writing — anything
/// else (a directory, a socket, a read end) is a caller bug, refused before the store is touched.
pub fn read_file_from_fd(fd: OwnedFd) -> Result<std::fs::File, App1Error> {
    let file = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
    let file_type = file
        .metadata()
        .map_err(|_| App1Error::InvalidArgument("Invalid argument: fd".to_string()))?
        .file_type();
    let access = rustix::fs::fcntl_getfl(&file)
        .map_err(|_| App1Error::InvalidArgument("Invalid argument: fd".to_string()))?
        & rustix::fs::OFlags::ACCMODE;
    let writable = access == rustix::fs::OFlags::WRONLY || access == rustix::fs::OFlags::RDWR;
    if writable && (file_type.is_fifo() || file_type.is_file()) {
        Ok(file)
    } else {
        Err(App1Error::InvalidArgument(
            "Invalid argument: fd".to_string(),
        ))
    }
}

fn owned<T>(value: T) -> Result<OwnedValue, App1Error>
where
    Value<'static>: From<T>,
{
    OwnedValue::try_from(&Value::from(value)).map_err(App1Error::from)
}

fn item_dict(view: &ItemView) -> Result<HashMap<String, OwnedValue>, App1Error> {
    let mut dict = HashMap::new();
    dict.insert("title".to_string(), owned(view.title.clone())?);
    if let Some(application) = &view.application {
        dict.insert("application".to_string(), owned(application.clone())?);
    }
    dict.insert("first_copied_at".to_string(), owned(view.first_copied_at)?);
    dict.insert("last_copied_at".to_string(), owned(view.last_copied_at)?);
    dict.insert(
        "number_of_copies".to_string(),
        owned(view.number_of_copies)?,
    );
    if let Some(pin) = &view.pin {
        dict.insert("pin".to_string(), owned(pin.clone())?);
    }
    dict.insert("types".to_string(), owned(view.types.clone())?);
    if let Some(text) = &view.text {
        dict.insert("text".to_string(), owned(text.clone())?);
    }
    Ok(dict)
}

/// The `App1` interface (API-CONTRACT). `App1` answers any caller on the session bus (ADR-015):
/// a same-user process can read the store directly, so a check would only look like protection.
pub struct App1 {
    pub on_toggle: Box<dyn Fn() + Send + Sync>,
    pub handler: Box<dyn App1Handler>,
}

#[interface(name = "io.github.smlblr.Coppy.App1")]
impl App1 {
    #[zbus(property)]
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    #[zbus(name = "TogglePopup")]
    fn toggle_popup(&self) {
        (self.on_toggle)();
    }

    #[zbus(out_args("item"))]
    async fn get(
        &self,
        number: u32,
        selected: bool,
    ) -> Result<HashMap<String, OwnedValue>, App1Error> {
        let view = self.handler.get(number, selected).await?;
        item_dict(&view)
    }

    #[zbus(out_args("title"))]
    async fn select(&self, number: u32, paste: bool) -> Result<String, App1Error> {
        self.handler.select(number, paste).await
    }

    #[zbus(out_args("written"))]
    async fn read_content(
        &self,
        number: u32,
        mime_type: String,
        fd: OwnedFd,
    ) -> Result<u64, App1Error> {
        validate_mime_type(&mime_type)?;
        let file = read_file_from_fd(fd)?;
        self.handler.read_content(number, mime_type, file).await
    }

    async fn delete(&self, number: u32) -> Result<(), App1Error> {
        self.handler.delete(number).await
    }

    async fn clear(&self, all: bool) -> Result<(), App1Error> {
        self.handler.clear(all).await
    }
}

/// Serves `App1` on an existing connection: registers the object at [`OBJECT_PATH`] **before**
/// requesting [`BUS_NAME`] with `DoNotQueue`, so a second instance fails rather than queueing
/// behind the first (zbus surfaces a taken name as `Error::NameTaken`).
pub async fn serve(
    connection: &zbus::Connection,
    on_toggle: impl Fn() + Send + Sync + 'static,
    handler: impl App1Handler,
) -> zbus::Result<()> {
    connection
        .object_server()
        .at(
            OBJECT_PATH,
            App1 {
                on_toggle: Box::new(on_toggle),
                handler: Box::new(handler),
            },
        )
        .await?;
    connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn fd(file: impl Into<std::os::fd::OwnedFd>) -> OwnedFd {
        OwnedFd::from(file.into())
    }

    #[test]
    fn the_item_dictionary_carries_the_contracts_wire_types() {
        let mut view = ItemView {
            title: "t".to_string(),
            application: None,
            first_copied_at: 1_729_605_787_123,
            last_copied_at: 1_729_605_787_124,
            number_of_copies: 2,
            pin: Some(String::new()),
            types: vec!["text/plain".to_string()],
            text: None,
        };
        let dict = item_dict(&view).unwrap();
        for (key, signature) in [
            ("first_copied_at", "x"),
            ("last_copied_at", "x"),
            ("number_of_copies", "u"),
            ("pin", "s"),
            ("title", "s"),
            ("types", "as"),
        ] {
            assert_eq!(dict[key].value_signature().to_string(), signature, "{key}");
        }
        // A pin without a letter is the empty string, not an absent key (`ItemView`'s doc).
        assert_eq!(
            String::try_from(dict["pin"].try_clone().unwrap()).unwrap(),
            ""
        );
        view.pin = None;
        assert!(!item_dict(&view).unwrap().contains_key("pin"));
    }

    #[test]
    fn read_file_from_fd_accepts_only_writable_pipes_and_files() {
        let (reader, writer) = std::io::pipe().unwrap();
        assert!(read_file_from_fd(fd(writer)).is_ok());
        assert!(matches!(
            read_file_from_fd(fd(reader)),
            Err(App1Error::InvalidArgument(_))
        ));

        let temp = tempfile::NamedTempFile::new().unwrap();
        let read_only = std::fs::File::open(temp.path()).unwrap();
        assert!(matches!(
            read_file_from_fd(fd(read_only)),
            Err(App1Error::InvalidArgument(_))
        ));
        let write_only = std::fs::OpenOptions::new()
            .write(true)
            .open(temp.path())
            .unwrap();
        assert!(read_file_from_fd(fd(write_only)).is_ok());
        let read_write = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(temp.path())
            .unwrap();
        assert!(read_file_from_fd(fd(read_write)).is_ok());
    }
}
