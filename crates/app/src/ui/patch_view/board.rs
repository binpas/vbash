// SPDX-License-Identifier: GPL-3.0-only
//! Place fixed-height faceplates in rack rows, keeping patch coordinates in pixels.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{point, px, size, Bounds, Pixels, Point};
use vbash_core::patch::ModuleId;

const FACE_HEIGHT: i32 = 336;
pub(super) const PANEL_HEIGHT: Pixels = px(FACE_HEIGHT as f32);
const PITCH: i32 = FACE_HEIGHT + GAP;
pub(in crate::ui) const GAP: i32 = 8;
const INSET: Pixels = px(8.);
const MAX_ROWS: usize = 3;

/// A hand-placed panel origin on the board, in the existing patch file format.
pub(super) type PanelPosition = [u16; 2];

#[derive(Clone, Copy)]
pub(super) struct Placement {
    pub id: ModuleId,
    x: i32,
    row: usize,
    width: i32,
}

impl Placement {
    pub fn origin(self) -> Point<Pixels> { inset() + point(px(self.x as f32), px((self.row as i32 * PITCH) as f32)) }
    fn right(self) -> i32 { self.x + self.width }

    fn position(self) -> Option<PanelPosition> { Some([self.x.try_into().ok()?, (self.row as i32 * PITCH) as u16]) }

    pub fn bounds(self, origin: Point<Pixels>) -> Bounds<Pixels> {
        Bounds { origin: origin + self.origin(), size: size(px(self.width as f32), PANEL_HEIGHT) }
    }
}

fn inset() -> Point<Pixels> { point(INSET, INSET) }
fn width(value: Pixels) -> i32 { f32::from(value).ceil() as i32 }

fn collisions<'a>(panels: &'a [Placement], candidate: Placement) -> impl Iterator<Item = Placement> + 'a {
    panels.iter().copied().filter(move |p| p.id != candidate.id && p.row == candidate.row
        && p.x < candidate.right() + GAP && candidate.x < p.right() + GAP)
}

fn first_right(panels: &[Placement], mut candidate: Placement) -> Placement {
    while let Some(right) = collisions(panels, candidate).map(Placement::right).max() { candidate.x = right + GAP; }
    candidate
}

fn first_left(panels: &[Placement], mut candidate: Placement) -> Placement {
    while let Some(left) = collisions(panels, candidate).map(|p| p.x).min() { candidate.x = left - GAP - candidate.width; }
    candidate
}

/// Prefer the cursor's row, then visible slots in adjacent rows, then grow right.
fn destination(panels: &[Placement], candidate: Placement, rows: usize, left: i32, right: i32) -> Placement {
    let desired = candidate.x;
    let x = desired.clamp(left, (right - candidate.width).max(left));
    let mut best = None;
    for row in 0..rows {
        let anchor = Placement { x, row, ..candidate };
        for place in [first_left(panels, anchor), first_right(panels, anchor)] {
            if place.x < left || place.right() > right { continue; }
            let distance = (row.abs_diff(candidate.row), place.x.abs_diff(desired));
            if best.is_none_or(|(prior, _)| distance < prior) { best = Some((distance, place)); }
        }
    }
    best.map_or_else(|| first_right(panels, Placement { x, ..candidate }), |(_, place)| place)
}

pub(super) struct Layout {
    pub panels: Vec<Placement>,
    pub rows: usize,
}

impl Layout {
    pub fn new(rows: usize, modules: impl Iterator<Item = (ModuleId, Option<PanelPosition>, Pixels)> + Clone) -> Self {
        let mut panels = Vec::with_capacity(modules.size_hint().0);
        // Hand-placed panels claim space first. Old freeform y positions snap to the closest visible row.
        for (id, at, w) in modules.clone() {
            let Some([x, y]) = at else { continue; };
            let row = ((i32::from(y) + PITCH / 2) / PITCH) as usize;
            panels.push(first_right(&panels, Placement { id, x: x.into(), row: row.min(rows - 1), width: width(w) }));
        }
        for (id, at, w) in modules {
            if at.is_some() { continue; }
            let next = (0..rows).map(|row| first_right(&panels, Placement { id, x: 0, row, width: width(w) }))
                .min_by_key(|p| (p.x, p.row)).unwrap();
            panels.push(next);
        }
        Self { panels, rows }
    }

    pub fn rail_y(row: usize) -> Pixels { px((row as i32 * PITCH) as f32) }

    pub fn width(&self) -> Pixels { px(self.panels.iter().map(|p| p.right()).max().unwrap_or_default() as f32) + INSET * 2. }

    pub fn height(&self) -> Pixels { Self::rail_y(self.rows - 1) + PANEL_HEIGHT + INSET * 2. }
}

struct Geometry {
    viewport: Bounds<Pixels>,
    origin: Point<Pixels>,
    layout: Layout,
    grab_x: Pixels,
}

#[derive(Clone)]
pub(super) struct Surface(Rc<RefCell<Geometry>>);

impl Default for Surface {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Geometry { viewport: Bounds::default(), origin: Point::default(),
            layout: Layout { rows: 2, panels: Vec::new() }, grab_x: px(0.) })))
    }
}

impl Surface {
    pub fn rows(&self, initial_height: Pixels) -> usize {
        let height = self.0.borrow().viewport.size.height;
        row_count(if height > px(0.) { height } else { initial_height })
    }

    pub fn viewport(&self, bounds: Bounds<Pixels>) -> bool {
        let mut g = self.0.borrow_mut();
        g.viewport = bounds;
        g.layout.rows != row_count(bounds.size.height)
    }

    pub fn install(&self, origin: Point<Pixels>, layout: Layout) {
        let mut g = self.0.borrow_mut();
        g.origin = origin;
        g.layout = layout;
    }

    pub fn grab(&self, id: ModuleId, mouse: Point<Pixels>) {
        let mut g = self.0.borrow_mut();
        if let Some(p) = g.layout.panels.iter().copied().find(|p| p.id == id) {
            g.grab_x = mouse.x - g.origin.x - p.origin().x;
        }
    }

    pub fn new_position(&self, mouse: Point<Pixels>, w: Pixels) -> Option<PanelPosition> {
        let g = self.0.borrow();
        propose(&g, mouse, None, w)?.position()
    }

    pub fn move_panel(&self, id: ModuleId, mouse: Point<Pixels>) -> Option<Vec<(ModuleId, PanelPosition)>> {
        let g = self.0.borrow();
        let current = *g.layout.panels.iter().find(|p| p.id == id)?;
        let destination = propose(&g, mouse, Some(id), px(current.width as f32))?;
        if current.x == destination.x && current.row == destination.row { return None; }
        let moved = destination.position()?;
        Some(g.layout.panels.iter().filter_map(|p| if p.id == id { Some((id, moved)) } else { Some((p.id, p.position()?)) }).collect())
    }

    /// When a crowded drop grows the rack, bring its new faceplate into view.
    pub fn reveal_delta(&self, position: PanelPosition, w: Pixels) -> Pixels {
        let g = self.0.borrow();
        let left = g.origin.x + px(f32::from(position[0]));
        let right = left + w + INSET * 2.;
        if left < g.viewport.left() || w + INSET * 2. >= g.viewport.size.width {
            g.viewport.left() - left
        } else {
            (g.viewport.right() - right).min(px(0.))
        }
    }

    pub fn outline(&self, mouse: Point<Pixels>, id: Option<ModuleId>, w: Pixels) -> Option<Bounds<Pixels>> {
        let g = self.0.borrow();
        if !g.viewport.contains(&mouse) { return None; }
        let place = propose(&g, mouse, id, w)?;
        place.position()?;
        Some(place.bounds(g.origin))
    }
}

fn row_count(height: Pixels) -> usize {
    // A pitch includes the scrollbar clearance after the final row.
    ((width(height) - 2 * GAP).max(0) as usize / PITCH as usize).clamp(1, MAX_ROWS)
}

fn propose(g: &Geometry, mouse: Point<Pixels>, id: Option<ModuleId>, w: Pixels) -> Option<Placement> {
    let (id, w, grab) = match id {
        Some(id) => (id, g.layout.panels.iter().find(|p| p.id == id)?.width, g.grab_x),
        None => (ModuleId(0), width(w), px(24.)),
    };
    let origin = g.origin + inset();
    let x = width(mouse.x - origin.x - grab).max(0);
    let row = (width(mouse.y - origin.y).max(0) / PITCH) as usize;
    let left = width(g.viewport.left() - origin.x).max(0);
    let right = width(g.viewport.right() - origin.x - INSET);
    Some(destination(&g.layout.panels, Placement { id, x, row: row.min(g.layout.rows - 1), width: w }, g.layout.rows, left, right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_and_packed_panels_fit_rows_without_overlap() {
        let layout = Layout::new(2, [
            (ModuleId(1), Some([12, 1800]), px(200.)),
            (ModuleId(2), Some([12, 720]), px(210.)),
            (ModuleId(3), None, px(220.)),
        ].into_iter());
        let at = |index: usize| layout.panels[index].position().unwrap();
        assert_eq!([at(0), at(1), at(2)], [[12, PITCH as u16], [220, PITCH as u16], [0, 0]]);
        for p in &layout.panels { assert_eq!(collisions(&layout.panels, *p).count(), 0); }
    }

    #[test]
    fn rows_fit_with_scrollbar_clearance() {
        assert_eq!(row_count(px(600.)), 1);
        assert_eq!(row_count(px(730.)), 2);
        assert_eq!(row_count(px(1100.)), 3);
    }

    #[test]
    fn outline_and_drop_match_after_scrolling() {
        let surface = Surface::default();
        surface.viewport(Bounds { origin: point(px(100.), px(50.)), size: size(px(400.), px(780.)) });
        let origin = point(px(-100.), px(50.));
        surface.install(origin, Layout::new(2, [(ModuleId(1), Some([250, 0]), px(280.))].into_iter()));
        let mouse = point(px(220.), px(75.));
        let w = px(260.);
        let outline = surface.outline(mouse, None, w).unwrap();
        let [x, y] = surface.new_position(mouse, w).unwrap();
        assert_eq!(y, PITCH as u16, "the occupied row cannot fit a second plate in the viewport");
        assert_eq!(outline.origin, origin + inset() + point(px(x as f32), px(y as f32)));
        assert_eq!(outline.size, size(w, PANEL_HEIGHT));
        assert!(surface.outline(point(px(99.), px(75.)), None, w).is_none());
    }

    #[test]
    fn row_count_stays_between_one_and_the_maximum() {
        assert_eq!(row_count(px(0.)), 1);
        assert_eq!(row_count(px(-50.)), 1);
        assert_eq!(row_count(px(100_000.)), MAX_ROWS);
    }

    fn surface_with(modules: impl Iterator<Item = (ModuleId, Option<PanelPosition>, Pixels)> + Clone) -> Surface {
        let surface = Surface::default();
        surface.viewport(Bounds { origin: point(px(0.), px(0.)), size: size(px(1000.), px(400.)) });
        surface.install(point(px(0.), px(0.)), Layout::new(1, modules));
        surface
    }

    #[test]
    fn move_panel_reports_the_panels_it_can_pin_even_when_one_is_past_the_file_format() {
        // Panel 4 is pushed right of 65535 by panel 3, a position the patch file cannot hold.
        let surface = surface_with([
            (ModuleId(1), Some([0, 0]), px(200.)),
            (ModuleId(2), Some([300, 0]), px(200.)),
            (ModuleId(3), Some([65535, 0]), px(300.)),
            (ModuleId(4), Some([65535, 0]), px(300.)),
        ].into_iter());
        let moved = surface.move_panel(ModuleId(1), point(px(708.), px(100.))).unwrap();
        assert_eq!(moved, [(ModuleId(1), [700, 0]), (ModuleId(2), [300, 0]), (ModuleId(3), [65535, 0])]);
    }

    #[test]
    fn move_panel_is_a_no_op_for_an_unmoved_or_unknown_panel() {
        let surface = surface_with([(ModuleId(1), Some([0, 0]), px(200.))].into_iter());
        assert_eq!(surface.move_panel(ModuleId(1), point(px(8.), px(100.))), None);
        assert_eq!(surface.move_panel(ModuleId(9), point(px(400.), px(100.))), None);
    }

    #[test]
    fn reveal_delta_scrolls_the_new_faceplate_into_the_viewport() {
        let surface = Surface::default();
        surface.viewport(Bounds { origin: point(px(100.), px(0.)), size: size(px(400.), px(300.)) });
        surface.install(point(px(0.), px(0.)), Layout::new(1, [].into_iter()));
        let w = px(100.);
        assert_eq!(surface.reveal_delta([300, 0], w), px(0.), "already visible");
        assert_eq!(surface.reveal_delta([50, 0], w), px(50.), "off the left edge");
        assert_eq!(surface.reveal_delta([450, 0], w), px(-66.), "off the right edge");
        assert_eq!(surface.reveal_delta([450, 0], px(400.)), px(-350.), "wider than the viewport: align its left edge");
    }
}
