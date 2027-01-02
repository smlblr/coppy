//! Real input, screenshots and window geometry for the KDE checks (TASK-5.2.2). KWin gives a client the
//! first two only when a `.desktop` file names them for its executable: tests/support/kde-input.sh writes it.
//!   kde-input do COMMAND...      move X Y · down|up [left|right] · key|press|release NAME · type TEXT · sleep MS
//!                                time: prints the epoch in ms, once KWin has the commands before it
//!   kde-input shot FILE.png      the whole workspace
//!   kde-input shots DIR N        N shots in a row: DIR/00.png …, each named with its time on stdout
//!   kde-input strays BEFORE.png AFTER.png FRAME.png X Y W H  IX IY IW IH
//!                                `strays=N shown=BOOL`: pixels outside both rectangles that FRAME shares with
//!                                neither image, and whether the first rectangle has changed since BEFORE
//!   kde-input tray               stands in for Plasma's tray (TASK-5.3.3): owns the watcher and plasmashell names
//!                                on two connections, prints `registered NAME`, and sends what stdin says:
//!                                host|watcher|stranger activate X Y · secondary · menu ID
//!   kde-input scale N            sets the output's scale; KWin's own --scale only enlarges a virtual output
//!   kde-input shade BEFORE.png FRAME.png X Y W H   the shadow around a rectangle, see `shade`
//!   kde-input watch              prints what tests/support/kde-watch.js reports, one JSON object a line

use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use wayland_protocols_plasma::output_device::v2::client::{
    kde_output_device_mode_v2::KdeOutputDeviceModeV2, kde_output_device_v2, kde_output_device_v2::KdeOutputDeviceV2,
};
use wayland_protocols_plasma::output_management::v2::client::{
    kde_output_configuration_v2::KdeOutputConfigurationV2, kde_output_management_v2::KdeOutputManagementV2,
};
use zbus::blocking;
use zbus::zvariant::{Fd, OwnedValue, Value};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

struct State;
impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: OrgKdeKwinFakeInput);
delegate_noop!(State: KdeOutputManagementV2);
delegate_noop!(State: ignore KdeOutputConfigurationV2);
delegate_noop!(State: ignore KdeOutputDeviceModeV2);
impl Dispatch<KdeOutputDeviceV2, ()> for State {
    fn event(
        _: &mut Self,
        _: &KdeOutputDeviceV2,
        _: kde_output_device_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
    wayland_client::event_created_child!(State, KdeOutputDeviceV2, [
        kde_output_device_v2::EVT_MODE_OPCODE => (KdeOutputDeviceModeV2, ()),
    ]);
}

fn scale(factor: f64) -> Outcome {
    let (globals, mut queue) = registry_queue_init::<State>(&Connection::connect_to_env()?)?;
    let handle = queue.handle();
    let output: KdeOutputDeviceV2 = globals.bind(&handle, 1..=2, ())?;
    let management: KdeOutputManagementV2 = globals.bind(&handle, 1..=2, ())?;
    let change = management.create_configuration(&handle, ());
    change.scale(&output, factor);
    change.apply();
    // KWin 6.6 tells every client of a mode event this crate does not know, after it took the requests: the
    // check reads the scale from its frames instead.
    let _ = queue.roundtrip(&mut State);
    Ok(())
}

/// Linux input event codes, US layout.
fn key_code(name: &str) -> Option<u32> {
    const LETTERS: [(&str, u32); 3] = [("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)];
    Some(match name {
        "escape" => 1,
        "backspace" => 14,
        "tab" => 15,
        "return" => 28,
        "ctrl" => 29,
        "shift" => 42,
        "alt" => 56,
        "space" => 57,
        "up" => 103,
        "left" => 105,
        "right" => 106,
        "down" => 108,
        "comma" => 51,
        "0" => 11,
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_digit() => u32::from(name.as_bytes()[0] - b'0') + 1,
        _ => {
            let (row, first) = LETTERS.into_iter().find(|(row, _)| name.len() == 1 && row.contains(name))?;
            first + row.find(name)? as u32
        }
    })
}

fn button_code(name: &str) -> Option<u32> {
    match name {
        "left" => Some(0x110),
        "right" => Some(0x111),
        _ => None,
    }
}

fn run(commands: &[String]) -> Outcome {
    let connection = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<State>(&connection)?;
    let input: OrgKdeKwinFakeInput = globals.bind(&queue.handle(), 4..=5, ())?;
    input.authenticate("kde-input".into(), "Coppy's checks".into());
    let mut words = commands.iter().map(String::as_str);
    let key = |name: &str, state: u32| -> Outcome {
        input.keyboard_key(key_code(name).ok_or_else(|| format!("unknown key {name}"))?, state);
        Ok(())
    };
    while let Some(word) = words.next() {
        let mut next = || words.next().ok_or_else(|| format!("{word}: an argument is missing"));
        match word {
            "move" => input.pointer_motion_absolute(next()?.parse()?, next()?.parse()?),
            "down" | "up" => {
                let code = button_code(next()?).ok_or("unknown button")?;
                input.button(code, u32::from(word == "down"));
            }
            "press" => key(next()?, 1)?,
            "release" => key(next()?, 0)?,
            "key" => {
                let name = next()?;
                key(name, 1)?;
                key(name, 0)?;
            }
            "type" => {
                for letter in next()?.chars() {
                    let name = if letter == ' ' { "space".to_string() } else { letter.to_string() };
                    key(&name, 1)?;
                    key(&name, 0)?;
                }
            }
            "sleep" => {
                connection.roundtrip()?;
                sleep(Duration::from_millis(next()?.parse()?));
            }
            "time" => {
                connection.roundtrip()?;
                println!("{}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis());
            }
            _ => return Err(format!("unknown command {word}").into()),
        }
    }
    connection.roundtrip()?;
    Ok(())
}

fn field(reply: &std::collections::HashMap<String, OwnedValue>, name: &str) -> Outcome<u32> {
    Ok(u32::try_from(reply.get(name).ok_or_else(|| format!("no {name}"))?)?)
}

fn shot(bus: &blocking::Connection, path: &Path) -> Outcome {
    let (mut read, write) = std::io::pipe()?;
    let options: std::collections::HashMap<&str, Value<'_>> = 
        [("include-cursor", Value::from(false)), ("native-resolution", Value::from(true))].into();
    let message = bus.call_method(
        Some("org.kde.KWin.ScreenShot2"),
        "/org/kde/KWin/ScreenShot2",
        Some("org.kde.KWin.ScreenShot2"),
        "CaptureWorkspace",
        &(options, Fd::from(&write)),
    )?;
    drop(write);
    let reply: std::collections::HashMap<String, OwnedValue> = message.body().deserialize()?;
    let (width, height, stride) = (field(&reply, "width")?, field(&reply, "height")?, field(&reply, "stride")?);
    let mut raw = Vec::new();
    read.read_to_end(&mut raw)?;
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for line in raw.chunks_exact(stride as usize) {
        for pixel in line[..(width * 4) as usize].chunks_exact(4) {
            rgb.extend([pixel[2], pixel[1], pixel[0]]);
        }
    }
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_compression(png::Compression::Fastest);
    encoder.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

fn pixels(path: &str) -> Outcome<(usize, Vec<u8>)> {
    let mut reader = png::Decoder::new(std::io::BufReader::new(File::open(path)?)).read_info()?;
    let mut rgb = vec![0; reader.output_buffer_size().ok_or("an image too large")?];
    let info = reader.next_frame(&mut rgb)?;
    Ok((info.width as usize, rgb))
}

fn strays(files: [&str; 3], rect: [usize; 4], ignored: [usize; 4]) -> Outcome {
    let [(width, before), (_, after), (_, frame)] = [pixels(files[0])?, pixels(files[1])?, pixels(files[2])?];
    let near = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 12);
    let inside = |r: [usize; 4], x: usize, y: usize| (r[0]..r[0] + r[2]).contains(&x) && (r[1]..r[1] + r[3]).contains(&y);
    // The popup's shadow fades in with it (TASK-5.3.5).
    let shadow = [rect[0].saturating_sub(20), rect[1].saturating_sub(20), rect[2] + 40, rect[3] + 40];
    let (mut strays, mut shown) = (0, 0);
    for (index, pixel) in frame.chunks_exact(3).enumerate() {
        let (x, y, at) = (index % width, index / width, index * 3..index * 3 + 3);
        let as_before = near(pixel, &before[at.clone()]);
        if inside(rect, x, y) {
            shown += usize::from(!as_before);
        } else if !inside(ignored, x, y) && !inside(shadow, x, y) {
            strays += usize::from(!as_before && !near(pixel, &after[at]));
        }
    }
    println!("strays={strays} shown={}", shown > rect[2] * rect[3] / 2);
    Ok(())
}

/// How much darker `frame` is than `before` along five lines, one number a pixel: outwards from the middle of each
/// side of the popup's rectangle, and inwards from its top left corner along the diagonal.
fn shade(files: [&str; 2], rect: [usize; 4]) -> Outcome {
    let [(width, before), (_, frame)] = [pixels(files[0])?, pixels(files[1])?];
    let [x, y, w, h] = rect;
    let line = |name: &str, place: &dyn Fn(usize) -> (usize, usize)| {
        let darker = (0..48).map(place).map(|(x, y)| {
            let at = (y * width + x) * 3;
            (i32::from(before[at]) - i32::from(frame[at])).to_string()
        });
        println!("{name} {}", darker.collect::<Vec<_>>().join(" "));
    };
    line("left", &|step| (x - 1 - step, y + h / 2));
    line("right", &|step| (x + w + step, y + h / 2));
    line("top", &|step| (x + w / 2, y - 1 - step));
    line("bottom", &|step| (x + w / 2, y + h + step));
    line("corner", &|step| (x + step, y + step));
    Ok(())
}

struct Probe;
#[zbus::interface(name = "org.example.CoppyWatch1")]
impl Probe {
    fn report(&self, line: &str) {
        println!("{line}");
        let _ = std::io::stdout().flush();
    }
}

fn watch() -> Outcome {
    let _bus = blocking::connection::Builder::session()?
        .serve_at("/", Probe)?
        .name("org.example.CoppyWatch")?
        .build()?;
    loop {
        std::thread::park();
    }
}

struct Watcher(Arc<Mutex<String>>);
#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, service: &str) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = service.to_string();
        println!("registered {service}");
        let _ = std::io::stdout().flush();
    }
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
}

fn tray() -> Outcome {
    let item = Arc::new(Mutex::new(String::new()));
    let watcher = blocking::connection::Builder::session()?
        .serve_at("/StatusNotifierWatcher", Watcher(item.clone()))?
        .name("org.kde.StatusNotifierWatcher")?
        .build()?;
    let host = blocking::connection::Builder::session()?.name("org.kde.plasmashell")?.build()?;
    let stranger = blocking::Connection::session()?;
    for line in std::io::stdin().lines() {
        let line = line?;
        let words: Vec<&str> = line.split(' ').collect();
        let from = match words[0] {
            "host" => &host,
            "watcher" => &watcher,
            _ => &stranger,
        };
        let item = item.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let to = Some(item.as_str());
        let sni = Some("org.kde.StatusNotifierItem");
        let sent = match words[1..] {
            ["activate", x, y] => {
                let at: (i32, i32) = (x.parse()?, y.parse()?);
                from.call_method(to, "/StatusNotifierItem", sni, "Activate", &at)
            }
            ["secondary"] => from.call_method(to, "/StatusNotifierItem", sni, "SecondaryActivate", &(0, 0)),
            ["menu", id] => {
                let event = (id.parse::<i32>()?, "clicked", Value::from(0i32), 0u32);
                from.call_method(to, "/MenuBar", Some("com.canonical.dbusmenu"), "Event", &event)
            }
            _ => return Err(format!("unknown tray command {line}").into()),
        };
        println!("sent {line}: {}", sent.map_or_else(|error| error.to_string(), |_| "ok".into()));
        std::io::stdout().flush()?;
    }
    Ok(())
}

fn main() -> Outcome {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["do", ..] => run(&args[1..]),
        ["shot", file] => shot(&blocking::Connection::session()?, Path::new(file)),
        ["shots", dir, count] => {
            let bus = blocking::Connection::session()?;
            for index in 0..count.parse::<u32>()? {
                let started = Instant::now();
                let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
                shot(&bus, &Path::new(dir).join(format!("{index:02}.png")))?;
                println!("{index:02} {at} {}", started.elapsed().as_millis());
            }
            Ok(())
        }
        ["scale", factor] => scale(factor.parse()?),
        ["shade", before, frame, x, y, w, h] => {
            shade([before, frame], [x.parse()?, y.parse()?, w.parse()?, h.parse()?])
        }
        ["strays", before, after, frame, x, y, w, h, ix, iy, iw, ih] => strays(
            [before, after, frame],
            [x.parse()?, y.parse()?, w.parse()?, h.parse()?],
            [ix.parse()?, iy.parse()?, iw.parse()?, ih.parse()?],
        ),
        ["watch"] => watch(),
        ["tray"] => tray(),
        _ => Err("usage: kde-input do COMMAND... | shot FILE | shots DIR N | strays … | watch | tray".into()),
    }
}
