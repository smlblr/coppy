use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SelectionNotifyEvent, SELECTION_NOTIFY_EVENT, Time, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut targets_spec: Vec<(String, Vec<u8>)> = Vec::new();
    let mut hold_ms: u64 = 5000;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--target" => {
                if let Some(spec) = args.next() {
                    let (name, val) = if let Some((n, v)) = spec.rsplit_once('=')
                        && (n.ends_with(";charset=utf-8") || !n.contains('='))
                    {
                        (n.to_string(), v.to_string())
                    } else if let Some((n, v)) = spec.split_once('=') {
                        (n.to_string(), v.to_string())
                    } else {
                        (spec, String::new())
                    };
                    let bytes = if Path::new(&val).exists() {
                        std::fs::read(&val)?
                    } else {
                        val.into_bytes()
                    };
                    targets_spec.push((name, bytes));
                }
            }
            "--read" | "--read-focused" => {
                if let Some(target) = args.next() {
                    return read_selection(&target, arg == "--read-focused");
                }
            }
            "--hold-ms" => {
                if let Some(ms_str) = args.next() {
                    hold_ms = ms_str.parse()?;
                }
            }
            _ => {}
        }
    }

    let (conn, screen_num) = x11rb::connect(None)?;
    let screen = &conn.setup().roots[screen_num];

    let clipboard_atom = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
    let targets_atom = conn.intern_atom(false, b"TARGETS")?.reply()?.atom;

    let mut target_map: HashMap<Atom, Vec<u8>> = HashMap::new();
    let mut target_atoms: Vec<Atom> = vec![targets_atom];

    for (name, bytes) in targets_spec {
        let atom = conn.intern_atom(false, name.as_bytes())?.reply()?.atom;
        target_atoms.push(atom);
        target_map.insert(atom, bytes);
    }

    let wid = conn.generate_id()?;
    conn.create_window(
        screen.root_depth,
        wid,
        screen.root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new(),
    )?;

    conn.set_selection_owner(wid, clipboard_atom, Time::CURRENT_TIME)?;
    conn.flush()?;

    let owner_reply = conn.get_selection_owner(clipboard_atom)?.reply()?;
    if owner_reply.owner != wid {
        eprintln!("x11-source: failed to claim CLIPBOARD selection");
        std::process::exit(1);
    }

    println!("x11-source: claimed CLIPBOARD");
    let hold_duration = Duration::from_millis(hold_ms);
    let start = Instant::now();

    loop {
        if let Some(event) = conn.poll_for_event()? {
            match event {
                x11rb::protocol::Event::SelectionRequest(req) => {
                    if req.selection == clipboard_atom {
                        let prop = if req.property == 0 {
                            req.target
                        } else {
                            req.property
                        };

                        if req.target == targets_atom {
                            conn.change_property32(
                                PropMode::REPLACE,
                                req.requestor,
                                prop,
                                AtomEnum::ATOM,
                                &target_atoms,
                            )?;
                            conn.send_event(
                                false,
                                req.requestor,
                                EventMask::NO_EVENT,
                                SelectionNotifyEvent {
                                    response_type: SELECTION_NOTIFY_EVENT,
                                    sequence: 0,
                                    time: req.time,
                                    requestor: req.requestor,
                                    selection: req.selection,
                                    target: req.target,
                                    property: prop,
                                },
                            )?;
                            conn.flush()?;
                        } else if let Some(bytes) = target_map.get(&req.target) {
                            conn.change_property8(
                                PropMode::REPLACE,
                                req.requestor,
                                prop,
                                req.target,
                                bytes,
                            )?;
                            conn.send_event(
                                false,
                                req.requestor,
                                EventMask::NO_EVENT,
                                SelectionNotifyEvent {
                                    response_type: SELECTION_NOTIFY_EVENT,
                                    sequence: 0,
                                    time: req.time,
                                    requestor: req.requestor,
                                    selection: req.selection,
                                    target: req.target,
                                    property: prop,
                                },
                            )?;
                            conn.flush()?;
                        } else {
                            conn.send_event(
                                false,
                                req.requestor,
                                EventMask::NO_EVENT,
                                SelectionNotifyEvent {
                                    response_type: SELECTION_NOTIFY_EVENT,
                                    sequence: 0,
                                    time: req.time,
                                    requestor: req.requestor,
                                    selection: req.selection,
                                    target: req.target,
                                    property: 0,
                                },
                            )?;
                            conn.flush()?;
                        }
                    }
                }
                x11rb::protocol::Event::SelectionClear(ev) => {
                    if ev.selection == clipboard_atom {
                        break;
                    }
                }
                _ => {}
            }
        } else {
            if start.elapsed() >= hold_duration {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    Ok(())
}

/// The XWayland reader's side (TASK-2.4.1): converts CLIPBOARD to `target` the way an X11 app
/// pastes and writes the bytes to stdout; exit 2 when the owner refuses or never answers.
/// `focused`: with a mapped window, asking again while the owner refuses, until KWin has made it the active one.
fn read_selection(target: &str, focused: bool) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write as _;
    let (conn, screen_num) = x11rb::connect(None)?;
    let screen = &conn.setup().roots[screen_num];
    let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
    let target_atom = conn.intern_atom(false, target.as_bytes())?.reply()?.atom;
    let property = conn.intern_atom(false, b"COPPY_READ")?.reply()?.atom;
    let wid = conn.generate_id()?;
    conn.create_window(
        screen.root_depth,
        wid,
        screen.root,
        0,
        0,
        if focused { 200 } else { 1 },
        if focused { 100 } else { 1 },
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?;
    if focused {
        conn.map_window(wid)?;
    }
    conn.convert_selection(wid, clipboard, target_atom, property, Time::CURRENT_TIME)?;
    conn.flush()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(x11rb::protocol::Event::SelectionNotify(ev)) = conn.poll_for_event()? {
            if ev.property == x11rb::NONE && focused {
                std::thread::sleep(Duration::from_millis(50));
                conn.convert_selection(wid, clipboard, target_atom, property, Time::CURRENT_TIME)?;
                conn.flush()?;
                continue;
            }
            if ev.property == x11rb::NONE {
                eprintln!("x11-source: owner refused {target}");
                std::process::exit(2);
            }
            let reply = conn
                .get_property(true, wid, property, AtomEnum::ANY, 0, u32::MAX / 4)?
                .reply()?;
            std::io::stdout().write_all(&reply.value)?;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!("x11-source: no SelectionNotify for {target}");
    std::process::exit(2);
}

