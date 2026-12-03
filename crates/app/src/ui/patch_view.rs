// SPDX-License-Identifier: GPL-3.0-only

//! The patch board: module panels with previews, knobs and jacks, and the
//! cables between the jacks. Drag from an output jack to an input jack to
//! patch a cable; click a patched input to unplug it. Drag modules from the
//! library onto the board, or by their grip to position them.

mod board;

use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc, sync::Arc};

use board::{Board, Surface};
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    canvas, div, img, point, prelude::*, px, rgb, AnyElement, App, ClickEvent, Context, DispatchPhase, Div, Hsla, MouseButton,
    MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, SharedString, StyleRefinement, Window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{button::{Button, ButtonVariants}, tooltip::Tooltip, ActiveTheme, Selectable, Sizable, Theme};
use vbash_core::{
    def::{Category, Family, ModuleDef, Native, PortKind, Scale, SettingKind, SlotSpec, PROGRAM_ACTIONS},
    patch::{Edit, Module, ModuleId, Patch},
};

use super::{
    controls::{button, dim, heading, sender, Choice, Knob, KnobLearn, Owner, TextField},
    images::PreviewImages,
    output_window::displays,
    palette,
};
use crate::session::{Command, Session};

const JACK: f32 = 22.0;
/// Width of one knob column plus its gap.
const COLUMN: f32 = 88.0;
/// Rack ears and the panel's side padding.
const PANEL_EDGES: f32 = 40.0;
/// The narrowest faceplate: room for the preview.
const MIN_FACE: f32 = 176.0;
const PREVIEW: [f32; 2] = [160.0, 90.0];
const RGB_CABLES: [u32; 3] = [0xff4fd8, 0x39d98a, 0x1ec8ff];
const RGB_JACK: u32 = 0x1ec8ff;
const MONO: u32 = 0xb38cff;
pub(super) const CONTROL: u32 = 0xffd23f;
const AUDIO: u32 = 0xff7a45;

fn columns(def: &ModuleDef) -> usize { def.params.len().clamp(2, 4) }

fn panel_width(def: &ModuleDef) -> Pixels {
    px((columns(def) as f32 * COLUMN).max(MIN_FACE) + PANEL_EDGES)
}

/// Every program has a, b, c and speed: four knob columns.
fn program_width() -> Pixels { px((4.0 * COLUMN).max(MIN_FACE) + PANEL_EDGES) }

/// A module being dragged: a new one from the library, a random program of a family, or one on the board.
#[derive(Clone)]
enum ModuleDrag {
    New(Arc<ModuleDef>),
    Program(Family),
    Existing { id: ModuleId, name: SharedString },
}

impl Render for ModuleDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let name = match self {
            Self::New(def) => SharedString::from(def.name.clone()),
            Self::Program(family) => family.label().into(),
            Self::Existing { name, .. } => name.clone(),
        };
        div().px_3().py_1().rounded_sm().bg(theme.secondary).border_1().border_color(palette::orange(theme))
            .text_sm().text_color(palette::orange(theme)).child(name)
    }
}

/// A cable being patched from an output jack. The live cable is the preview.
#[derive(Clone)]
struct CableDrag { from: (ModuleId, u8) }

impl Render for CableDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement { div() }
}

fn highlight<T>(style: StyleRefinement, _: &T, _: &mut Window, cx: &mut App) -> StyleRefinement {
    style.border_color(cx.theme().ring).bg(cx.theme().accent)
}

/// A rack screw: a ring with a slot.
fn screw(theme: &Theme) -> Div {
    div().size(px(8.)).rounded_full().border_1().border_color(theme.foreground.opacity(0.3)).bg(theme.foreground.opacity(0.1))
        .flex().items_center().justify_center()
        .child(div().w(px(4.)).h(px(1.)).bg(theme.foreground.opacity(0.45)))
}

/// A rack ear with a screw at the top and the bottom.
fn ear(theme: &Theme) -> Div {
    div().w(px(18.)).flex_none().flex().flex_col().justify_between().items_center().py_1p5()
        .bg(theme.foreground.opacity(0.06)).child(screw(theme)).child(screw(theme))
}

/// A faceplate between two ears. `border` marks selection or a drop target.
fn plate(body: impl IntoElement, border: Hsla, theme: &Theme) -> Div {
    div().flex().border_1().border_color(border).rounded_sm().bg(theme.secondary).overflow_hidden()
        .child(ear(theme)).child(div().flex_1().min_w_0().child(body)).child(ear(theme))
}

/// A status lamp.
fn led(color: Hsla) -> Div {
    div().size(px(9.)).flex_none().rounded_full().bg(color).border_1().border_color(color.opacity(0.5))
}

fn kind_color(kind: PortKind) -> Hsla {
    rgb(match kind { PortKind::Mono => MONO, PortKind::Rgb => RGB_JACK, PortKind::Control => CONTROL, PortKind::Audio => AUDIO }).into()
}

/// What the jack colours mean, for under the info panel.
pub(super) fn jack_legend(cx: &App) -> AnyElement {
    let entry = |kind, name: &'static str, what: &'static str| div().flex().items_center().gap_1()
        .child(div().size(px(10.)).rounded_full().border_2().border_color(kind_color(kind)))
        .child(div().text_xs().child(name)).child(dim(what, cx));
    div().flex().flex_wrap().gap_x_3().gap_y_1()
        .child(entry(PortKind::Mono, "mono", "greyscale and CV"))
        .child(entry(PortKind::Rgb, "rgb", "colour video"))
        .child(entry(PortKind::Control, "control", "one value per frame"))
        .child(entry(PortKind::Audio, "audio", "sound"))
        .into_any_element()
}

/// A jack: its module, whether it is an output, and its index.
type JackKey = (ModuleId, bool, u8);

/// Device names for the settings of camera and audio modules.
#[derive(Default)]
pub(super) struct Devices {
    pub cameras: Vec<String>,
    pub audio: Vec<String>,
}

/// A black 160×90 preview with the image fitted inside.
fn preview(image: Option<Arc<gpui_kit::RenderImage>>) -> Div {
    div().w(px(PREVIEW[0])).h(px(PREVIEW[1])).flex_none().mx_auto().bg(rgb(0x000000))
        .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Contain)))
}

/// Live bars, in the preview's place, for a module whose outputs are all control values (Audio, Spectrum, LFO…) or all
/// sound (the Audio Mixer's loudness).
fn meters(def: &ModuleDef, id: ModuleId, images: &PreviewImages, theme: &Theme) -> Div {
    let bars = def.outputs.iter().enumerate().map(|(k, port)| {
        let value = images.control((id, k as u8)).unwrap_or(0.0).clamp(0.0, 1.0);
        div().flex_1().min_w_0().h_full().flex().flex_col().items_center().gap_0p5()
            .child(div().w(px(10.)).flex_1().flex().flex_col().justify_end().rounded_sm().bg(theme.foreground.opacity(0.08))
                .child(div().w_full().h(gpui_kit::relative(value)).rounded_sm().bg(kind_color(port.kind))))
            .child(div().w_full().text_xs().text_center().truncate().text_color(theme.muted_foreground).child(port.name.clone()))
    });
    div().w(px(PREVIEW[0])).h(px(PREVIEW[1])).flex_none().mx_auto().flex().gap_0p5().p_1().rounded_sm().bg(rgb(0x000000))
        .children(bars)
}

fn value_text(spec: SlotSpec<'_>, value: f32) -> String {
    if spec.integer { return format!("{value:.0}"); }
    if spec.max - spec.min >= 10.0 { format!("{value:.1}") } else { format!("{value:.2}") }
}

/// The knobs of one module: one per slot, `None` for choice params.
fn knobs(module: &Module, cx: &mut App) -> Vec<Option<Knob>> {
    let def = &module.def;
    let id = module.id;
    (0..def.slot_count()).map(|slot| {
        let spec = def.slot_spec(slot);
        if !spec.choices.is_empty() { return None; }
        let spec = SlotSpec { choices: &[], ..spec };
        let step = if spec.integer && spec.scale == Scale::Linear { 1.0 / f64::from(spec.max - spec.min) } else { 0.0 };
        let knob = Knob::new(cx, 0.0, 1.0, step, move |unit| value_text(spec, spec.from_unit(unit as f32)),
            move |unit| Command::Edit(Edit::SetParam { module: id, slot: slot as u16, value: spec.from_unit(unit as f32) }));
        Some(if slot >= def.params.len() { knob.compact() } else { knob })
    }).collect()
}

/// What a slot is bound to, for its label: `CC21`, `CC21 rel`, or an OSC address.
pub(super) fn binding_label(patch: &Patch, module: ModuleId, slot: u16) -> Option<String> {
    patch.binding(module, slot).map(|b| if b.relative { format!("CC{} rel", b.cc) } else { format!("CC{}", b.cc) })
        .or_else(|| patch.osc_binding(module, slot).map(|b| b.address.clone()))
}

/// The controls of one module that keep state between frames, rebuilt when its definition changes.
struct Controls {
    id: ModuleId,
    def: Arc<ModuleDef>,
    knobs: Vec<Option<Knob>>,
    /// Text fields for the `Text` and `Lines` settings, by setting key.
    fields: Vec<(String, TextField)>,
}

/// Text fields for a module's text settings.
fn fields<V: Owner>(module: &Module, window: &mut Window, cx: &mut Context<V>) -> Vec<(String, TextField)> {
    let id = module.id;
    module.def.settings.iter().filter_map(|s| {
        let lines = match s.kind {
            SettingKind::Text => false,
            SettingKind::Lines => true,
            _ => return None,
        };
        let value = module.settings.get(&s.key).map_or("", String::as_str);
        let key = s.key.clone();
        let field = TextField::new(lines, value, window, cx, move |this: &mut V, value, window, cx| {
            this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
        });
        Some((s.key.clone(), field))
    }).collect()
}

pub(super) struct PatchView {
    controls: Vec<Controls>,
    surface: Surface,
    /// Jack centres of the current frame, in window coordinates, recorded at prepaint.
    jacks: Rc<RefCell<HashMap<JackKey, Point<Pixels>>>>,
    /// The output a cable is being dragged from, until the mouse button goes up.
    dragging: Rc<Cell<Option<(ModuleId, u8)>>>,
    /// The output jack under the pointer, which the panel previews.
    pointed_output: Rc<Cell<Option<(ModuleId, u8)>>>,
    /// The module kind under the pointer, for the info panel.
    pointed: Rc<RefCell<Option<String>>>,
}

impl PatchView {
    /// `pointed` is shared with the library: the kind the info panel describes.
    pub fn new(pointed: Rc<RefCell<Option<String>>>) -> Self {
        Self { controls: Vec::new(), surface: Surface::default(), jacks: Rc::default(), dragging: Rc::default(),
            pointed_output: Rc::default(), pointed }
    }

    fn sync<V: Owner>(&mut self, session: &Session, window: &mut Window, cx: &mut Context<V>) {
        let modules = &session.patch.modules;
        if self.controls.iter().map(|c| (c.id, &c.def)).eq(modules.iter().map(|m| (m.id, &m.def))) { return; }
        let mut old = std::mem::take(&mut self.controls);
        self.controls = modules.iter().map(|m| match old.iter().position(|c| c.id == m.id && Arc::ptr_eq(&c.def, &m.def)) {
            Some(k) => old.swap_remove(k),
            None => Controls { id: m.id, def: m.def.clone(), knobs: knobs(m, cx), fields: fields(m, window, cx) },
        }).collect();
    }

    pub fn render<V: Owner>(&mut self, session: &Session, images: &PreviewImages, open: &Option<SharedString>, devices: &Devices,
        window: &mut Window, cx: &mut Context<V>) -> AnyElement
    {
        self.sync(session, window, cx);
        self.jacks.borrow_mut().clear();
        let theme = cx.theme().clone();
        let panels = session.patch.modules.iter().zip(&self.controls)
            .map(|(module, controls)| (module.id, module.position,
                self.module(module, controls, session, images, open, devices, &theme, window, cx)))
            .collect::<Vec<_>>();
        let empty = panels.is_empty();
        let surface = self.surface.clone();
        let content = div().relative().flex_none().px_2().pt_2().pb(px(64.))
            .child(Board::new(panels, surface.clone()))
            .when(empty, |content| content.child(div().absolute().top_2().left_2().child(dim("Drag modules here from the library.", cx))))
            .child(self.cables(session, &theme));
        div().id("patch-board").test_support()
            .size_full().min_w_0().overflow_scroll().rounded_md().border_1().border_color(theme.border).bg(theme.foreground.opacity(0.03))
            .child(content)
            .drag_over::<ModuleDrag>(highlight)
            .on_drop(cx.listener(move |this: &mut V, drag: &ModuleDrag, window, cx| {
                let mouse = window.mouse_position();
                match drag {
                    ModuleDrag::New(def) => {
                        let position = Some(surface.new_position(mouse, panel_width(def)));
                        this.send(Command::Edit(Edit::Add { kind: def.clone(), position }), window, cx);
                    }
                    ModuleDrag::Program(family) => {
                        let position = Some(surface.new_position(mouse, program_width()));
                        this.send(Command::AddProgram { family: *family, position }, window, cx);
                    }
                    ModuleDrag::Existing { id, .. } => {
                        for (id, position) in surface.move_panel(*id, mouse).unwrap_or_default() {
                            this.send(Command::Edit(Edit::Arrange(id, position)), window, cx);
                        }
                    }
                }
            }))
            .into_any_element()
    }

    /// One module panel.
    #[allow(clippy::too_many_arguments)]
    fn module<V: Owner>(&self, module: &Module, controls: &Controls, session: &Session, images: &PreviewImages,
        open: &Option<SharedString>, devices: &Devices, theme: &Theme, window: &Window, cx: &mut Context<V>) -> AnyElement
    {
        let (id, def, knobs) = (module.id, &module.def, &controls.knobs);
        let surface = self.surface.clone();
        let grip = div().flex().gap(px(2.)).children((0..2).map(|_| div().flex().flex_col().gap(px(2.))
            .children((0..3).map(|_| div().size(px(3.)).rounded_full().bg(theme.foreground.opacity(0.35))))));
        let title = div().id(SharedString::from(format!("module-{}", id.0))).test_support()
            .flex_1().min_w_0().flex().items_center().gap_2().cursor_grab()
            .child(grip)
            .child(div().min_w_0().truncate().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(palette::orange(theme))
                .child(def.family.map_or_else(|| def.name.clone(), |f| format!("{} · {}", f.label(), def.name))))
            .on_mouse_down(MouseButton::Left, move |event, _, _| surface.grab(id, event.position))
            .on_drag(ModuleDrag::Existing { id, name: def.name.clone().into() }, |drag, _, _, cx| cx.new(|_| drag.clone()));
        let remove = Button::new(SharedString::from(format!("module-remove-{}", id.0))).ghost().xsmall()
            .icon(IconName::Close).tooltip("Remove")
            .on_click(sender(cx, move || Command::Edit(Edit::Remove(id))));
        let programs = def.family.map(|_| {
            let base = def.slot_count();
            let tips = ["Previous program", "Next program", "Random program"];
            div().flex().children((0..PROGRAM_ACTIONS.len()).map(|k| {
                let slot = (base + k) as u16;
                let name = ["prev", "next", "random"][k];
                let button = Button::new(SharedString::from(format!("program-{name}-{}", id.0))).ghost().xsmall();
                let button = match k { 0 => button.icon(IconName::ChevronLeft), 1 => button.icon(IconName::ChevronRight), _ => button.label("?") };
                let tip = match binding_label(&session.patch, id, slot) {
                    Some(label) => format!("{} ({label})", tips[k]),
                    None => tips[k].to_owned(),
                };
                let learning = session.learning;
                button.selected(session.learn == Some((id, slot))).tooltip(tip)
                    .on_click(sender(cx, move || if learning { Command::LearnTarget(id, slot) } else { Command::Program { module: id, action: k } }))
            }))
        });
        let learn_cc = (def.native() == Some(Native::Midi)).then(|| {
            Button::new(SharedString::from(format!("midi-learn-cc-{}", id.0))).ghost().xsmall().label("Learn CC")
                .selected(session.cc_learn == Some(id)).tooltip("Move a control: its CC and channel set this module's")
                .on_click(sender(cx, move || Command::LearnCc(id)))
        });
        // The main Output shows the graded main image; the others show what feeds them.
        let image = if def.native() == Some(Native::Output) {
            if session.patch.outputs().first() == Some(&id) { images.main_preview() }
            else { session.patch.source((id, 0)).and_then(|source| images.get(source)) }
        } else {
            let output = self.pointed_output.get().filter(|(m, _)| *m == id).map_or(0, |(_, k)| k);
            (!def.outputs.is_empty()).then(|| images.get((id, output))).flatten()
        };
        let show_preview = !def.outputs.is_empty() || def.native() == Some(Native::Output);
        // The Output keeps its picture, though its only output (rec) is a control value.
        let metered = def.native() != Some(Native::Output) && def.outputs.first().is_some_and(|first|
            matches!(first.kind, PortKind::Control | PortKind::Audio) && def.outputs.iter().all(|p| p.kind == first.kind));
        let learn = |slot: usize| KnobLearn {
            pick: session.learning.then_some(Command::LearnTarget(id, slot as u16)),
            target: session.learn == Some((id, slot as u16)),
            binding: binding_label(&session.patch, id, slot as u16),
        };
        // Where a control signal on a param's CV jack pushes it, as a knob position, by the engine's rule: the knob
        // plus amount × signal × range. Video on the jack varies across the picture, so it shows none.
        let pushed = |param: usize| -> Option<f64> {
            let k = def.cv_params().position(|(i, _)| i == param)?;
            let source = session.patch.source((id, (def.inputs.len() + k) as u8))?;
            if session.patch.output_kind(source)? != PortKind::Control { return None; }
            let signal = images.control(source)?;
            let p = &def.params[param];
            let amount = def.amount_slot(param).map_or(0.0, |slot| module.values[slot]);
            let value = (module.values[param] + amount * signal * (p.max - p.min)).clamp(p.min, p.max);
            Some(f64::from(def.slot_spec(param).to_unit(value)))
        };
        let dials = def.params.iter().enumerate().map(|(slot, param)| {
            let value = module.values[slot];
            match &knobs[slot] {
                Some(knob) => knob.render(format!("knob-{}-{slot}", id.0), param.label.clone(), param.label.clone(),
                    f64::from(def.slot_spec(slot).to_unit(value)), pushed(slot), learn(slot), window, cx).into_any_element(),
                None => {
                    let current = param.choices.get(value.round() as usize).cloned().unwrap_or_default();
                    let options = param.choices.iter().map(|c| SharedString::from(c.clone())).collect();
                    let choice = Choice::new(format!("choice-{}-{slot}", id.0), current, options)
                        .render(open, cx, move |this: &mut V, k, window, cx| {
                            this.send(Command::Edit(Edit::SetParam { module: id, slot: slot as u16, value: k as f32 }), window, cx);
                        });
                    div().w(px(84.)).flex().flex_col().items_center().gap_0p5()
                        .child(div().text_xs().text_color(theme.muted_foreground).child(param.label.clone()))
                        .child(choice).into_any_element()
                }
            }
        }).collect::<Vec<_>>();
        let inputs = def.input_jacks().enumerate().map(|(j, (name, kind))| {
            // A control value or sound into a jack lights it, like the output it comes from.
            let source = session.patch.source((id, j as u8));
            let glow = source.filter(|s| matches!(session.patch.output_kind(*s), Some(PortKind::Control | PortKind::Audio)))
                .and_then(|s| images.control(s));
            let jack = self.jack((id, false, j as u8), name, kind, source.is_some(), glow, theme, cx);
            let amount = j.checked_sub(def.inputs.len()).and_then(|k| def.cv_params().nth(k)).and_then(|(param, _)| def.amount_slot(param));
            match amount.and_then(|slot| knobs[slot].as_ref().map(|knob| (slot, knob))) {
                Some((slot, knob)) => div().flex().flex_col().items_center()
                    .child(jack)
                    .child(knob.render(format!("knob-{}-{slot}", id.0), "amt", format!("{name} CV amount"),
                        f64::from(def.slot_spec(slot).to_unit(module.values[slot])), None, learn(slot), window, cx))
                    .into_any_element(),
                None => jack,
            }
        }).collect::<Vec<_>>();
        let outputs = def.outputs.iter().enumerate()
            .map(|(k, port)| self.jack((id, true, k as u8), &port.name, port.kind, false, images.control((id, k as u8)), theme, cx))
            .collect::<Vec<_>>();
        let jacks = div().flex().flex_col().gap_1().pt_1()
            .when(!inputs.is_empty(), |jacks| jacks.child(div().flex().flex_wrap().gap_1().children(inputs)))
            .when(!outputs.is_empty(), |jacks| jacks.child(div().flex().flex_wrap().gap_1().children(outputs)));
        // A failed reload of the module's file shows here while the last good version runs.
        let error = session.registry.entries.get(&module.kind).and_then(|e| e.error.clone())
            .or_else(|| session.module_errors.get(&id).cloned());
        let body = div().flex().flex_col().gap_1().px_1().pb_1()
            .child(div().flex().items_center().gap_1().py_1().child(title).children(programs).children(learn_cc).child(remove))
            .when(show_preview, |body| body.child(if metered { meters(def, id, images, theme) } else { preview(image) }))
            .child(div().mx_auto().grid().grid_cols(columns(def) as u16).gap_x_1().gap_y_2().children(dials))
            .child(jacks)
            .children(self.settings(module, &controls.fields, open, devices, cx))
            .children(error.map(|error| div().text_xs().text_color(theme.danger).child(error)));
        let focused = session.learn.is_some_and(|(m, _)| m == id);
        let border = if focused { theme.ring } else { theme.border };
        let pointed = self.pointed.clone();
        let kind = module.kind.clone();
        plate(body, border, theme).w(panel_width(def))
            .id(SharedString::from(format!("module-panel-{}", id.0))).test_support()
            .on_hover(cx.listener(move |_: &mut V, inside: &bool, _, cx| {
                if *inside && pointed.borrow().as_ref() != Some(&kind) {
                    *pointed.borrow_mut() = Some(kind.clone());
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// The string settings, each edited as its kind says.
    fn settings<V: Owner>(&self, module: &Module, fields: &[(String, TextField)], open: &Option<SharedString>, devices: &Devices,
        cx: &mut Context<V>) -> Option<AnyElement>
    {
        let id = module.id;
        let rows = module.def.settings.iter().map(|setting| {
            let key = setting.key.clone();
            let current = module.settings.get(&key).cloned().unwrap_or_default();
            match &setting.kind {
                SettingKind::Camera => {
                    let label = if current.is_empty() { "Default".to_owned() } else { current };
                    let mut options = vec![SharedString::from("Default")];
                    options.extend(devices.cameras.iter().map(|n| SharedString::from(n.clone())));
                    let names = devices.cameras.clone();
                    Choice::new(format!("setting-{}-{key}", id.0), label, options).render(open, cx, move |this: &mut V, k, window, cx| {
                        let value = if k == 0 { String::new() } else { names[k - 1].clone() };
                        this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
                    })
                }
                SettingKind::File { title, extensions } => {
                    let name = std::path::Path::new(&current).file_name().map_or("No file".into(), |n| n.to_string_lossy().into_owned());
                    let (title, extensions) = (title.clone(), extensions.clone());
                    div().flex().items_center().gap_2()
                        .child(button(format!("setting-{}-{key}-open", id.0), "Open…")
                            .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                                this.pick_file(id, key.clone(), title.clone(), extensions.clone(), window, cx);
                            })))
                        .child(div().text_xs().truncate().child(name))
                        .into_any_element()
                }
                SettingKind::Text | SettingKind::Lines => match fields.iter().find(|(k, _)| *k == key) {
                    Some((_, field)) => div().flex().items_center().gap_2()
                        .child(div().flex_none().text_xs().text_color(cx.theme().muted_foreground).child(setting.label.clone()))
                        .child(field.render(format!("setting-{}-{key}", id.0)))
                        .into_any_element(),
                    None => div().into_any_element(),
                },
                SettingKind::Display => {
                    let displays = displays(cx);
                    let label = match displays.iter().find(|d| d.key == current) {
                        Some(display) => display.label.clone(),
                        None if current.is_empty() => "Window".into(),
                        None => "Window (display missing)".into(),
                    };
                    let options = std::iter::once(SharedString::from("Window")).chain(displays.iter().map(|d| d.label.clone())).collect();
                    let keys: Vec<String> = displays.into_iter().map(|d| d.key).collect();
                    Choice::new(format!("setting-{}-{key}", id.0), label, options).render(open, cx, move |this: &mut V, k, window, cx| {
                        let value = k.checked_sub(1).map_or(String::new(), |k| keys[k].clone());
                        this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
                    })
                }
                SettingKind::Font => {
                    let families = vbash_engine::text::font_families();
                    let label = if current.is_empty() { "Sans".to_owned() } else { current };
                    let options = std::iter::once(SharedString::from("Sans")).chain(families.iter().map(|f| SharedString::from(f.clone())))
                        .collect();
                    Choice::new(format!("setting-{}-{key}", id.0), label, options).render(open, cx, move |this: &mut V, k, window, cx| {
                        let value = k.checked_sub(1).map_or(String::new(), |k| families[k].clone());
                        this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
                    })
                }
            }
        }).collect::<Vec<_>>();
        (!rows.is_empty()).then(|| div().flex().flex_col().gap_1().children(rows).into_any_element())
    }

    /// A jack socket with its label. Outputs start cables; inputs take them
    /// and unplug on click.
    /// `glow`, a control value, lights the socket in its colour.
    #[allow(clippy::too_many_arguments)]
    fn jack<V: Owner>(&self, key: JackKey, name: &str, kind: PortKind, patched: bool, glow: Option<f32>, theme: &Theme,
        cx: &mut Context<V>) -> AnyElement
    {
        let (id, output, index) = key;
        let jacks = self.jacks.clone();
        let fill = match glow {
            Some(value) => kind_color(kind).opacity(value.clamp(0.0, 1.0)),
            None if patched => theme.foreground.opacity(0.15),
            None => gpui_kit::transparent_black(),
        };
        let socket = div().size(px(JACK)).flex_none().rounded_full().border_2().border_color(kind_color(kind)).bg(fill)
            .child(canvas(move |bounds, _, _| { jacks.borrow_mut().insert(key, bounds.center()); }, |_, _, _, _| {}).size_full());
        let element_id = format!("jack-{}-{}-{index}", id.0, if output { "out" } else { "in" });
        let jack = div().id(SharedString::from(element_id)).test_support().w(px(48.)).flex().flex_col().items_center().gap_0p5()
            .rounded_sm().border_1().border_color(gpui_kit::transparent_black())
            .child(socket)
            .child(div().w_full().text_xs().text_center().truncate().text_color(theme.muted_foreground).child(name.to_owned()));
        // Labels truncate, so the tooltip names the jack in full: (i) input, (o) output.
        let tip = SharedString::from(match (output, patched) {
            (true, _) => format!("{name} (o)"),
            (false, true) => format!("{name} (i): click to unplug"),
            (false, false) => format!("{name} (i)"),
        });
        let jack = jack.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        if output {
            let dragging = self.dragging.clone();
            let pointed = self.pointed_output.clone();
            jack.cursor_grab()
                .on_hover(cx.listener(move |_: &mut V, inside: &bool, _, cx| {
                    if *inside && pointed.replace(Some((id, index))) != Some((id, index)) { cx.notify(); }
                }))
                .on_mouse_down(MouseButton::Left, move |_, _, _| dragging.set(Some((id, index))))
                .on_drag(CableDrag { from: (id, index) }, |drag, _, _, cx| cx.new(|_| drag.clone()))
                .into_any_element()
        } else {
            jack.cursor_pointer()
                .drag_over::<CableDrag>(highlight)
                .on_drop(cx.listener(move |this: &mut V, drag: &CableDrag, window, cx| {
                    this.send(Command::Edit(Edit::Connect { from: drag.from, to: (id, index) }), window, cx);
                }))
                .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                    if patched { this.send(Command::Edit(Edit::Disconnect((id, index))), window, cx); }
                }))
                .into_any_element()
        }
    }

    /// The cable overlay: one cable into each patched input. It has no
    /// listeners, so the jacks under it take the mouse.
    fn cables(&self, session: &Session, theme: &Theme) -> impl IntoElement {
        let patch = &session.patch;
        let wires = patch.cables.iter().enumerate().map(|(k, c)| {
            let color: Hsla = match patch.output_kind(c.from) {
                Some(PortKind::Rgb) => rgb(RGB_CABLES[k % RGB_CABLES.len()]).into(),
                Some(kind) => kind_color(kind),
                None => theme.foreground,
            };
            ((c.from.0, true, c.from.1), (c.to.0, false, c.to.1), color)
        }).collect::<Vec<(JackKey, JackKey, Hsla)>>();
        let (jacks, dragging) = (self.jacks.clone(), self.dragging.clone());
        let ring = theme.ring;
        canvas(|_, _, _| {}, move |_, _, window, cx| {
            let ends = jacks.borrow();
            for (from, to, color) in &wires {
                if let (Some(&a), Some(&b)) = (ends.get(from), ends.get(to)) { paint_cable(a, b, color.opacity(0.9), window); }
            }
            if let Some(&a) = dragging.get().filter(|_| cx.has_active_drag()).and_then(|(id, out)| ends.get(&(id, true, out))) {
                paint_cable(a, window.mouse_position(), ring, window);
            }
            let dragging = dragging.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Capture { dragging.set(None); }
            });
        }).absolute().inset_0()
    }
}

/// A cable that sags between its jacks, more for longer spans.
fn paint_cable(a: Point<Pixels>, b: Point<Pixels>, color: Hsla, window: &mut Window) {
    let sag = px(40.) + (b.x - a.x).abs() * 0.15;
    let mut path = PathBuilder::stroke(px(3.));
    path.move_to(a);
    path.cubic_bezier_to(b, point(a.x, a.y + sag), point(b.x, b.y + sag));
    if let Ok(path) = path.build() { window.paint_path(path, color); }
}

/// The sidebar of modules, grouped by category. It keeps disclosure state across redraws.
pub(super) struct ModuleLibrary {
    collapsed: Rc<Cell<u16>>,
    /// The module kind under the pointer, for the info panel.
    pointed: Rc<RefCell<Option<String>>>,
}

impl ModuleLibrary {
    pub fn new(pointed: Rc<RefCell<Option<String>>>) -> Self { Self { collapsed: Rc::default(), pointed } }

    pub fn render<V: Owner>(&self, session: &Session, cx: &mut Context<V>) -> AnyElement {
        let entries = &session.registry.entries;
        let groups = Category::ALL.into_iter().filter_map(|category| {
            let members: Vec<_> = entries.iter()
                .filter(|(_, e)| e.def.as_ref().is_some_and(|d| d.category == category && d.family.is_none())).collect();
            (!members.is_empty()).then(|| self.group(category.id(), category.label(), category as u16, &members, cx).into_any_element())
        }).collect::<Vec<_>>();
        let families: Vec<_> = Family::ALL.into_iter().map(|f| (f, session.registry.family(f).len())).filter(|(_, n)| *n > 0).collect();
        let broken: Vec<_> = entries.iter().filter(|(_, e)| e.def.is_none()).collect();
        div().flex().flex_col().gap_2()
            .child(heading("Modules"))
            .child(dim("Drag onto the board, or click to add.", cx))
            .children(groups)
            .when(!families.is_empty(), |list| list.child(self.programs(&families, cx)))
            .when(!broken.is_empty(), |list| list.child(self.group("broken", "Not loaded", 15, &broken, cx)))
            .into_any_element()
    }

    fn group<V: Owner>(&self, id: &str, label: &str, bit: u16, entries: &[(&String, &vbash_engine::registry::Entry)],
        cx: &mut Context<V>) -> impl IntoElement
    {
        let theme = cx.theme().clone();
        let bit = 1 << bit;
        let expanded = self.collapsed.get() & bit == 0;
        let collapsed = self.collapsed.clone();
        let header = Button::new(SharedString::from(format!("module-category-{id}")))
            .ghost().small().w_full().justify_start()
            .icon(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
            .label(label.to_owned())
            .on_click(cx.listener(move |_: &mut V, _, _, cx| {
                collapsed.set(collapsed.get() ^ bit);
                cx.notify();
            }));
        let items = entries.iter().map(|(key, entry)| {
            let name = entry.def.as_ref().map_or((*key).clone(), |d| d.name.clone());
            let broken = entry.error.is_some();
            let lamp = if broken { theme.danger } else { theme.primary };
            let label = div().flex().items_center().gap_2().px_2().py_1p5()
                .child(led(lamp))
                .child(div().truncate().font_weight(gpui_kit::FontWeight::SEMIBOLD).when(broken, |d| d.text_color(theme.danger)).child(name));
            let pointed = self.pointed.clone();
            let kind = (*key).clone();
            let item = plate(label, theme.border, &theme).id(SharedString::from(format!("module-library-{key}"))).test_support()
                .on_hover(cx.listener(move |_: &mut V, inside: &bool, _, cx| {
                    if *inside && pointed.borrow().as_ref() != Some(&kind) {
                        *pointed.borrow_mut() = Some(kind.clone());
                        cx.notify();
                    }
                }));
            match (&entry.def, &entry.error) {
                (_, Some(error)) => {
                    let error = SharedString::from(error.clone());
                    item.tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)).into_any_element()
                }
                (Some(def), None) => {
                    let def = def.clone();
                    let add = def.clone();
                    item.cursor_grab()
                        .on_drag(ModuleDrag::New(def), |drag, _, _, cx| cx.new(|_| drag.clone()))
                        .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                            this.send(Command::Edit(Edit::Add { kind: add.clone(), position: None }), window, cx);
                        }))
                        .into_any_element()
                }
                (None, None) => item.into_any_element(),
            }
        }).collect::<Vec<_>>();
        div().flex().flex_col().gap_1().child(header)
            .when(expanded, |group| group.child(div().flex().flex_col().gap_1().pl_2().children(items)))
    }

    /// One entry per family: dragging or clicking adds a random program of it.
    fn programs<V: Owner>(&self, families: &[(Family, usize)], cx: &mut Context<V>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let bit = 1 << 14;
        let expanded = self.collapsed.get() & bit == 0;
        let collapsed = self.collapsed.clone();
        let header = Button::new("module-category-programs").ghost().small().w_full().justify_start()
            .icon(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
            .label("Programs")
            .on_click(cx.listener(move |_: &mut V, _, _, cx| {
                collapsed.set(collapsed.get() ^ bit);
                cx.notify();
            }));
        let items = families.iter().map(|&(family, count)| {
            let label = div().flex().items_center().gap_2().px_2().py_1p5()
                .child(led(palette::orange(&theme)))
                .child(div().flex_1().truncate().font_weight(gpui_kit::FontWeight::SEMIBOLD).child(family.label()))
                .child(div().text_xs().text_color(theme.muted_foreground).child(count.to_string()));
            let pointed = self.pointed.clone();
            let key = format!("family:{}", family.id());
            plate(label, theme.border, &theme).id(SharedString::from(format!("module-library-family-{}", family.id()))).test_support()
                .on_hover(cx.listener(move |_: &mut V, inside: &bool, _, cx| {
                    if *inside && pointed.borrow().as_ref() != Some(&key) {
                        *pointed.borrow_mut() = Some(key.clone());
                        cx.notify();
                    }
                }))
                .cursor_grab()
                .on_drag(ModuleDrag::Program(family), |drag, _, _, cx| cx.new(|_| drag.clone()))
                .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                    this.send(Command::AddProgram { family, position: None }, window, cx);
                }))
        }).collect::<Vec<_>>();
        div().flex().flex_col().gap_1().child(header)
            .when(expanded, |group| group.child(div().flex().flex_col().gap_1().pl_2().children(items)))
    }
}

/// What a module does and its jacks.
pub(super) fn module_info(def: Option<Arc<ModuleDef>>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let panel = div().id("module-info").max_h(px(320.)).overflow_y_scroll().flex().flex_col().gap_1().p_2().rounded_md()
        .border_1().border_color(theme.border).bg(theme.foreground.opacity(0.04)).text_sm();
    let Some(def) = def else { return panel.child(dim("Point at a module to read what it does.", cx)).into_any_element() };
    let jacks = |ports: Vec<(&str, PortKind)>| {
        if ports.is_empty() { return "—".to_owned(); }
        ports.iter().map(|(name, kind)| format!("{name} ({})", kind.label())).collect::<Vec<_>>().join(", ")
    };
    let inputs = jacks(def.input_jacks().collect());
    let outputs = jacks(def.outputs.iter().map(|p| (p.name.as_str(), p.kind)).collect());
    panel
        .child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(palette::orange(theme)).child(def.name.clone()))
        .child(def.description.clone())
        .child(dim(format!("In: {inputs}"), cx))
        .child(dim(format!("Out: {outputs}"), cx))
        .into_any_element()
}

/// What a program family is, and its programs.
pub(super) fn family_info(family: Family, programs: &[Arc<ModuleDef>], cx: &App) -> AnyElement {
    let theme = cx.theme();
    let names = programs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ");
    div().id("module-info").max_h(px(320.)).overflow_y_scroll().flex().flex_col().gap_1().p_2().rounded_md()
        .border_1().border_color(theme.border).bg(theme.foreground.opacity(0.04)).text_sm()
        .child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(palette::orange(theme)).child(family.label()))
        .child(family.description())
        .child(dim(format!("Programs: {names}"), cx))
        .into_any_element()
}
