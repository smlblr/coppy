//! Answers `io.github.smlblr.CoppyTestSource1` in headless KWin (TASK-5.3.4), so the E-flows read the clipboard
//! back from another process as they do on GNOME. Only what those flows call; anything else is an unknown method.
//!   kde-test-source KDE_INPUT      KDE_INPUT: the built kde-input, which KWin lets press keys
//! Prints `ready` once the name is owned.

use std::collections::HashMap;
use std::error::Error;
use std::io::Read;
use std::os::fd::{AsFd, BorrowedFd};
use std::process::Command;

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as ext_device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self as ext_offer, ExtDataControlOfferV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self as wlr_device, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self as wlr_offer, ZwlrDataControlOfferV1},
};
use zbus::fdo;

enum Offer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl Offer {
    fn id(&self) -> ObjectId {
        match self {
            Offer::Ext(offer) => offer.id(),
            Offer::Wlr(offer) => offer.id(),
        }
    }

    fn receive(&self, mime: &str, fd: BorrowedFd<'_>) {
        match self {
            Offer::Ext(offer) => offer.receive(mime.into(), fd),
            Offer::Wlr(offer) => offer.receive(mime.into(), fd),
        }
    }
}

#[derive(Default)]
struct State {
    types: HashMap<ObjectId, Vec<String>>,
    selection: Option<Offer>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ExtDataControlManagerV1);
delegate_noop!(State: ZwlrDataControlManagerV1);

macro_rules! device {
    ($device:ty, $device_mod:ident, $offer:ty, $offer_mod:ident, $wrap:path) => {
        impl Dispatch<$device, ()> for State {
            fn event(
                state: &mut Self,
                _: &$device,
                event: $device_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $device_mod::Event::Selection { id } = event {
                    state.selection = id.map($wrap);
                }
            }
            wayland_client::event_created_child!(State, $device, [
                $device_mod::EVT_DATA_OFFER_OPCODE => ($offer, ()),
            ]);
        }
        impl Dispatch<$offer, ()> for State {
            fn event(
                state: &mut Self,
                offer: &$offer,
                event: $offer_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $offer_mod::Event::Offer { mime_type } = event {
                    state.types.entry(offer.id()).or_default().push(mime_type);
                }
            }
        }
    };
}
device!(
    ExtDataControlDeviceV1,
    ext_device,
    ExtDataControlOfferV1,
    ext_offer,
    Offer::Ext
);
device!(
    ZwlrDataControlDeviceV1,
    wlr_device,
    ZwlrDataControlOfferV1,
    wlr_offer,
    Offer::Wlr
);

/// The selection as KWin tells a client that has just asked, and its types.
fn selection() -> Result<(EventQueue<State>, State, Vec<String>), Box<dyn Error>> {
    let (globals, mut queue) = registry_queue_init::<State>(&Connection::connect_to_env()?)?;
    let handle = queue.handle();
    let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
    if let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(&handle, 1..=1, ()) {
        manager.get_data_device(&seat, &handle, ());
    } else {
        let manager: ZwlrDataControlManagerV1 = globals.bind(&handle, 1..=1, ())?;
        manager.get_data_device(&seat, &handle, ());
    }
    let mut state = State::default();
    queue.roundtrip(&mut state)?;
    let types = state
        .selection
        .as_ref()
        .and_then(|offer| state.types.remove(&offer.id()));
    Ok((queue, state, types.unwrap_or_default()))
}

fn read(mime: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let (queue, state, types) = selection()?;
    let offer = state
        .selection
        .filter(|_| types.iter().any(|offered| offered == mime));
    let offer = offer.ok_or_else(|| format!("the clipboard does not offer {mime}"))?;
    let (mut reader, writer) = std::io::pipe()?;
    offer.receive(mime, writer.as_fd());
    queue.flush()?;
    drop(writer);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(bytes)
}

struct TestSource {
    kde_input: String,
}

#[zbus::interface(name = "io.github.smlblr.CoppyTestSource1")]
impl TestSource {
    fn clipboard_mimetypes(&self) -> fdo::Result<Vec<String>> {
        selection()
            .map(|(_, _, types)| types)
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    fn read_clipboard(&self, mime: &str) -> fdo::Result<Vec<u8>> {
        read(mime).map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    /// KWin has no overview open at start.
    fn leave_overview(&self) {}

    /// KWin sends a client its frames without anything moving.
    fn start_frame_probe(&self) {}

    fn tap_shift(&self) -> fdo::Result<()> {
        match Command::new(&self.kde_input)
            .args(["do", "key", "shift"])
            .status()
        {
            Ok(status) if status.success() => Ok(()),
            other => Err(fdo::Error::Failed(format!("kde-input: {other:?}"))),
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let kde_input = std::env::args()
        .nth(1)
        .ok_or("usage: kde-test-source KDE_INPUT")?;
    let _bus = zbus::blocking::connection::Builder::session()?
        .serve_at(
            "/io/github/smlblr/CoppyTestSource",
            TestSource { kde_input },
        )?
        .name("io.github.smlblr.CoppyTestSource")?
        .build()?;
    println!("ready");
    loop {
        std::thread::park();
    }
}
