// SPDX-License-Identifier: GPL-3.0-only

//! Output windows: an Output module's image on black, fitted to the window. `f`
//! or a double click toggles fullscreen; Escape leaves it.

use std::{rc::Rc, sync::Arc};

use gpui_kit::{
    div, img, prelude::*, rgb, App, Context, FocusHandle, MouseButton, MouseDownEvent, ObjectFit, PlatformDisplay, RenderImage,
    SharedString, Window,
};

use super::{LeaveFullscreen, ToggleFullscreen};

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

pub(super) struct OutputWindow {
    image: Option<Arc<RenderImage>>,
    retired: Vec<Arc<RenderImage>>,
    focus: FocusHandle,
}

impl OutputWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { image: None, retired: Vec::new(), focus }
    }

    pub fn show(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        if let Some(old) = self.image.replace(image) { self.retired.push(old); }
        cx.notify();
    }
}

impl Render for OutputWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for image in self.retired.drain(..) { let _ = window.drop_image(image); }
        div().id("output-window").track_focus(&self.focus).key_context("OutputWindow")
            .on_action(cx.listener(|_, _: &ToggleFullscreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|_, _: &LeaveFullscreen, window, _| if window.is_fullscreen() { window.toggle_fullscreen() }))
            .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                if event.click_count == 2 { window.toggle_fullscreen(); }
            })
            .size_full().bg(rgb(0x000000))
            .children(self.image.clone().map(|image| img(image).size_full().object_fit(ObjectFit::Contain)))
    }
}
