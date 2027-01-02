//! The popup's shadow on KDE (TASK-5.3.5, C-116): KWin draws it around the layer surface from eight tiles, as
//! it does for Plasma's panels. GTK's own shadow would be part of the popup's frame.

use std::cell::RefCell;
use std::error::Error;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::rc::Rc;

use gdk4_wayland::prelude::*;
use gdk4_wayland::wayland_client::globals::{GlobalListContents, registry_queue_init};
use gdk4_wayland::wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_registry, wl_shm, wl_shm_pool::WlShmPool,
};
use gdk4_wayland::wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop,
};
use gtk4::prelude::*;
use gtk4::{gdk, graphene, gsk};
use libadwaita as adw;
use tracing::warn;
use wayland_protocols_plasma::shadow::client::{
    org_kde_kwin_shadow::OrgKdeKwinShadow, org_kde_kwin_shadow_manager::OrgKdeKwinShadowManager,
};

/// `DESIGN-ELEVATION.md` → the window edge: blur, spread and alpha of each black layer, and the radius.
const LAYERS: [(f32, f32, f32); 3] = [(14.0, 5.0, 0.15), (5.0, 2.0, 0.10), (0.0, 1.0, 0.05)];
const RADIUS: f32 = 15.0;
/// How far the widest layer reaches out of the window, and how far a corner changes along its edges.
const REACH: i32 = 20;
const CORNER: i32 = 30;
/// The window the tiles are cut from: any size past two corners gives the same ones.
const SAMPLE: i32 = 200;

struct State;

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
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: OrgKdeKwinShadowManager);
delegate_noop!(State: OrgKdeKwinShadow);

/// What KWin reads the shadow from, as long as the surface lives.
struct Shadow {
    shadow: OrgKdeKwinShadow,
    buffers: Vec<WlBuffer>,
    _queue: EventQueue<State>,
}

impl Drop for Shadow {
    fn drop(&mut self) {
        self.shadow.destroy();
        self.buffers.iter().for_each(WlBuffer::destroy);
    }
}

/// Gives every surface `window` gets its shadow, before the first frame.
pub fn follow(window: &adw::ApplicationWindow) {
    let current: Rc<RefCell<Option<Shadow>>> = Rc::default();
    let shadow = current.clone();
    window.connect_realize(move |window| match cast(window) {
        Ok(cast) => {
            shadow.replace(Some(cast));
        }
        Err(error) => warn!("kde: the popup has no shadow: {error}"),
    });
    window.connect_unrealize(move |_| {
        current.take();
    });
}

fn cast(window: &adw::ApplicationWindow) -> Result<Shadow, Box<dyn Error>> {
    let surface = window
        .surface()
        .and_downcast::<gdk4_wayland::WaylandSurface>()
        .and_then(|surface| surface.wl_surface())
        .ok_or("no Wayland surface")?;
    let backend = surface.backend().upgrade().ok_or("no connection")?;
    let (globals, queue) = registry_queue_init::<State>(&Connection::from_backend(backend))?;
    let handle = queue.handle();
    let shm: wl_shm::WlShm = globals.bind(&handle, 1..=1, ())?;
    let manager: OrgKdeKwinShadowManager = globals.bind(&handle, 2..=2, ())?;

    let tiles = tiles()?;
    let mut file = File::from(rustix::fs::memfd_create(
        "coppy-shadow",
        rustix::fs::MemfdFlags::CLOEXEC,
    )?);
    for tile in &tiles {
        file.write_all(&tile.pixels)?;
    }
    let total: usize = tiles.iter().map(|tile| tile.pixels.len()).sum();
    let pool = shm.create_pool(file.as_fd(), i32::try_from(total)?, &handle, ());
    let mut offset = 0;
    let mut buffers = Vec::new();
    for tile in &tiles {
        let (width, height) = tile.size;
        let format = wl_shm::Format::Argb8888;
        buffers.push(pool.create_buffer(offset, width, height, width * 4, format, &handle, ()));
        offset += width * height * 4;
    }
    pool.destroy();

    let shadow = manager.create(&surface, &handle, ());
    let attach = [
        OrgKdeKwinShadow::attach_top_left,
        OrgKdeKwinShadow::attach_top,
        OrgKdeKwinShadow::attach_top_right,
        OrgKdeKwinShadow::attach_left,
        OrgKdeKwinShadow::attach_right,
        OrgKdeKwinShadow::attach_bottom_left,
        OrgKdeKwinShadow::attach_bottom,
        OrgKdeKwinShadow::attach_bottom_right,
    ];
    for (attach, buffer) in attach.iter().zip(&buffers) {
        attach(&shadow, buffer);
    }
    let reach = f64::from(REACH);
    shadow.set_left_offset(reach);
    shadow.set_top_offset(reach);
    shadow.set_right_offset(reach);
    shadow.set_bottom_offset(reach);
    // Applied with the surface's next commit, which is the popup's first frame.
    shadow.commit();
    manager.destroy();
    Ok(Shadow {
        shadow,
        buffers,
        _queue: queue,
    })
}

struct Tile {
    size: (i32, i32),
    pixels: Vec<u8>,
}

/// Row by row without the middle: a corner, the edge KWin stretches, the other corner. One pixel of blur is
/// one logical pixel; KWin scales the tiles on a scaled output, which a blur does not show.
fn tiles() -> Result<Vec<Tile>, Box<dyn Error>> {
    let outline = gsk::RoundedRect::from_rect(
        graphene::Rect::new(0.0, 0.0, SAMPLE as f32, SAMPLE as f32),
        RADIUS,
    );
    let layers = LAYERS.map(|(blur, spread, alpha)| {
        let black = gdk::RGBA::new(0.0, 0.0, 0.0, alpha);
        gsk::OutsetShadowNode::new(&outline, &black, 0.0, 0.0, spread, blur).upcast()
    });
    let node = gsk::ContainerNode::new(&layers);
    let renderer = gsk::CairoRenderer::new();
    renderer.realize(None::<&gdk::Surface>)?;
    // Whole, then cut: GSK leaves parts of a blur out of a viewport this small.
    let whole = SAMPLE + 2 * REACH;
    let (reach, extent) = (REACH as f32, whole as f32);
    let view = graphene::Rect::new(-reach, -reach, extent, extent);
    let stride = whole as usize * 4;
    let mut pixels = vec![0; stride * whole as usize];
    renderer
        .render_texture(&node, Some(&view))
        .download(&mut pixels, stride);
    renderer.unrealize();

    let corner = REACH + CORNER;
    let (far, last, middle) = (whole - corner, whole - REACH, whole / 2);
    Ok([
        (0, 0, corner, corner),
        (middle, 0, 1, REACH),
        (far, 0, corner, corner),
        (0, middle, REACH, 1),
        (last, middle, REACH, 1),
        (0, far, corner, corner),
        (middle, last, 1, REACH),
        (far, far, corner, corner),
    ]
    .map(|(x, y, width, height)| {
        let cut = |row: &[u8]| row[x as usize * 4..(x + width) as usize * 4].to_vec();
        let rows = pixels.chunks_exact(stride).skip(y as usize);
        Tile {
            size: (width, height),
            pixels: rows.take(height as usize).flat_map(cut).collect(),
        }
    })
    .into())
}
