// SPDX-License-Identifier: GPL-3.0-only
//! Measure the faceplates, reserve hand-placed panels, then pack the remaining panels into gaps.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{point, px, size, AnyElement, App, AvailableSpace, Bounds, Element, ElementId,
    GlobalElementId, InspectorElementId, LayoutId, Pixels, Point, Size, Style, Window};

use vbash_core::patch::ModuleId;

/// A hand-placed panel origin on the board.
pub(super) type PanelPosition = [u16; 2];

const GAP: Pixels = px(8.);
const EMPTY_HEIGHT: Pixels = px(72.);

fn position(p: Point<Pixels>) -> PanelPosition {
    [f32::from(p.x).ceil() as u16, f32::from(p.y).ceil() as u16]
}

fn offset([x, y]: PanelPosition) -> Point<Pixels> { point(px(f32::from(x)), px(f32::from(y))) }

fn overlaps(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    a.left() < b.right() + GAP && b.left() < a.right() + GAP &&
        a.top() < b.bottom() + GAP && b.top() < a.bottom() + GAP
}

/// Place at the requested x, clearing any overlapping plate by moving down.
fn clear_below(mut panel: Bounds<Pixels>, occupied: impl Iterator<Item = Bounds<Pixels>> + Clone) -> Bounds<Pixels> {
    while let Some(y) = occupied.clone().filter(|&b| overlaps(panel, b)).map(|b| b.bottom() + GAP).max() {
        panel.origin.y = y;
    }
    panel
}

fn pack(width: Pixels, panel: Size<Pixels>, occupied: &[Bounds<Pixels>]) -> Bounds<Pixels> {
    let mut candidate = Bounds { origin: Point::default(), size: panel };
    loop {
        if let Some(x) = occupied.iter().filter(|&&b| overlaps(candidate, b)).map(|b| b.right() + GAP).max() {
            if x + panel.width <= width {
                candidate.origin.x = x;
            } else {
                let y = occupied.iter().map(|b| b.bottom() + GAP).filter(|&y| y > candidate.origin.y).min()
                    .expect("the colliding rectangle has a lower edge");
                candidate.origin = point(px(0.), y);
            }
        } else {
            return candidate;
        }
    }
}

#[derive(Default)]
struct Geometry {
    bounds: Bounds<Pixels>,
    panels: Vec<(ModuleId, Bounds<Pixels>)>, // board coordinates, not screen coordinates
    grab: Point<Pixels>,
}

#[derive(Clone, Default)]
pub(super) struct Surface(Rc<RefCell<Geometry>>);
impl Surface {
    pub(super) fn grab(&self, id: ModuleId, mouse: Point<Pixels>) {
        let mut geometry = self.0.borrow_mut();
        if let Some((_, bounds)) = geometry.panels.iter().find(|(panel, _)| *panel == id) {
            geometry.grab = mouse - geometry.bounds.origin - bounds.origin;
        }
    }

    pub(super) fn new_position(&self, mouse: Point<Pixels>, width: Pixels) -> PanelPosition {
        let geometry = self.0.borrow();
        // Keep the new panel's title at the pointer and the panel inside the board.
        let p = mouse - geometry.bounds.origin - point(px(24.), px(16.));
        position(point(p.x.min((geometry.bounds.size.width - width).max(px(0.)).floor()), p.y))
    }

    pub(super) fn move_panel(&self, id: ModuleId, mouse: Point<Pixels>) -> Option<Vec<(ModuleId, PanelPosition)>> {
        let geometry = self.0.borrow();
        let (_, current) = geometry.panels.iter().find(|(panel, _)| *panel == id)?;
        let p = mouse - geometry.bounds.origin - geometry.grab;
        let max_x = (geometry.bounds.size.width - current.size.width).max(px(0.));
        let proposed = Bounds { origin: offset(position(point(p.x.min(max_x.floor()), p.y))), size: current.size };
        let others = geometry.panels.iter().filter(|(panel, _)| *panel != id).map(|(_, bounds)| *bounds);
        let destination = clear_below(proposed, others);
        Some(geometry.panels.iter().map(|(panel, bounds)| {
            (*panel, position(if *panel == id { destination.origin } else { bounds.origin }))
        }).collect())
    }
}

pub(super) struct Board {
    panels: Vec<(ModuleId, Option<PanelPosition>, AnyElement)>,
    surface: Surface,
}

impl Board {
    pub(super) fn new(panels: Vec<(ModuleId, Option<PanelPosition>, AnyElement)>, surface: Surface) -> Self {
        Self { panels, surface }
    }
}

pub(super) struct Layout {
    measured: Vec<(Option<PanelPosition>, Size<Pixels>)>,
    placed: Vec<Bounds<Pixels>>,
    // Per-panel indices in `placed`, which holds fixed entries first for collision checks.
    order: Vec<usize>,
    width: Option<Pixels>,
    height: Pixels,
}

impl Layout {
    fn new(measured: Vec<(Option<PanelPosition>, Size<Pixels>)>) -> Self {
        let n = measured.len();
        Self { measured, placed: Vec::with_capacity(n), order: vec![0; n], width: None, height: EMPTY_HEIGHT }
    }

    fn min_width(&self) -> Pixels {
        self.measured.iter().map(|(at, size)| at.map_or(px(0.), |at| offset(at).x) + size.width).max().unwrap_or(px(0.))
    }

    fn arrange(&mut self, width: Pixels) -> Pixels {
        if self.width == Some(width) { return self.height; }
        self.width = Some(width);
        self.placed.clear();
        for fixed in [true, false] {
            for (index, &(at, size)) in self.measured.iter().enumerate().filter(|(_, (at, _))| at.is_some() == fixed) {
                let bounds = if let Some(at) = at {
                    clear_below(Bounds { origin: offset(at), size }, self.placed.iter().copied())
                } else {
                    pack(width, size, &self.placed)
                };
                self.order[index] = self.placed.len();
                self.placed.push(bounds);
            }
        }
        self.height = self.placed.iter().map(|b| b.bottom()).max().unwrap_or(EMPTY_HEIGHT);
        self.height
    }

    fn in_panel_order(&self) -> impl Iterator<Item = Bounds<Pixels>> + '_ { self.order.iter().map(|&index| self.placed[index]) }
}

impl Element for Board {
    type RequestLayoutState = Rc<RefCell<Layout>>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> { None }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App)
        -> (LayoutId, Self::RequestLayoutState)
    {
        let measured = self.panels.iter_mut().map(|(_, at, element)| {
            let size = element.layout_as_root(size(AvailableSpace::MaxContent, AvailableSpace::MaxContent), window, cx);
            (*at, size.map(|p| p.ceil()))
        }).collect();
        let layout = Rc::new(RefCell::new(Layout::new(measured)));
        let min_width = layout.borrow().min_width();
        let mut style = Style::default();
        style.min_size.width = min_width.into();
        let measure = layout.clone();
        let id = window.request_measured_layout(style, move |known, space, _, _| {
            let available = match space.width { AvailableSpace::Definite(w) => w, _ => min_width };
            let width = known.width.unwrap_or(available).max(min_width);
            size(width, measure.borrow_mut().arrange(width))
        });
        (id, layout)
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState, window: &mut Window, cx: &mut App)
    {
        let mut layout = layout.borrow_mut();
        layout.arrange(bounds.size.width);
        let mut geometry = self.surface.0.borrow_mut();
        geometry.bounds = bounds;
        geometry.panels.clear();
        for ((id, _, element), placement) in self.panels.iter_mut().zip(layout.in_panel_order()) {
            element.prepaint_at(bounds.origin + placement.origin, window, cx);
            geometry.panels.push((*id, placement));
        }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState, _: &mut (), window: &mut Window, cx: &mut App)
    {
        for (_, _, element) in &mut self.panels { element.paint(window, cx); }
    }
}
