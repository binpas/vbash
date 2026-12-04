// SPDX-License-Identifier: GPL-3.0-only
use std::{cell::Cell, rc::Rc};

use gpui_kit::{canvas, div, px, quad, AnyElement, Context, DispatchPhase, DragMoveEvent, MouseUpEvent, Pixels,
    ScrollHandle, Window, prelude::*};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{scroll::ScrollableElement, ActiveTheme};
use vbash_core::patch::ModuleId;

use super::{board::{Layout, PanelPosition, Surface, PANEL_HEIGHT}, ModuleDrag};

pub(super) type Panel = (ModuleId, Option<PanelPosition>, Pixels, AnyElement);

#[derive(Clone, Default)]
pub(super) struct Rack {
    pub surface: Surface,
    scroll: ScrollHandle,
    drag: Rc<Cell<Option<(Option<ModuleId>, Pixels)>>>,
}

impl Rack {
    pub fn reveal(&self, position: PanelPosition, width: Pixels) {
        let mut offset = self.scroll.offset();
        offset.x = (offset.x + self.surface.reveal_delta(position, width)).min(px(0.));
        self.scroll.set_offset(offset);
    }

    pub fn render<V: 'static>(&self, window: &Window, cx: &Context<V>, panels: Vec<Panel>,
        cables: impl IntoElement, hint: impl IntoElement) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>>
    {
        let theme = cx.theme();
        let rows = self.surface.rows(window.viewport_size().height - px(128.));
        let layout = Layout::new(rows, panels.iter().map(|(id, at, width, _)| (*id, *at, *width)));
        let rail = theme.foreground.opacity(0.11);
        let bed = theme.foreground.opacity(0.035);
        let content = div().relative().flex_none().w(layout.width()).min_w_full().h(layout.height())
            .children((0..rows).map(|row| {
                div().absolute().left_0().right_0().top(Layout::rail_y(row) + px(7.)).h(PANEL_HEIGHT + px(2.))
                    .border_y_1().border_color(rail).bg(bed)
            }))
            .when(panels.is_empty(), |content| content.child(div().absolute().top(px(24.)).left(px(24.)).child(hint)))
            .children(panels.into_iter().map(|(id, _, _, panel)| {
                let at = layout.panels.iter().find(|p| p.id == id).unwrap().origin();
                div().absolute().left(at.x).top(at.y).child(panel)
            }))
            .child(cables);
        let surface = self.surface.clone();
        let content = content.child(canvas(move |bounds, _, _| surface.install(bounds.origin, layout), |_, _, _, _| {})
            .absolute().inset_0());
        let surface = self.surface.clone();
        let outline = self.surface.clone();
        let (dragging, active, clear) = (self.drag.clone(), self.drag.clone(), self.drag.clone());
        let ring = theme.ring;
        let overlay = canvas(move |bounds, window, cx| {
            if surface.viewport(bounds) { cx.notify(window.current_view()); }
        }, move |_, _, window, cx| {
            if let Some((id, width)) = active.get().filter(|_| cx.has_active_drag())
                && let Some(bounds) = outline.outline(window.mouse_position(), id, width)
            {
                window.paint_quad(quad(bounds, px(4.), ring.opacity(0.16), px(2.), ring, Default::default()));
            }
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Capture { clear.set(None); }
            });
        }).absolute().inset_0();
        div().id("patch-board").test_support().relative().size_full().min_w_0().min_h_0().overflow_hidden()
            .rounded_md().border_1().border_color(theme.border).bg(theme.background)
            .child(div().id("rack-scroll").absolute().inset_0().overflow_x_scroll().overflow_y_hidden().track_scroll(&self.scroll)
                .child(content))
            .child(overlay)
            .horizontal_scrollbar(&self.scroll)
            .on_drag_move(move |event: &DragMoveEvent<ModuleDrag>, window, cx| {
                dragging.set(Some(event.drag(cx).footprint()));
                window.refresh();
            })
    }
}
