// SPDX-License-Identifier: GPL-3.0-only

//! Output windows: an Output module's image on black, fitted to the window. `f`
//! or a double click toggles fullscreen; Escape leaves it. While the Output's warp
//! is being edited, its four corners show as handles to drag.

use std::{rc::Rc, sync::Arc};

use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    canvas, div, img, point, prelude::*, px, rgb, size, AnyElement, App, Bounds, Context, FocusHandle, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, PlatformDisplay, RenderImage, SharedString, Size, Window,
};
use vbash_core::{patch::{Edit, ModuleId}, warp::{self, Corners, WARP_KEY}};

use super::{images::Shown, palette, window::MainWindow, LeaveFullscreen, ToggleFullscreen};
use crate::session::Command;

/// A connected display: its key for the Output `display` setting, its label, and the display.
pub(super) struct Display {
    pub key: String,
    pub label: SharedString,
    pub display: Rc<dyn PlatformDisplay>,
}

/// The connected displays. A key is the display's uuid, or its number where the platform has none
/// (X11 shows all monitors as one display).
pub(super) fn displays(cx: &App) -> Vec<Display> {
    cx.displays().into_iter().enumerate().map(|(k, display)| {
        let key = display.uuid().ok().filter(|uuid| !uuid.is_nil()).map_or_else(|| (k + 1).to_string(), |uuid| uuid.to_string());
        let size = display.bounds().size;
        let label = format!("Display {} ({}×{})", k + 1, f32::from(size.width), f32::from(size.height)).into();
        Display { key, label, display }
    }).collect()
}

/// The corners being edited, the engine image's aspect ratio, and the corner a drag holds.
struct WarpEdit {
    corners: Corners,
    aspect: f32,
    dragging: Option<usize>,
}

/// The image on screen and the replaced ones whose textures the next frame frees. A replaced image that was never
/// painted (the window is hidden or minimized) has no texture and is dropped at once.
#[derive(Default)]
struct Frames {
    shown: Shown,
    retired: Vec<Arc<RenderImage>>,
}

impl Frames {
    fn show(&mut self, image: Arc<RenderImage>) { self.retired.extend(self.shown.replace(image)); }

    /// Hands the retired images to `free`, and returns the image the frame now rendering draws.
    fn paint(&mut self, free: impl FnMut(Arc<RenderImage>)) -> Option<Arc<RenderImage>> {
        self.retired.drain(..).for_each(free);
        self.shown.paint()
    }
}

pub(super) struct OutputWindow {
    /// The Output module the window shows.
    module: ModuleId,
    main: MainWindow,
    frames: Frames,
    focus: FocusHandle,
    warp: Option<WarpEdit>,
}

/// Where the image sits in a window of `viewport`: fitted whole and centred, as `ObjectFit::Contain` draws it.
fn image_rect(viewport: Size<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let (w, h) = (f32::from(viewport.width), f32::from(viewport.height));
    let (iw, ih) = if w / h.max(1.0) > aspect { (h * aspect, h) } else { (w, w / aspect) };
    Bounds { origin: point(px((w - iw) / 2.0), px((h - ih) / 2.0)), size: size(px(iw), px(ih)) }
}

impl OutputWindow {
    pub fn new(module: ModuleId, main: MainWindow, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { module, main, frames: Frames::default(), focus, warp: None }
    }

    pub fn show(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        self.frames.show(image);
        cx.notify();
    }

    /// Shows the warp's corners and the image's aspect ratio as handles, or hides them with `None`. A drag in progress
    /// keeps its own corners.
    pub fn set_warp(&mut self, edit: Option<(Corners, f32)>, cx: &mut Context<Self>) {
        match (&mut self.warp, edit) {
            (Some(warp), Some((corners, aspect))) => {
                if warp.dragging.is_some() || (warp.corners == corners && warp.aspect == aspect) { return; }
                (warp.corners, warp.aspect) = (corners, aspect);
            }
            (None, None) => return,
            (warp, edit) => *warp = edit.map(|(corners, aspect)| WarpEdit { corners, aspect, dragging: None }),
        }
        cx.notify();
    }

    /// Moves the dragged corner under the pointer and sends the corners to the patch.
    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(warp) = &mut self.warp else { return };
        let Some(k) = warp.dragging else { return };
        // The button went up outside the window.
        if event.pressed_button != Some(MouseButton::Left) {
            warp.dragging = None;
            return cx.notify();
        }
        let rect = image_rect(window.viewport_size(), warp.aspect);
        let unit = |at: Pixels, from: Pixels, span: Pixels| (f32::from(at - from) / f32::from(span).max(1.0)).clamp(0.0, 1.0);
        let corner = [unit(event.position.x, rect.origin.x, rect.size.width), unit(event.position.y, rect.origin.y, rect.size.height)];
        if warp.corners[k] == corner { return; }
        warp.corners[k] = corner;
        let value = warp::format(&warp.corners);
        self.main.defer_send(Command::Edit(Edit::SetSetting { module: self.module, key: WARP_KEY.into(), value }), cx);
        cx.notify();
    }

    /// The quad's outline, a handle on each corner, and what to do.
    fn warp_overlay(&self, warp: &WarpEdit, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let rect = image_rect(window.viewport_size(), warp.aspect);
        let at = move |[u, v]: [f32; 2]| point(rect.origin.x + rect.size.width * u, rect.origin.y + rect.size.height * v);
        let (corners, pink, cyan) = (warp.corners, palette::pink(), palette::cyan());
        let outline = canvas(|_, _, _| (), move |_, (), window, _| {
            let mut path = PathBuilder::stroke(px(2.));
            path.move_to(at(corners[0]));
            for corner in [corners[1], corners[2], corners[3], corners[0]] { path.line_to(at(corner)); }
            if let Ok(path) = path.build() { window.paint_path(path, pink); }
        }).absolute().inset_0();
        let handles = (0..corners.len()).map(|k| {
            let center = at(corners[k]);
            div().id(SharedString::from(format!("warp-handle-{k}"))).test_support().absolute()
                .left(center.x - px(8.)).top(center.y - px(8.)).size(px(16.)).rounded_full().border_2().border_color(pink)
                .bg(cyan.opacity(0.6)).cursor_grab()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    // Not a double click on the window, which toggles fullscreen.
                    cx.stop_propagation();
                    if let Some(warp) = &mut this.warp { warp.dragging = Some(k); }
                }))
        });
        div().absolute().inset_0().child(outline).children(handles)
            .child(div().absolute().top_2().left_2().px_2().py_1().rounded_sm().bg(Hsla::from(rgb(0x000000)).opacity(0.6))
                .text_xs().text_color(pink).child("Editing warp — drag the corners"))
            .into_any_element()
    }
}

impl Render for OutputWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let image = self.frames.paint(|old| { let _ = window.drop_image(old); });
        let overlay = self.warp.as_ref().map(|warp| self.warp_overlay(warp, window, cx));
        div().id("output-window").track_focus(&self.focus).key_context("OutputWindow").relative()
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|_, _: &LeaveFullscreen, window, _| if window.is_fullscreen() { window.toggle_fullscreen() }))
            .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                if event.click_count == 2 { window.toggle_fullscreen(); }
            })
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| this.drag(event, window, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                if let Some(warp) = &mut this.warp && warp.dragging.take().is_some() { cx.notify(); }
            }))
            .size_full().bg(rgb(0x000000))
            .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Contain)))
            .children(overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Arc<RenderImage> { crate::ui::images::convert(image::RgbaImage::new(2, 2)) }

    #[test]
    fn a_window_that_is_not_drawn_keeps_no_replaced_frames() {
        let mut frames = Frames::default();
        for _ in 0..100 { frames.show(frame()); }
        assert!(frames.retired.is_empty());

        let mut freed = 0;
        assert!(frames.paint(|_| freed += 1).is_some());
        assert_eq!(freed, 0);
        // The frame that was painted has a texture; each frame replaced after it, before the next render, has none.
        for _ in 0..100 { frames.show(frame()); }
        assert_eq!(frames.retired.len(), 1);
        frames.paint(|_| freed += 1);
        assert_eq!(freed, 1);
    }
}
