//! A data-control clipboard source for the KDE flows (TASK-5.1.4): binds the manager the app would
//! (ext, else wlr), offers the given types, takes the selection and serves each `send` from its file.
//!   kde-source --type MIME=FILE [--type MIME=FILE]... [--hold-ms N]   (split at the last `=`: a MIME name can hold one)
//! `FILE` is read at start, so it may be removed once `owned` is printed (the selection is taken);
//! `endless` in its place writes until the reader closes its end.
//! Exits 0 when another client takes the selection (`cancelled`) or after `--hold-ms`.

use std::collections::HashMap;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::process::exit;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self as ext_source, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::{self as wlr_source, ZwlrDataControlSourceV1},
};

#[derive(Clone)]
enum Payload {
    Bytes(Vec<u8>),
    Endless,
}

struct State {
    files: HashMap<String, Payload>,
    done: bool,
}

impl State {
    fn send(&self, mime: &str, fd: OwnedFd) {
        let Some(payload) = self.files.get(mime).cloned() else {
            return;
        };
        let mut file = std::fs::File::from(fd);
        // A reader that stops early (an over-cap type) closes its end: that is not our failure. On a
        // thread, so an endless type does not hold up the others.
        std::thread::spawn(move || match payload {
            Payload::Bytes(bytes) => {
                let _ = file.write_all(&bytes);
            }
            Payload::Endless => while file.write_all(&[b'x'; 65536]).is_ok() {},
        });
    }
}

fn fail(message: &str) -> ! {
    eprintln!("kde-source: {message}");
    exit(2)
}

macro_rules! ignore_events {
    ($($ty:ty),*) => {$(
        impl Dispatch<$ty, ()> for State {
            fn event(_: &mut Self, _: &$ty, _: <$ty as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_seat::WlSeat,
    ExtDataControlManagerV1,
    ZwlrDataControlManagerV1,
    ExtDataControlOfferV1,
    ZwlrDataControlOfferV1
);

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(_: &mut Self, _: &ExtDataControlDeviceV1, _: <ExtDataControlDeviceV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    wayland_client::event_created_child!(State, ExtDataControlDeviceV1, [
        wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for State {
    fn event(_: &mut Self, _: &ZwlrDataControlDeviceV1, _: <ZwlrDataControlDeviceV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    wayland_client::event_created_child!(State, ZwlrDataControlDeviceV1, [
        wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtDataControlSourceV1, ()> for State {
    fn event(state: &mut Self, _: &ExtDataControlSourceV1, event: ext_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            ext_source::Event::Send { mime_type, fd } => state.send(&mime_type, fd),
            ext_source::Event::Cancelled => state.done = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for State {
    fn event(state: &mut Self, _: &ZwlrDataControlSourceV1, event: wlr_source::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wlr_source::Event::Send { mime_type, fd } => state.send(&mime_type, fd),
            wlr_source::Event::Cancelled => state.done = true,
            _ => {}
        }
    }
}

fn main() {
    let mut types: Vec<(String, Payload)> = Vec::new();
    let mut hold_ms: Option<u64> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--type" => {
                let spec = args.next().unwrap_or_else(|| fail("--type needs MIME=FILE"));
                let (mime, file) = spec.rsplit_once('=').unwrap_or_else(|| fail("--type needs MIME=FILE"));
                let payload = if file == "endless" {
                    Payload::Endless
                } else {
                    Payload::Bytes(std::fs::read(file).unwrap_or_else(|e| fail(&format!("{file}: {e}"))))
                };
                types.push((mime.to_string(), payload));
            }
            "--hold-ms" => {
                hold_ms = Some(args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| fail("--hold-ms needs a number")));
            }
            _ => fail("usage: kde-source --type MIME=FILE... [--hold-ms N]"),
        }
    }
    if types.is_empty() {
        fail("usage: kde-source --type MIME=FILE... [--hold-ms N]");
    }
    if let Some(ms) = hold_ms {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            exit(0);
        });
    }
    let conn = Connection::connect_to_env().unwrap_or_else(|e| fail(&format!("connect: {e}")));
    let (globals, mut queue) = registry_queue_init::<State>(&conn).unwrap_or_else(|e| fail(&format!("registry: {e}")));
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).unwrap_or_else(|e| fail(&format!("wl_seat: {e}")));
    if let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(&qh, 1..=1, ()) {
        let source = manager.create_data_source(&qh, ());
        for (mime, _) in &types {
            source.offer(mime.clone());
        }
        manager.get_data_device(&seat, &qh, ()).set_selection(Some(&source));
    } else if let Ok(manager) = globals.bind::<ZwlrDataControlManagerV1, _, _>(&qh, 1..=2, ()) {
        let source = manager.create_data_source(&qh, ());
        for (mime, _) in &types {
            source.offer(mime.clone());
        }
        manager.get_data_device(&seat, &qh, ()).set_selection(Some(&source));
    } else {
        fail("no data-control global");
    }
    let mut state = State {
        files: types.into_iter().collect(),
        done: false,
    };
    queue.roundtrip(&mut state).unwrap_or_else(|e| fail(&format!("roundtrip: {e}")));
    println!("owned");
    while !state.done {
        queue.blocking_dispatch(&mut state).unwrap_or_else(|e| fail(&format!("dispatch: {e}")));
    }
}
