// SPDX-License-Identifier: GPL-3.0-only

//! The output window: the main image on black, fitted to the window. `f` or
//! a double click toggles fullscreen; Escape leaves it.

use std::sync::Arc;

use gpui_kit::{div, img, prelude::*, rgb, Context, FocusHandle, MouseButton, MouseDownEvent, ObjectFit, RenderImage, Window};

use super::{LeaveFullscreen, ToggleFullscreen};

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
