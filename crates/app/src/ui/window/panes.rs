// SPDX-License-Identifier: GPL-3.0-only

//! Tool panes are docked, hidden, or in their own window. The patch and engine stay in the main window.

use std::{collections::BTreeMap, mem, sync::Arc};

use gpui_kit::{
    div, img, point, prelude::*, px, rgb, size, AnyElement, AnyWindowHandle, App, Bounds, Context, Div, Entity, FocusHandle,
    ObjectFit, RenderImage, Stateful, Subscription, TitlebarOptions, Window, WindowBounds, WindowId, WindowOptions,
};
use gpui_kit::component::{button::ButtonVariants, ActiveTheme, Sizable};
use vbash_core::{def::{Family, ModuleDef, PROGRAM_ACTIONS}, patch::{Edit, ModuleId}};
use vbash_engine::registry::Entry;

use super::{MainWindow, PreviewImages, VbashWindow, APP_ID};
use crate::{
    session::Command,
    ui::{
        controls::{button, dim, Owner},
        library::ModuleLibrary,
        menus::{FindModule, Quit, ToggleInspector, ToggleLibrary, ToggleMainPreview, ToggleModuleDisplays, MAIN},
        patch_view::{binding_label, describe, family_info, info_panel, jack_legend, module_info},
    },
};

const RIGHT_WIDTH: f32 = 310.;

#[derive(Clone, Copy)]
pub(super) enum PaneKind { Library, Inspector, Preview }

impl PaneKind {
    const ALL: [Self; 3] = [Self::Library, Self::Inspector, Self::Preview];

    fn label(self) -> &'static str {
        match self { Self::Library => "Module Library", Self::Inspector => "Inspector", Self::Preview => "Main Preview" }
    }

    fn id(self) -> &'static str {
        match self { Self::Library => "pane-library", Self::Inspector => "pane-inspector", Self::Preview => "pane-preview" }
    }

    fn window_options(self, cx: &App) -> WindowOptions {
        let (width, height, x, y) = match self {
            Self::Library => (300., 660., -280., 0.),
            Self::Inspector => (400., 440., 290., 80.),
            Self::Preview => (600., 400., 120., -90.),
        };
        let mut bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        bounds.origin += point(px(x), px(y));
        WindowOptions {
            titlebar: Some(TitlebarOptions { title: Some(format!("vbash — {}", self.label()).into()), ..Default::default() }),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some(APP_ID.into()),
            ..Default::default()
        }
    }
}

#[derive(Default)]
enum Placement {
    #[default]
    Docked,
    Hidden,
    // Window creation is deferred until the docked pane's event dispatch finishes.
    Opening,
    Floating { handle: AnyWindowHandle, view: Entity<FloatingPane> },
}

#[derive(Default)]
pub(super) struct Panes([Placement; 3]);

impl Panes {
    pub(super) fn docked(&self, kind: PaneKind) -> bool { matches!(self.0[kind as usize], Placement::Docked) }
    pub(super) fn visible(&self, kind: PaneKind) -> bool { !matches!(self.0[kind as usize], Placement::Hidden) }

    pub(super) fn reload_library(&self, entries: &BTreeMap<String, Entry>, cx: &mut App) {
        if let Placement::Floating { view, .. } = &self.0[PaneKind::Library as usize] {
            view.update(cx, |pane, cx| {
                if let Content::Library { entries: live, .. } = &mut pane.content {
                    live.clone_from(entries);
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn show_preview(&self, images: &PreviewImages, cx: &mut App) {
        if let Placement::Floating { view, .. } = &self.0[PaneKind::Preview as usize] {
            view.update(cx, |pane, cx| {
                if let Content::Preview { image: latest, .. } = &mut pane.content {
                    *latest = images.main_preview();
                    cx.notify();
                }
            });
        }
    }
}

impl VbashWindow {
    fn set_pane(&mut self, kind: PaneKind, placement: Placement, cx: &mut Context<Self>) {
        if let Placement::Floating { handle, .. } = mem::replace(&mut self.panes.0[kind as usize], placement) {
            // This might be an event from `handle` itself; GPUI is still borrowing that window.
            App::defer(cx, move |cx| { let _ = handle.update(cx, |_, window, _| window.remove_window()); });
        }
        self.pane_changed(kind, cx);
    }

    fn pane_changed(&mut self, kind: PaneKind, cx: &mut Context<Self>) {
        if matches!(kind, PaneKind::Library) { self.library_state.pointed.borrow_mut().take(); }
        if matches!(kind, PaneKind::Preview) { self.sync_previews(); }
        self.sync_menus(cx);
        cx.notify();
    }

    pub(super) fn toggle_pane(&mut self, kind: PaneKind, cx: &mut Context<Self>) {
        let placement = if self.panes.visible(kind) { Placement::Hidden } else { Placement::Docked };
        self.set_pane(kind, placement, cx);
    }

    pub(super) fn pane_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        let kind = PaneKind::ALL.into_iter().find(|kind| {
            matches!(&self.panes.0[*kind as usize], Placement::Floating { handle, .. } if handle.window_id() == id)
        });
        if let Some(kind) = kind {
            self.panes.0[kind as usize] = Placement::Hidden;
            self.pane_changed(kind, cx);
        }
    }

    fn float_pane(&mut self, kind: PaneKind, cx: &mut Context<Self>) {
        if !self.panes.docked(kind) { return; }
        self.set_pane(kind, Placement::Opening, cx);
        let main = self.main.view.clone();
        App::defer(cx, move |cx| {
            let Some(main) = main.upgrade() else { return };
            if !matches!(main.read(cx).panes.0[kind as usize], Placement::Opening) { return; }
            let opened = gpui_kit::open_window(kind.window_options(cx), cx, |window, cx| {
                cx.new(|cx| FloatingPane::new(kind, &main, window, cx))
            });
            main.update(cx, |main, cx| match opened {
                Ok((handle, view)) => main.set_pane(kind, Placement::Floating { handle, view }, cx),
                Err(error) => {
                    main.session.status = format!("Cannot open {}: {error}", kind.label());
                    main.set_pane(kind, Placement::Docked, cx);
                }
            });
        });
    }

    pub(super) fn find_module(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Placement::Floating { handle, view } = &self.panes.0[PaneKind::Library as usize] {
            let (handle, view) = (*handle, view.downgrade());
            App::defer(cx, move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    if let Some(view) = view.upgrade() {
                        view.update(cx, |pane, cx| {
                            if let Content::Library { library, .. } = &pane.content {
                                library.focus_search(window, cx);
                            }
                        });
                    }
                });
            });
        } else {
            if !self.panes.docked(PaneKind::Library) { self.set_pane(PaneKind::Library, Placement::Docked, cx); }
            self.library.focus_search(window, cx);
        }
    }

    pub(super) fn docked_library(&self, cx: &App) -> AnyElement {
        let body = self.library.render(&self.session.registry.entries, true, cx);
        pane_shell(PaneKind::Library, false, &self.main, cx).w(px(220.)).flex_none().child(library_scroll(body)).into_any_element()
    }

    pub(super) fn docked_right_column(&self, cx: &App) -> Option<AnyElement> {
        let preview = self.panes.docked(PaneKind::Preview);
        let inspector = self.panes.docked(PaneKind::Inspector);
        if !preview && !inspector { return None; }
        Some(div().w(px(RIGHT_WIDTH)).flex_none().min_h_0().flex().flex_col().gap_2()
            .when(preview, |column| column.child(pane_shell(PaneKind::Preview, false, &self.main, cx).flex_none()
                .child(preview_frame(self.images.main_preview(), self.session.engine.is_some(), cx)
                    .h(px(RIGHT_WIDTH * 9. / 16. + 24.)))))
            .when(inspector, |column| column.child(pane_shell(PaneKind::Inspector, false, &self.main, cx)
                .child(inspector_scroll(Info::read(self).render(&self.main, cx), cx))))
            .into_any_element())
    }
}

fn pane_shell(kind: PaneKind, floating: bool, main: &MainWindow, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    let control = if floating {
        button(format!("{}-dock", kind.id()), "Dock").tooltip("Return this pane to the rack")
    } else {
        button(format!("{}-float", kind.id()), "Float").tooltip("Open this pane in its own window")
    };
    let placement = control.ghost().xsmall().on_click(main.listener(move |main, _, _, cx| {
        if floating { main.set_pane(kind, Placement::Docked, cx); } else { main.float_pane(kind, cx); }
    }));
    let close = button(format!("{}-close", kind.id()), "Close").ghost().xsmall().tooltip("Hide this pane (restore from View)")
        .on_click(main.listener(move |main, _, _, cx| main.set_pane(kind, Placement::Hidden, cx)));
    div().id(kind.id()).flex().flex_col().min_h_0().overflow_hidden().rounded_md().border_1().border_color(theme.border)
        .child(div().flex_none().flex().items_center().gap_1().px_1p5().py_0p5().bg(theme.muted)
            .child(div().flex_1().min_w_0().truncate().text_xs().font_weight(gpui_kit::FontWeight::SEMIBOLD).child(kind.label()))
            .child(placement).child(close))
}

fn library_scroll(body: AnyElement) -> Stateful<Div> {
    div().id("library").flex_1().min_h_0().overflow_y_scroll().p_1().child(body)
}

fn inspector_scroll(body: AnyElement, cx: &App) -> Stateful<Div> {
    div().id("inspector-scroll").flex_1().min_h_0().overflow_y_scroll().p_1().flex().flex_col().gap_2()
        .child(body).child(jack_legend(cx))
}

fn preview_frame(image: Option<Arc<RenderImage>>, has_engine: bool, cx: &App) -> Div {
    div().flex_1().min_h_0().flex().flex_col()
        .child(div().id("main-preview").flex_1().min_h_0().bg(rgb(0x000000))
            .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Contain))))
        .child(div().flex_none().px_2().py_1().child(dim(if has_engine { "Main output" } else { "No engine" }, cx)))
}

/// Only the inspector's display data, not the patch. Detached panes don't read the main entity during render:
/// in GPUI that would subscribe their windows to every rack frame.
enum Info {
    Library(Option<Arc<ModuleDef>>),
    Family(Family, Vec<Arc<ModuleDef>>),
    Module { id: ModuleId, def: Arc<ModuleDef>, collapsed: bool, bindings: String },
}

impl Info {
    fn read(main: &VbashWindow) -> Self {
        if let Some(kind) = main.library_state.pointed.borrow().as_deref() {
            if let Some(family) = kind.strip_prefix("family:").and_then(Family::parse) {
                return Self::Family(family, main.session.registry.family(family));
            }
            return Self::Library(main.session.registry.get(kind));
        }
        let patch = &main.session.patch;
        let Some(module) = main.selected().and_then(|id| patch.module(id)) else { return Self::Library(None) };
        let (id, def) = (module.id, &module.def);
        let programs = def.family.map_or(0, |_| PROGRAM_ACTIONS.len());
        let bindings: Vec<_> = (0..def.slot_count() + programs).filter_map(|slot| {
            let label = binding_label(patch, id, slot as u16)?;
            let what = match def.slot_param(slot) {
                Some((param, false)) => param.label.clone(),
                Some((param, true)) => format!("{} amount", param.label),
                None => ["Previous program", "Next program", "Random program"][def.program_action(slot)?].to_owned(),
            };
            Some(format!("{what}: {label}"))
        }).collect();
        let bindings = if bindings.is_empty() { "No MIDI or OSC bindings".to_owned() } else { format!("Bound: {}", bindings.join(", ")) };
        Self::Module { id, def: def.clone(), collapsed: module.collapsed, bindings }
    }

    fn render(&self, main: &MainWindow, cx: &App) -> AnyElement {
        match self {
            Self::Library(def) => module_info(def.clone(), cx),
            Self::Family(family, programs) => family_info(*family, programs, cx),
            Self::Module { id, def, collapsed, bindings } => {
                let id = *id;
                let action = if *collapsed { "Expand" } else { "Collapse" };
                let actions = div().flex().flex_wrap().gap_1().pt_1()
                    .child(button("inspector-duplicate", "Duplicate").ghost()
                        .on_click(main.listener(|main, _, window, cx| main.duplicate(window, cx))))
                    .child(button("inspector-reset", "Reset knobs").ghost()
                        .on_click(main.listener(move |main, _, window, cx| main.send(Command::ResetModule(id), window, cx))))
                    .child(button("inspector-collapse", action).ghost()
                        .on_click(main.listener(|main, _, window, cx| main.toggle_collapsed(window, cx))))
                    .child(button("inspector-delete", "Delete").ghost().on_click(main.listener(move |main, _, window, cx| {
                        main.send(Command::Edit(Edit::Remove(id)), window, cx);
                    })));
                describe(info_panel(cx), def, cx).child(dim(bindings.clone(), cx)).child(actions).into_any_element()
            }
        }
    }
}

enum Content {
    Library { library: ModuleLibrary, entries: BTreeMap<String, Entry> },
    Inspector { info: Info, _observe: Subscription },
    Preview { has_engine: bool, image: Option<Arc<RenderImage>>, painted: Option<Arc<RenderImage>> },
}

struct FloatingPane {
    kind: PaneKind,
    main: MainWindow,
    focus: FocusHandle,
    content: Content,
}

impl FloatingPane {
    fn new(kind: PaneKind, main: &Entity<VbashWindow>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let source = main.read(cx);
        let link = source.main.clone();
        let content = match kind {
            PaneKind::Library => {
                let entries = source.session.registry.entries.clone();
                let state = source.library_state.clone();
                Content::Library { library: ModuleLibrary::new(state, link.clone(), window, cx), entries }
            }
            PaneKind::Inspector => {
                let info = Info::read(source);
                let mut selection = source.selected();
                let mut pointed = source.library_state.pointed.borrow().clone();
                let mut generation = source.inspector_generation;
                let observe = cx.observe(main, move |pane, main, cx| {
                    let source = main.read(cx);
                    let next_selection = source.selected();
                    let next_pointed = source.library_state.pointed.borrow();
                    if next_selection == selection && *next_pointed == pointed && source.inspector_generation == generation { return; }
                    selection = next_selection;
                    pointed.clone_from(&next_pointed);
                    drop(next_pointed);
                    generation = source.inspector_generation;
                    if let Content::Inspector { info, .. } = &mut pane.content { *info = Info::read(source); }
                    cx.notify();
                });
                Content::Inspector { info, _observe: observe }
            }
            PaneKind::Preview => Content::Preview {
                has_engine: source.session.engine.is_some(), image: source.images.main_preview(), painted: None,
            },
        };
        Self { kind, main: link, focus, content }
    }
}

impl Render for FloatingPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &mut self.content {
            Content::Library { library, entries } => library_scroll(library.render(entries, false, cx)).into_any_element(),
            Content::Inspector { info, .. } => inspector_scroll(info.render(&self.main, cx), cx).into_any_element(),
            Content::Preview { has_engine, image, painted } => {
                // The same RenderImage can be on the rack's Output faceplate. Each window retires only
                // the image it actually used, in its own sprite atlas.
                if painted.as_ref().is_some_and(|old| image.as_ref().is_none_or(|new| !Arc::ptr_eq(old, new))) {
                    if let Some(old) = painted.take() { let _ = window.drop_image(old); }
                }
                painted.clone_from(image);
                preview_frame(image.clone(), *has_engine, cx).into_any_element()
            }
        };
        let theme = cx.theme();
        div().id("floating-pane").track_focus(&self.focus).key_context(MAIN)
            .size_full().p_2().flex().flex_col().bg(theme.background).text_color(theme.foreground)
            // These actions also work from the native View menu with a floating pane focused.
            .on_action(self.main.listener(|main, _: &FindModule, window, cx| main.find_module(window, cx)))
            .on_action(self.main.listener(|main, _: &ToggleLibrary, _, cx| main.toggle_pane(PaneKind::Library, cx)))
            .on_action(self.main.listener(|main, _: &ToggleInspector, _, cx| main.toggle_pane(PaneKind::Inspector, cx)))
            .on_action(self.main.listener(|main, _: &ToggleMainPreview, _, cx| main.toggle_pane(PaneKind::Preview, cx)))
            .on_action(self.main.listener(|main, _: &ToggleModuleDisplays, _, cx| main.toggle_module_displays(cx)))
            .on_action(|_: &Quit, _, cx| cx.quit())
            .child(pane_shell(self.kind, true, &self.main, cx).flex_1().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{test::TestWindowExt, TestAppContext};

    fn act<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(handle, |_, window, cx| f(window, cx)).expect("pane is open")
    }

    fn floating(main: &Entity<VbashWindow>, kind: PaneKind, cx: &TestAppContext) -> AnyWindowHandle {
        main.read_with(cx, |main, _| match &main.panes.0[kind as usize] {
            Placement::Floating { handle, .. } => *handle,
            _ => panic!("{} should be floating", kind.label()),
        })
    }

    #[gpui_kit::test]
    fn floating_panes_edit_the_patch_and_recover_independently(cx: &mut TestAppContext) {
        let (rack, main) = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::ui::bind_keys(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))))),
                ..Default::default()
            };
            let modules = std::env::temp_dir().join(format!("vbash-pane-test-{}", std::process::id()));
            let session = crate::session::Session::new(None, modules, None);
            gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| VbashWindow::new(session, window, cx))).unwrap()
        });

        let docked_width = act(cx, rack, |window, cx| {
            window.render_frame(cx);
            window.find("patch-board").bounds().size.width
        });
        act(cx, rack, |window, cx| window.click("pane-library-float", cx));
        act(cx, rack, |window, cx| window.click("pane-inspector-float", cx));
        act(cx, rack, |window, cx| window.click("pane-preview-float", cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 4);
        act(cx, rack, |window, cx| {
            window.render_frame(cx);
            assert!(window.find("patch-board").bounds().size.width > docked_width + px(RIGHT_WIDTH + 200.));
        });

        let library = floating(&main, PaneKind::Library, cx);
        act(cx, library, |window, cx| {
            window.click("module-search", cx);
            window.input("ramps", cx);
            window.click("module-library-ramps", cx);
            window.click("module-search", cx);
            window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
            window.input("oscillator", cx);
            window.press("enter", cx);
        });
        main.read_with(cx, |main, _| {
            assert_eq!(main.session.patch.modules.iter().map(|module| module.kind.as_str()).collect::<Vec<_>>(),
                ["ramps", "oscillator"]);
        });

        // Docking one pane leaves the other two alone.
        let inspector = floating(&main, PaneKind::Inspector, cx);
        act(cx, rack, |window, cx| {
            main.update(cx, |main, cx| {
                main.patch_view.select(Some(ModuleId(1)));
                main.follow_up(window, cx);
            });
        });
        act(cx, inspector, |window, cx| window.click("inspector-collapse", cx));
        assert!(main.read_with(cx, |main, _| main.session.patch.modules[0].collapsed));
        act(cx, inspector, |window, cx| window.click("pane-inspector-dock", cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 3);
        assert!(main.read_with(cx, |main, _| main.panes.docked(PaneKind::Inspector)));

        // Native close hides only the preview, then its View action restores it.
        let preview = floating(&main, PaneKind::Preview, cx);
        act(cx, preview, |window, _| window.remove_window());
        cx.run_until_parked();
        assert!(!main.read_with(cx, |main, _| main.panes.visible(PaneKind::Preview)));
        assert_eq!(cx.windows().len(), 2);
        act(cx, rack, |window, cx| window.dispatch_action(Box::new(ToggleMainPreview), cx));
        cx.run_until_parked();
        assert!(main.read_with(cx, |main, _| main.panes.docked(PaneKind::Preview)));
        assert_eq!(floating(&main, PaneKind::Library, cx), library);
    }
}
