//! §5.9's placement rules for a desktop where the app places the popup itself (KDE).
//! GNOME computes the same in `gnome-extension/…/placement.js`; the cases below are that file's, so a
//! change to one rule must reach both.

use crate::popup::{PopupPosition, PresentRequest};

/// Linux windows take resize input at their edge, which macOS has none of (C-028).
pub const POINTER_OFFSET: i32 = 16;

/// Global logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "kde", derive(serde::Deserialize), serde(from = "[i32; 4]"))]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        x >= f64::from(self.x)
            && x < f64::from(self.right())
            && y >= f64::from(self.y)
            && y < f64::from(self.bottom())
    }

    /// The top-left that centres `size` in the rectangle.
    fn centred(&self, size: (i32, i32)) -> (f64, f64) {
        (
            f64::from(self.x) + f64::from(self.width - size.0) / 2.0,
            f64::from(self.y) + f64::from(self.height - size.1) / 2.0,
        )
    }
}

impl From<[i32; 4]> for Rect {
    fn from([x, y, width, height]: [i32; 4]) -> Self {
        Self::new(x, y, width, height)
    }
}

/// One output, in the order `popup-screen` counts from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "kde", derive(serde::Deserialize))]
pub struct Output {
    /// The connector (`HDMI-A-1`), which GDK's monitor carries too.
    pub name: String,
    pub geometry: Rect,
    pub work_area: Rect,
}

/// The session a request is placed in. `outputs` is never empty and `pointer_output` is one of them.
#[derive(Debug, Clone, Copy)]
pub struct Scene<'a> {
    pub pointer: (i32, i32),
    pub pointer_output: usize,
    pub outputs: &'a [Output],
    pub target: Option<Rect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub output: usize,
}

fn output_at(outputs: &[Output], x: f64, y: f64) -> Option<usize> {
    outputs
        .iter()
        .position(|output| output.geometry.contains(x, y))
}

/// A frame larger than the work area puts its top-left at the work area's.
pub fn clamp_to_work_area(at: (i32, i32), size: (i32, i32), work_area: Rect) -> (i32, i32) {
    (
        at.0.min(work_area.right() - size.0).max(work_area.x),
        at.1.min(work_area.bottom() - size.1).max(work_area.y),
    )
}

/// `placement.js` rounds with `Math.round`: a half goes up.
fn round(value: f64) -> i32 {
    (value + 0.5).floor() as i32
}

pub fn popup_position(request: &PresentRequest, scene: &Scene<'_>, size: (i32, i32)) -> Placement {
    let anchor = (f64::from(request.anchor.0), f64::from(request.anchor.1));
    // The n-th output; an absent one is the pointer's.
    let chosen = (request.screen as usize)
        .checked_sub(1)
        .filter(|index| *index < scene.outputs.len());
    let (output, at) = match (request.position, scene.target) {
        (PopupPosition::PanelIcon, _) if request.anchor != (0, 0) => {
            (output_at(scene.outputs, anchor.0, anchor.1), Some(anchor))
        }
        (PopupPosition::Cursor | PopupPosition::PanelIcon, _) => (
            None,
            Some((
                f64::from(scene.pointer.0 + POINTER_OFFSET),
                f64::from(scene.pointer.1 + POINTER_OFFSET),
            )),
        ),
        (PopupPosition::Window, Some(frame)) => {
            let middle = frame.centred((0, 0));
            (
                output_at(scene.outputs, middle.0, middle.1),
                Some(frame.centred(size)),
            )
        }
        (PopupPosition::Window, None) => (None, None),
        (PopupPosition::Center, _) => (chosen, None),
        (PopupPosition::LastPosition, _) => {
            let output = chosen.unwrap_or(scene.pointer_output);
            let area = scene.outputs[output].work_area;
            (
                Some(output),
                Some((
                    f64::from(area.x) + request.rel.0 * f64::from(area.width)
                        - f64::from(size.0) / 2.0,
                    f64::from(area.y) + request.rel.1 * f64::from(area.height),
                )),
            )
        }
    };
    let output = output.unwrap_or(scene.pointer_output);
    let work_area = scene.outputs[output].work_area;
    let (x, y) = at.unwrap_or_else(|| work_area.centred(size));
    let (x, y) = clamp_to_work_area((round(x), round(y)), size, work_area);
    Placement { x, y, output }
}

/// The edges a resize drags; none of them is a move.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    pub fn any(&self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// `frame` with `edges` dragged by `by`: inside the work area, never under `min`, the other edges
/// where they were.
pub fn resize(frame: Rect, edges: Edges, by: (i32, i32), min: (i32, i32), work_area: Rect) -> Rect {
    let (mut left, mut right) = (frame.x, frame.right());
    let (mut top, mut bottom) = (frame.y, frame.bottom());
    if edges.left {
        left = (left + by.0).max(work_area.x).min(right - min.0);
    } else if edges.right {
        right = (right + by.0).min(work_area.right()).max(left + min.0);
    }
    if edges.top {
        top = (top + by.1).max(work_area.y).min(bottom - min.1);
    } else if edges.bottom {
        bottom = (bottom + by.1).min(work_area.bottom()).max(top + min.1);
    }
    Rect::new(left, top, right - left, bottom - top)
}

/// Where the preview pane opens, seen from the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// The list's part of `frame` while a pane on `side` is open; `pre_width` is the width before it opened.
pub fn list_frame(frame: Rect, pane: Option<(i32, Side)>) -> Rect {
    match pane {
        None => frame,
        Some((width, Side::Right)) => Rect { width, ..frame },
        Some((width, Side::Left)) => Rect {
            x: frame.right() - width,
            width,
            ..frame
        },
    }
}

/// The preview's slide: widened by `extra` towards the side with room, or narrowed back. `pre_x` and
/// `pre_width` are the frame's before it widened, since a clamped widening cannot be undone by sums.
pub fn slide(
    frame: Rect,
    work_area: Rect,
    extra: i32,
    last_side: Option<Side>,
    pre_x: Option<i32>,
    pre_width: Option<i32>,
) -> (Rect, Side) {
    let wanted = match pre_width {
        Some(width) if extra < 0 => width,
        _ => frame.width + extra,
    };
    let width = wanted.max(1).min(work_area.width);
    let (x, side) = if extra > 0 {
        if frame.right() + extra <= work_area.right() {
            (frame.x, Side::Right)
        } else {
            (frame.x - extra, Side::Left)
        }
    } else {
        let side = last_side.unwrap_or(Side::Right);
        let x = match (pre_x, side) {
            (Some(x), _) => x,
            (None, Side::Left) => frame.x - extra,
            (None, Side::Right) => frame.x,
        };
        (x, side)
    };
    let x = x.min(work_area.right() - width).max(work_area.x);
    (Rect { x, width, ..frame }, side)
}

/// An open pane on `side` made wider or narrower by `delta`: the list stays where it is while there is
/// room.
pub fn resize_pane(frame: Rect, work_area: Rect, delta: i32, side: Side) -> Rect {
    let width = (frame.width + delta).max(1).min(work_area.width);
    let x = match side {
        Side::Right => frame.x,
        Side::Left => frame.right() - width,
    };
    let x = x.min(work_area.right() - width).max(work_area.x);
    Rect { x, width, ..frame }
}

/// What `last-position` stores: the frame's top-middle as fractions of the work area, each in 0..=1.
pub fn relative_anchor(frame: Rect, work_area: Rect) -> (f64, f64) {
    let middle = f64::from(frame.x) + f64::from(frame.width) / 2.0;
    (
        ((middle - f64::from(work_area.x)) / f64::from(work_area.width)).clamp(0.0, 1.0),
        (f64::from(frame.y - work_area.y) / f64::from(work_area.height)).clamp(0.0, 1.0),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp)]

    use super::*;

    fn output(geometry: Rect, work_area: Rect) -> Output {
        Output {
            name: "Virtual-0".into(),
            geometry,
            work_area,
        }
    }

    // The extension's three layouts: 1920×1080; the same beside 2560×1440 at 2×; 2560×1440 at 1.25×.
    fn single() -> Vec<Output> {
        vec![output(
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 25, 1920, 1055),
        )]
    }
    fn dual() -> Vec<Output> {
        vec![
            output(Rect::new(0, 0, 1920, 1080), Rect::new(0, 25, 1920, 1055)),
            output(
                Rect::new(1920, 0, 1280, 720),
                Rect::new(1920, 25, 1280, 695),
            ),
        ]
    }
    fn fractional() -> Vec<Output> {
        vec![output(
            Rect::new(0, 0, 2048, 1152),
            Rect::new(0, 25, 2048, 1127),
        )]
    }

    const SIZE: (i32, i32) = (450, 600);

    fn request(position: PopupPosition) -> PresentRequest {
        PresentRequest {
            position,
            anchor: (0, 0),
            screen: 0,
            rel: (0.5, 0.8),
        }
    }
    fn on_screen(position: PopupPosition, screen: u32) -> PresentRequest {
        PresentRequest {
            screen,
            ..request(position)
        }
    }
    fn at_anchor(x: i32, y: i32) -> PresentRequest {
        PresentRequest {
            anchor: (x, y),
            ..request(PopupPosition::PanelIcon)
        }
    }
    fn last(screen: u32, rel: (f64, f64)) -> PresentRequest {
        PresentRequest {
            rel,
            ..on_screen(PopupPosition::LastPosition, screen)
        }
    }

    fn scene(outputs: &[Output], pointer: (i32, i32), pointer_output: usize) -> Scene<'_> {
        Scene {
            pointer,
            pointer_output,
            outputs,
            target: None,
        }
    }
    fn place(request: &PresentRequest, scene: &Scene<'_>) -> (i32, i32) {
        let placement = popup_position(request, scene, SIZE);
        (placement.x, placement.y)
    }

    #[test]
    fn every_pointer_fallback_follows_the_second_output() {
        let outputs = dual();
        let scene = scene(&outputs, (2500, 300), 1);
        assert_eq!(place(&request(PopupPosition::Center), &scene), (2335, 73));
        assert_eq!(
            place(&on_screen(PopupPosition::Center, 7), &scene),
            (2335, 73)
        );
        assert_eq!(place(&request(PopupPosition::Window), &scene), (2335, 73));
        assert_eq!(place(&at_anchor(99_999, 99_999), &scene), (2750, 120));
        assert_eq!(place(&last(0, (0.5, 0.0)), &scene), (2335, 25));
        assert_eq!(place(&last(1, (0.5, 0.0)), &scene), (735, 25));
    }

    #[test]
    fn cursor_sits_past_the_pointer_and_stays_inside_every_edge() {
        let outputs = single();
        let cursor = request(PopupPosition::Cursor);
        let at = |x, y| place(&cursor, &scene(&outputs, (x, y), 0));
        assert_eq!(at(500, 300), (516, 316));
        assert_eq!(at(1900, 1000), (1470, 480), "right and bottom");
        assert_eq!(at(100, 5), (116, 25), "top bar");
        // A panel on the left: the pointer can rest on it.
        let left = [output(
            Rect::new(0, 0, 1920, 1080),
            Rect::new(60, 0, 1860, 1080),
        )];
        assert_eq!(place(&cursor, &scene(&left, (2, 300), 0)), (60, 316));
    }

    #[test]
    fn panel_icon_takes_its_anchor_or_acts_as_cursor() {
        let outputs = single();
        assert_eq!(
            place(&at_anchor(300, 400), &scene(&outputs, (10, 10), 0)),
            (300, 400)
        );
        assert_eq!(
            place(&at_anchor(0, 0), &scene(&outputs, (777, 333), 0)),
            (793, 349)
        );
        let outputs = dual();
        assert_eq!(
            place(&at_anchor(2500, 300), &scene(&outputs, (10, 10), 0)),
            (2500, 120)
        );
        assert_eq!(
            place(&at_anchor(9000, 9000), &scene(&outputs, (400, 400), 0)),
            (1470, 480)
        );
    }

    #[test]
    fn window_centres_on_the_target_wherever_it_is() {
        let outputs = single();
        let window = request(PopupPosition::Window);
        let with = |outputs, frame| Scene {
            target: Some(frame),
            ..scene(outputs, (10, 10), 0)
        };
        assert_eq!(
            place(&window, &with(&outputs, Rect::new(600, 200, 800, 600))),
            (775, 200)
        );
        assert_eq!(
            place(&window, &scene(&outputs, (10, 10), 0)),
            (735, 253),
            "no target"
        );
        let outputs = dual();
        assert_eq!(
            place(&window, &with(&outputs, Rect::new(2500, 200, 400, 300))),
            (2475, 50)
        );
    }

    #[test]
    fn center_counts_outputs_from_one() {
        let outputs = dual();
        let at = |screen| {
            place(
                &on_screen(PopupPosition::Center, screen),
                &scene(&outputs, (10, 10), 0),
            )
        };
        assert_eq!(at(0), (735, 253));
        assert_eq!(at(1), (735, 253));
        assert_eq!(at(2), (2335, 73));
        assert_eq!(at(7), (735, 253), "absent");
    }

    #[test]
    fn last_position_anchors_the_top_middle() {
        let outputs = dual();
        let pointer = scene(&outputs, (10, 10), 0);
        assert_eq!(place(&last(2, (0.5, 0.5)), &pointer), (2335, 120));
        assert_eq!(place(&last(7, (0.25, 0.1)), &pointer), (255, 131));
        let outputs = single();
        let placement = popup_position(
            &last(0, (0.5, 0.8)),
            &scene(&outputs, (10, 10), 0),
            (450, 800),
        );
        assert_eq!((placement.x, placement.y), (735, 280));
    }

    #[test]
    fn a_popup_that_grows_is_clamped_again() {
        let outputs = single();
        let area = outputs[0].work_area;
        let scene = scene(&outputs, (900, area.bottom() - 10), 0);
        let small = popup_position(&request(PopupPosition::Cursor), &scene, (450, 380));
        assert!(small.y + 800 > area.bottom());
        let grown = clamp_to_work_area((small.x, small.y), (450, 800), area);
        assert_eq!(grown.1, area.bottom() - 800);
    }

    #[test]
    fn a_popup_larger_than_the_work_area_sits_at_its_corner() {
        let outputs = single();
        let placement = popup_position(
            &request(PopupPosition::Cursor),
            &scene(&outputs, (800, 500), 0),
            (2500, 1200),
        );
        assert_eq!((placement.x, placement.y), (0, 25));
    }

    #[test]
    fn a_resize_moves_only_the_dragged_edges() {
        let area = Rect::new(0, 0, 1920, 1036);
        let frame = Rect::new(500, 200, 460, 600);
        let min = (210, 200);
        let edges = |left, right, top, bottom| Edges {
            left,
            right,
            top,
            bottom,
        };
        let drag = |edges, by| resize(frame, edges, by, min, area);
        assert_eq!(
            drag(edges(false, true, false, true), (40, -100)),
            Rect::new(500, 200, 500, 500)
        );
        assert_eq!(
            drag(edges(true, false, true, false), (40, -100)),
            Rect::new(540, 100, 420, 700)
        );
        // At the floor and at the work area's edge the opposite edge stays.
        assert_eq!(
            drag(edges(true, false, false, false), (900, 0)),
            Rect::new(750, 200, 210, 600)
        );
        assert_eq!(
            drag(edges(false, false, true, false), (0, -900)),
            Rect::new(500, 0, 460, 800)
        );
        assert_eq!(
            drag(edges(false, true, false, true), (5000, 5000)),
            Rect::new(500, 200, 1420, 836)
        );
    }

    #[test]
    fn scaled_layouts_are_logical() {
        let outputs = fractional();
        assert_eq!(
            place(
                &on_screen(PopupPosition::Center, 1),
                &scene(&outputs, (10, 10), 0)
            ),
            (799, 289)
        );
        assert_eq!(
            place(
                &request(PopupPosition::Cursor),
                &scene(&outputs, (2000, 1100), 0)
            ),
            (1598, 552)
        );
    }

    #[test]
    fn an_edge_two_outputs_share_belongs_to_the_second() {
        let outputs = dual();
        assert_eq!(output_at(&outputs, 100.0, 100.0), Some(0));
        assert_eq!(output_at(&outputs, 1920.0, 0.0), Some(1));
        assert_eq!(output_at(&outputs, 5000.0, 500.0), None);
    }

    #[test]
    fn an_output_left_of_and_above_the_first_has_negative_coordinates() {
        let outputs = [
            output(Rect::new(0, 0, 1920, 1080), Rect::new(0, 0, 1920, 1036)),
            output(
                Rect::new(-1280, -200, 1280, 1024),
                Rect::new(-1280, -200, 1280, 980),
            ),
        ];
        let scene = scene(&outputs, (-1270, -190), 1);
        assert_eq!(
            place(&request(PopupPosition::Cursor), &scene),
            (-1254, -174)
        );
        assert_eq!(place(&request(PopupPosition::Center), &scene), (-865, -10));
    }

    #[test]
    fn relative_anchor_is_the_top_middle_as_fractions() {
        let area = Rect::new(0, 25, 1920, 1055);
        let (x, y) = relative_anchor(Rect::new(700, 300, 450, 400), area);
        assert!((x - 925.0 / 1920.0).abs() < 1e-9 && (y - 275.0 / 1055.0).abs() < 1e-9);
        assert_eq!(
            relative_anchor(Rect::new(-500, -100, 450, 400), area),
            (0.0, 0.0)
        );
        assert_eq!(
            relative_anchor(Rect::new(2200, 1200, 450, 400), area),
            (1.0, 1.0)
        );
    }

    #[test]
    fn last_position_reopens_where_the_drag_ended() {
        let outputs = single();
        let frame = Rect::new(700, 300, 450, 400);
        let rel = relative_anchor(frame, outputs[0].work_area);
        let back = popup_position(&last(1, rel), &scene(&outputs, (0, 0), 0), (450, 400));
        assert!((back.x - frame.x).abs() <= 1 && (back.y - frame.y).abs() <= 1);
    }

    #[test]
    fn an_open_pane_is_left_out_of_the_frame_last_position_stores() {
        let area = Rect::new(0, 32, 1920, 1048);
        let right = Rect::new(300, 200, 871, 600);
        let list = list_frame(right, Some((460, Side::Right)));
        assert_eq!(list, Rect::new(300, 200, 460, 600));
        let left = Rect::new(900, 200, 871, 600);
        assert_eq!(list_frame(left, Some((460, Side::Left))).x, 900 + 871 - 460);
        assert_eq!(list_frame(right, None), right);
        assert!((relative_anchor(list, area).0 * 1920.0 - 530.0).abs() < 1e-6);
    }

    // The cases of gnome-extension/tests/placement.test.js.
    #[test]
    fn a_slide_opens_right_with_room_and_left_without() {
        let area = Rect::new(0, 25, 1920, 1055);
        assert_eq!(
            slide(Rect::new(500, 100, 450, 600), area, 411, None, None, None),
            (Rect::new(500, 100, 861, 600), Side::Right)
        );
        assert_eq!(
            slide(Rect::new(1400, 100, 450, 600), area, 411, None, None, None),
            (Rect::new(989, 100, 861, 600), Side::Left)
        );
        // No room on either side.
        let narrow = Rect::new(50, 25, 600, 800);
        assert_eq!(
            slide(Rect::new(300, 100, 450, 600), narrow, 411, None, None, None),
            (Rect::new(50, 100, 600, 600), Side::Left)
        );
        let second = Rect::new(1920, 30, 1280, 690);
        assert_eq!(
            slide(Rect::new(2700, 50, 450, 500), second, 411, None, None, None),
            (Rect::new(2289, 50, 861, 500), Side::Left)
        );
        assert_eq!(
            slide(Rect::new(1950, 50, 450, 500), second, 411, None, None, None),
            (Rect::new(1950, 50, 861, 500), Side::Right)
        );
    }

    #[test]
    fn a_slide_back_restores_the_frame_it_widened() {
        let area = Rect::new(0, 25, 1920, 1055);
        let back = |x, side| {
            slide(
                Rect::new(x, 100, 861, 600),
                area,
                -411,
                Some(side),
                None,
                None,
            )
        };
        assert_eq!(
            back(989, Side::Left),
            (Rect::new(1400, 100, 450, 600), Side::Left)
        );
        assert_eq!(
            back(500, Side::Right),
            (Rect::new(500, 100, 450, 600), Side::Right)
        );

        // A clamped widening: the sums alone would give another x, or another width.
        let small = Rect::new(0, 25, 1000, 800);
        let (wide, side) = slide(Rect::new(150, 100, 450, 600), small, 411, None, None, None);
        assert_eq!((wide, side), (Rect::new(0, 100, 861, 600), Side::Left));
        assert_eq!(
            slide(wide, small, -411, Some(side), Some(150), None).0,
            Rect::new(150, 100, 450, 600)
        );
        let (wide, side) = slide(Rect::new(100, 50, 450, 500), area, 2200, None, None, None);
        assert_eq!(wide.width, 1920);
        assert_eq!(
            slide(wide, area, -2200, Some(side), Some(100), Some(450)).0,
            Rect::new(100, 50, 450, 500)
        );
        // A restored x never pushes the frame out of the work area.
        let wide = Rect::new(0, 50, 1920, 500);
        assert_eq!(
            slide(wide, area, -1600, Some(Side::Left), Some(1800), None).0,
            Rect::new(1600, 50, 320, 500)
        );
    }

    #[test]
    fn a_slide_is_never_narrower_than_1_nor_wider_than_the_work_area() {
        let area = Rect::new(0, 25, 800, 600);
        let frame = Rect::new(100, 50, 450, 500);
        assert_eq!(slide(frame, area, -500, None, None, None).0.width, 1);
        assert_eq!(slide(frame, area, 1000, None, None, None).0.width, 800);
    }

    #[test]
    fn resizing_an_open_pane_keeps_the_list_in_place() {
        let area = Rect::new(0, 0, 1920, 1080);
        let frame = Rect::new(900, 100, 861, 600);
        let list = |frame, side| list_frame(frame, Some((450, side))).x;
        for delta in [-60, 60] {
            for side in [Side::Left, Side::Right] {
                let resized = resize_pane(frame, area, delta, side);
                assert_eq!(resized.width, 861 + delta);
                assert_eq!(list(resized, side), list(frame, side), "{delta} {side:?}");
            }
        }
        // Without room on its side the frame stays inside the work area.
        let at_edge = Rect::new(1059, 100, 861, 600);
        assert_eq!(resize_pane(at_edge, area, 40, Side::Right).right(), 1920);
    }
}
