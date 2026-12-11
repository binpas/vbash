// SPDX-License-Identifier: GPL-3.0-only

//! Tool panes are docked, hidden, or in their own window. The patch and engine stay in the main window.

use std::{collections::BTreeMap, mem, sync::Arc};

use gpui_kit::{
    div, img, point, prelude::*, px, rgb, size, AnyElement, AnyWindowHandle, App, Bounds, Context, Div, Entity, FocusHandle,
    ObjectFit, RenderImage, Stateful, Subscription, TitlebarOptions, Window, WindowBounds, WindowId, WindowOptions,
};
use gpui_kit::component::{button::ButtonVariants, ActiveTheme, Sizable};
use vbash_core::{def::{Family, ModuleDef, Native}, patch::{Edit, ModuleId}, timeline::TIMELINE_KEY};
use vbash_engine::registry::Entry;

use super::{document_actions, MainWindow, PreviewImages, TimelineEditor, VbashWindow, APP_ID};
use crate::{
    session::Command,
    ui::{
        controls::{button, dim, Owner},
        library::ModuleLibrary,
        menus::MAIN,
        patch_view::{binding_label, describe, family_info, info_panel, jack_legend, module_info},
    },
};

const RIGHT_WIDTH: f32 = 310.;

#[derive(Clone, Copy)]
pub(super) enum PaneKind { Library, Inspector, Preview, Timeline }

impl PaneKind {
    const ALL: [Self; 4] = [Self::Library, Self::Inspector, Self::Preview, Self::Timeline];

    fn label(self) -> &'static str {
        match self {
            Self::Library => "Module Library", Self::Inspector => "Inspector", Self::Preview => "Main Preview",
            Self::Timeline => "Timeline",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Library => "pane-library", Self::Inspector => "pane-inspector", Self::Preview => "pane-preview",
            Self::Timeline => "pane-timeline",
        }
    }

    fn window_options(self, cx: &App) -> WindowOptions {
        let (width, height, x, y) = match self {
            Self::Library => (300., 660., -280., 0.),
            Self::Inspector => (400., 440., 290., 80.),
            Self::Preview => (600., 400., 120., -90.),
            Self::Timeline => (1080., 395., 0., 160.),
        };
        let mut bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        bounds.origin += point(px(x), px(y));
        WindowOptions {
            titlebar: Some(TitlebarOptions { title: Some(format!("vbash — {}", self.label()).into()), ..Default::default() }),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: matches!(self, Self::Timeline).then(|| size(px(560.), px(295.))),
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

pub(super) struct Panes([Placement; PaneKind::ALL.len()]);

impl Default for Panes {
    fn default() -> Self { Self([Placement::Docked, Placement::Docked, Placement::Docked, Placement::Hidden]) }
}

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
        if matches!(kind, PaneKind::Timeline) {
            if self.panes.visible(kind) {
                self.sync_timeline(cx);
            } else {
                self.timeline_editor.update(cx, |editor, cx| editor.set_snapshot(None, "", 120.0, None, None, 60, cx));
            }
        }
        self.sync_menus(cx);
        cx.notify();
    }

    pub(super) fn toggle_pane(&mut self, kind: PaneKind, cx: &mut Context<Self>) {
        if matches!(kind, PaneKind::Timeline) && !self.panes.visible(kind) {
            let is_timeline = |id| self.session.patch.module(id).is_some_and(|m| m.def.native() == Some(Native::Timeline));
            let module = self.selected().filter(|&id| is_timeline(id)).or(self.timeline_module.filter(|&id| is_timeline(id)))
                .or_else(|| self.session.patch.modules.iter().find(|m| is_timeline(m.id)).map(|m| m.id));
            if let Some(id) = module { self.open_timeline(id, cx); }
            return;
        }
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

    pub(super) fn open_timeline(&mut self, module: ModuleId, cx: &mut Context<Self>) {
        if !self.session.patch.module(module).is_some_and(|m| m.def.native() == Some(Native::Timeline)) { return; }
        self.timeline_module = Some(module);
        if !self.panes.visible(PaneKind::Timeline) {
            self.set_pane(PaneKind::Timeline, Placement::Docked, cx);
        } else {
            self.sync_timeline(cx);
            if let Placement::Floating { handle, .. } = &self.panes.0[PaneKind::Timeline as usize] {
                let handle = *handle;
                App::defer(cx, move |cx| { let _ = handle.update(cx, |_, window, _| window.activate_window()); });
            }
            cx.notify();
        }
    }

    pub(super) fn close_timeline(&mut self, cx: &mut Context<Self>) {
        if self.panes.visible(PaneKind::Timeline) { self.set_pane(PaneKind::Timeline, Placement::Hidden, cx); }
    }

    pub(super) fn sync_timeline(&mut self, cx: &mut Context<Self>) {
        if !self.panes.visible(PaneKind::Timeline) { return; }
        let Some(module) = self.timeline_module.and_then(|id| self.session.patch.module(id))
            .filter(|m| m.def.native() == Some(Native::Timeline))
        else {
            self.timeline_module = None;
            self.close_timeline(cx);
            return;
        };
        let state = self.images.media(module.id);
        let (patch, fps, asset_dir) = (&self.session.patch, self.session.format.fps, self.session.asset_dir());
        self.timeline_editor.update(cx, |editor, cx| {
            editor.set_snapshot(Some(module.id), module.setting(TIMELINE_KEY), patch.bpm, state, asset_dir, fps, cx);
        });
    }

    pub(super) fn docked_timeline(&self, window: &Window, cx: &App) -> Option<AnyElement> {
        self.panes.docked(PaneKind::Timeline).then(|| {
            let height = px(294.).min(window.viewport_size().height * 0.60);
            pane_shell(PaneKind::Timeline, false, &self.main, cx).h(height).flex_none()
                .child(self.timeline_editor.clone()).into_any_element()
        })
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
        let bindings: Vec<_> = (0..def.midi_slot_count()).filter_map(|slot| {
            let label = binding_label(patch, id, slot as u16)?;
            let what = match def.slot_param(slot) {
                Some((param, false)) => param.label.clone(),
                Some((param, true)) => format!("{} amount", param.label),
                None => def.action_label(def.action(slot)?),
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
    Timeline(Entity<TimelineEditor>),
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
            PaneKind::Timeline => Content::Timeline(source.timeline_editor.clone()),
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
            Content::Timeline(editor) => editor.clone().into_any_element(),
        };
        let theme = cx.theme();
        let root = div().id("floating-pane").track_focus(&self.focus).key_context(MAIN)
            .size_full().p_2().flex().flex_col().bg(theme.background).text_color(theme.foreground);
        // The main window's actions, so shortcuts and the native menus work with a floating pane focused.
        document_actions(root, &self.main).child(pane_shell(self.kind, true, &self.main, cx).flex_1().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{test::TestWindowExt, TestAppContext};
    use crate::ui::menus::{ToggleMainPreview, Undo};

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
    fn timeline_editor_docks_floats_and_closes_when_its_module_is_removed(cx: &mut TestAppContext) {
        let (rack, main) = cx.update(|cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))))),
                ..Default::default()
            };
            let modules = std::env::temp_dir().join(format!("vbash-timeline-pane-modules-{}", std::process::id()));
            let mut session = crate::session::Session::new(None, modules, None);
            let kind = session.registry.get("timeline").unwrap();
            session.apply(Command::Edit(Edit::Add { kind, position: None })).unwrap();
            gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| VbashWindow::new(session, window, cx))).unwrap()
        });
        act(cx, rack, |window, cx| {
            window.render_frame(cx);
            window.click("timeline-edit-1", cx);
            window.render_frame(cx);
            window.click("pane-timeline-float", cx);
        });
        cx.run_until_parked();
        let pane = floating(&main, PaneKind::Timeline, cx);
        act(cx, pane, |window, cx| window.click("pane-timeline-dock", cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        assert!(main.read_with(cx, |main, _| main.panes.docked(PaneKind::Timeline)));

        act(cx, rack, |window, cx| main.update(cx, |main, cx| {
            main.send(Command::Edit(Edit::Remove(ModuleId(1))), window, cx);
        }));
        assert!(!main.read_with(cx, |main, _| main.panes.visible(PaneKind::Timeline)));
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
            assert!(window.find("patch-board").bounds().size.width > docked_width);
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

    #[gpui_kit::test]
    fn a_floating_pane_runs_the_main_windows_document_actions(cx: &mut TestAppContext) {
        let (rack, main) = cx.update(|cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))))),
                ..Default::default()
            };
            let modules = std::env::temp_dir().join(format!("vbash-pane-actions-{}", std::process::id()));
            let session = crate::session::Session::new(None, modules, None);
            gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| VbashWindow::new(session, window, cx))).unwrap()
        });
        act(cx, rack, |window, cx| window.click("pane-inspector-float", cx));
        cx.run_until_parked();
        let inspector = floating(&main, PaneKind::Inspector, cx);
        act(cx, rack, |window, cx| main.update(cx, |main, cx| {
            let kind = main.session.registry.get("ramps").unwrap();
            main.send(Command::Edit(Edit::Add { kind, position: None }), window, cx);
        }));
        assert_eq!(main.read_with(cx, |main, _| main.session.patch.modules.len()), 1);
        act(cx, inspector, |window, cx| window.dispatch_action(Box::new(Undo), cx));
        assert_eq!(main.read_with(cx, |main, _| main.session.patch.modules.len()), 0);
    }
}
