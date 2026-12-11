// SPDX-License-Identifier: GPL-3.0-only

//! The patch board: module panels with previews, knobs and jacks, and the
//! cables between the jacks. Drag from an output jack to an input jack to
//! patch a cable; click a patched input to unplug it. Drag modules from the
//! library onto the board, or by their grip to position them.

mod board;
mod rack;

use std::{cell::{Cell, RefCell}, collections::{BTreeMap, HashMap}, rc::Rc, sync::Arc};

use board::Surface;
#[cfg(test)]
pub(super) use board::GAP;
use rack::Rack;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    canvas, div, hsla, img, point, prelude::*, px, rgb, AnyElement, App, ClickEvent, Context, DispatchPhase, Div, Entity, Hsla, MouseButton,
    MouseDownEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, Role, SharedString, Stateful, StyleRefinement, Window,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{button::{Button, ButtonVariants}, switch::Switch, tooltip::Tooltip, ActiveTheme, Disableable, Selectable, Sizable, Theme};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use vbash_core::{
    def::{Category, Family, ModuleDef, Native, PortKind, Scale, SettingDef, SettingKind, SlotSpec, PROGRAM_ACTIONS},
    patch::{Cable, Edit, Module, ModuleId, Patch, MAX_CABLES},
    timeline::{LANES, LOOP_KEY, TIMELINE_KEY},
    warp::WARP_KEY,
};
use vbash_engine::registry::Entry;

use super::{
    clip_pads::{clip_pads, PADS_WIDTH},
    controls::{button, control_cell, dim, panel_label, sender, Choice, Fader, Knob, KnobLearn, Owner, TextField},
    images::PreviewImages,
    media_transport::MediaTransport,
    menus::{DeleteModule, DuplicateModule, FindModule, ResetModule, ToggleCollapsed},
    output_window::displays,
    palette,
    window::{MainWindow, TimelineEditor},
};
use crate::session::{Command, Session};

const JACK: f32 = 22.0;
const JACK_WIDTH: f32 = 66.0;
const JACK_COLUMNS: usize = 7;
const TIMELINE_SIDEBAR_WIDTH: f32 = 228.0;
const TIMELINE_PLAYBACK_JACK_WIDTH: f32 = 36.0;
const TIMELINE_LANE_LABELS: [&str; LANES] = ["Lane 1", "Lane 2", "Lane 3", "Lane 4"];
const TIMELINE_WIDTH: f32 = 510.0;
const DIAL_WIDTH: f32 = 76.0;
const DIAL_DIAMETER: f32 = 30.0;
const CV_DIAL_WIDTH: f32 = 36.0;
const FACE_GAP: f32 = 4.0;
const FACE_PAD: f32 = 6.0;
const CV_PAD: f32 = 3.0;
const CV_WIDTH: f32 = 2.0 * CV_DIAL_WIDTH + 2.0 + 2.0 * CV_PAD;
const SETTINGS_WIDTH: f32 = 140.0;
/// Two 18 px rack ears, the panel border and the body's side padding.
const PANEL_EDGES: f32 = 38.0 + 2.0 * FACE_PAD;
const PREVIEW: [f32; 2] = [112.0, 63.0];
/// The middle of a fader module: the crossfader over a row of the other controls, the CV cards and the outputs.
const MIX_WIDTH: f32 = DIAL_WIDTH + CV_WIDTH + JACK_WIDTH + 2.0 * CV_PAD + 2.0 * FACE_GAP;
const WIRE_PALETTE: [u32; 12] = [
    0xff4ea3, 0x38ddea, 0xffbf3f, 0x887aff, 0x62da6a, 0xff7745,
    0x529bff, 0xd68ffa, 0xb5d950, 0xf5a7bc, 0x24be99, 0xffe385,
];
const RGB_JACK: u32 = 0x1ec8ff;
const MONO: u32 = 0xb38cff;
pub(super) const CONTROL: u32 = 0xffd23f;
const AUDIO: u32 = 0xff7a45;

/// Width of a section with one row of equal cells; zero cells means no section.
const fn bank_width(count: usize, cell: f32) -> f32 {
    if count == 0 { 0.0 } else { count as f32 * (cell + FACE_GAP) - FACE_GAP + 2.0 * FACE_PAD }
}

fn jack_bank_width(count: usize) -> f32 {
    if count == 0 { 0.0 } else { bank_width(count.min(JACK_COLUMNS), JACK_WIDTH).max(58.0) }
}

fn adjacent_width(left: f32, right: f32) -> f32 {
    left + right + if left > 0.0 && right > 0.0 { FACE_GAP } else { 0.0 }
}

fn patch_bay_width(inputs: usize, outputs: usize) -> f32 {
    adjacent_width(jack_bank_width(inputs), jack_bank_width(outputs))
}

fn dial_bank_width(def: &ModuleDef, cv: usize) -> f32 {
    // Two rows fit under the header if there's no CV, no settings, and just
    // one row of signal jacks. Taller combinations put every dial on one row.
    let rows = if cv == 0 && def.settings.is_empty() && def.inputs.len().max(def.outputs.len()) <= JACK_COLUMNS { 2 } else { 1 };
    bank_width((def.params.len() - cv).div_ceil(rows), DIAL_WIDTH)
}

fn settings_width(def: &ModuleDef) -> f32 {
    if panel_settings(def).next().is_some() { SETTINGS_WIDTH } else { 0.0 }
}

fn panel_width(def: &ModuleDef) -> Pixels {
    if def.fader.is_some() { return px(bus_width(def) * 2.0 + MIX_WIDTH + 2.0 * FACE_PAD + 2.0 * FACE_GAP + PANEL_EDGES); }
    if def.native() == Some(Native::Timeline) {
        return px(adjacent_width(TIMELINE_WIDTH, TIMELINE_SIDEBAR_WIDTH) + PANEL_EDGES);
    }
    let cv = def.cv_params().count();
    let dials = dial_bank_width(def, cv);
    let settings = settings_width(def);
    let signal = patch_bay_width(def.inputs.len(), def.outputs.len());
    let top = if cv == 0 { dials.max(settings) } else { adjacent_width(adjacent_width(dials, settings), signal) };
    let face = adjacent_width(visual_width(def), top).max(PREVIEW[0] + 2.0 * FACE_PAD)
        .max(bank_width(cv, CV_WIDTH)).max(signal).max(jack_bank_width(def.inputs.len() + cv));
    px(face + PANEL_EDGES)
}

/// The knob params of a fader module's layer: those named `<anything>_<input>`.
fn layer_params<'a>(def: &'a ModuleDef, input: &'a str) -> impl Iterator<Item = usize> + 'a {
    def.params.iter().enumerate()
        .filter(move |(_, p)| !p.cv && p.name.strip_suffix(input).is_some_and(|rest| rest.ends_with('_')))
        .map(|(slot, _)| slot)
}

/// One bus of a fader module: a row per input, its jack and then its params.
fn bus_width(def: &ModuleDef) -> f32 {
    let params = def.inputs.iter().map(|input| layer_params(def, &input.name).count()).max().unwrap_or(0);
    JACK_WIDTH + params as f32 * (DIAL_WIDTH + FACE_GAP) + 2.0 * FACE_PAD
}

/// Reserve the largest available plate in each family so programs can swap in place.
pub(super) fn program_widths(entries: &BTreeMap<String, Entry>) -> [Option<Pixels>; Family::ALL.len()] {
    let mut widths = [None; Family::ALL.len()];
    for entry in entries.values() {
        let Some(def) = &entry.def else { continue };
        let Some(family) = def.family else { continue };
        let width = panel_width(def);
        let widest = &mut widths[family as usize];
        *widest = Some(widest.map_or(width, |previous: Pixels| previous.max(width)));
    }
    widths
}

/// A module being dragged: a new one from the library, a random program of a family, or one on the board.
#[derive(Clone)]
pub(super) enum ModuleDrag {
    New(Arc<ModuleDef>),
    Program(Family, Pixels),
    Existing { id: ModuleId, name: SharedString, width: Pixels },
}

impl ModuleDrag {
    fn footprint(&self) -> (Option<ModuleId>, Pixels) {
        match self {
            Self::New(def) => (None, panel_width(def)),
            Self::Program(_, width) => (None, *width),
            Self::Existing { id, width, .. } => (Some(*id), *width),
        }
    }
}

impl Render for ModuleDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let name = match self {
            Self::New(def) => SharedString::from(def.name.clone()),
            Self::Program(family, _) => family.label().into(),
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
        .child(ear(theme)).child(div().h_full().flex_1().min_w_0().child(body)).child(ear(theme))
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

#[derive(Clone, Copy, Default)]
pub(super) enum CableMode {
    #[default]
    Full,
    Dim,
    Hidden,
}

impl CableMode {
    pub(super) fn next(self) -> Self {
        match self { Self::Full => Self::Dim, Self::Dim => Self::Hidden, Self::Hidden => Self::Full }
    }

    pub(super) fn label(self) -> &'static str {
        match self { Self::Full => "Wires: Full", Self::Dim => "Wires: 30%", Self::Hidden => "Wires: Off" }
    }

    fn opacity(self) -> f32 {
        match self { Self::Full => 1.0, Self::Dim => 0.3, Self::Hidden => 0.0 }
    }
}

/// Greedy edge coloring. Both endpoints share a mask for incoming and outgoing wires, including self-patches.
fn wire_colors(cables: &[Cable]) -> Vec<(Cable, Hsla)> {
    const WORDS: usize = MAX_CABLES.div_ceil(u64::BITS as usize);
    let mut used = HashMap::<ModuleId, [u64; WORDS]>::new();
    cables.iter().map(|&cable| {
        let (a, b) = (cable.from.0, cable.to.0);
        let a_used = *used.entry(a).or_default();
        let b_used = used.entry(b).or_default();
        let (word, bit) = a_used.iter().zip(b_used.iter()).enumerate().find_map(|(word, (a, b))| {
            let free = !(a | b);
            (free != 0).then(|| (word, free.trailing_zeros() as usize))
        }).expect("each earlier cable uses at most one color");
        b_used[word] |= 1 << bit;
        used.entry(a).or_default()[word] |= 1 << bit;
        let index = word * u64::BITS as usize + bit;
        let color = WIRE_PALETTE.get(index).map_or_else(
            || hsla((index as f32 * 0.618_034).fract(), 0.68, [0.44, 0.59, 0.72][index % 3], 1.0),
            |&hex| rgb(hex).into(),
        );
        (cable, color)
    }).collect()
}

/// Device names for the camera settings.
#[derive(Default)]
pub(super) struct Devices {
    pub cameras: Vec<String>,
}

fn show_monitor(def: &ModuleDef) -> bool {
    !def.outputs.is_empty() || def.native() == Some(Native::Output)
}

fn show_meters(def: &ModuleDef) -> bool {
    // Output keeps its picture even though its only output jack is a gate.
    def.native() != Some(Native::Output) && def.outputs.first().is_some_and(|first|
        matches!(first.kind, PortKind::Control | PortKind::Audio) && def.outputs.iter().all(|port| port.kind == first.kind))
}

/// Reserve the same width whether displays are enabled or not.
fn visual_width(def: &ModuleDef) -> f32 {
    if def.native() == Some(Native::ClipBank) { return PADS_WIDTH + 2.0 * FACE_PAD; }
    if !show_monitor(def) { return 0.0; }
    let width = if show_meters(def) { PREVIEW[0].max(def.outputs.len() as f32 * 24.0 + 8.0) } else { PREVIEW[0] };
    width + 2.0 * FACE_PAD
}

fn face_section(label: &'static str, theme: &Theme) -> Div {
    div().flex().flex_col().gap(px(FACE_GAP)).p(px(FACE_PAD)).rounded_sm().bg(theme.foreground.opacity(0.04))
        .child(div().text_size(px(10.)).line_height(px(14.)).font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(theme.foreground).truncate().child(label))
}

fn jack_bank(width: f32, output: bool, theme: &Theme) -> Div {
    face_section(if output { "OUTPUT" } else { "INPUT" }, theme)
        .w(px(width)).flex_none()
        .when(output, |bank| bank.bg(theme.primary.opacity(0.17)))
}

/// The engine's 160×90 preview fitted into its display window.
fn preview(image: Option<Arc<gpui_kit::RenderImage>>) -> Div {
    div().w(px(PREVIEW[0])).h(px(PREVIEW[1])).flex_none().rounded_sm().overflow_hidden().bg(rgb(0x000000))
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
            .child(div().w_full().text_xs().text_center().truncate().text_color(theme.foreground).child(port.name.clone()))
    });
    div().w_full().h(px(PREVIEW[1])).flex_none().flex().gap_0p5().p_1().rounded_sm().bg(theme.background)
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
        Some(if slot >= def.params.len() || def.params[slot].cv {
            knob.with_size(22.0, CV_DIAL_WIDTH)
        } else {
            knob.with_size(DIAL_DIAMETER, DIAL_WIDTH)
        })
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
    width: Pixels,
    knobs: Vec<Option<Knob>>,
    /// Text fields for the `Text` and `Lines` settings, by setting key.
    fields: Vec<(String, TextField)>,
    timeline: Option<(Entity<TimelineEditor>, MediaTransport)>,
    /// The A/B crossfader of a module with a `fader` param.
    fader: Option<Fader>,
}

/// Timeline and Clip Bank edit their media settings directly on the faceplate.
fn panel_settings(def: &ModuleDef) -> impl Iterator<Item = &SettingDef> {
    let custom = matches!(def.native(), Some(Native::Timeline | Native::ClipBank));
    def.settings.iter().filter(move |_| !custom)
}

/// The crossfader of a module whose header names a `fader` param.
fn fader(module: &Module) -> Option<Fader> {
    let (id, slot) = (module.id, module.def.fader?);
    let def = module.def.clone();
    Some(Fader::new(move |unit| Command::Edit(Edit::SetParam { module: id, slot: slot as u16,
        value: def.slot_spec(slot).from_unit(unit as f32) })))
}

/// Text fields for a module's text settings.
fn fields<V: Owner>(module: &Module, window: &mut Window, cx: &mut Context<V>) -> Vec<(String, TextField)> {
    let id = module.id;
    panel_settings(&module.def).filter_map(|s| {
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
    rack: Rack,
    /// Jack centres of the current frame, in window coordinates, recorded at prepaint.
    jacks: Rc<RefCell<HashMap<JackKey, Point<Pixels>>>>,
    /// The output a cable is being dragged from, until the mouse button goes up.
    dragging: Rc<Cell<Option<(ModuleId, u8)>>>,
    pub(super) cable_mode: CableMode,
    wires: Rc<Vec<(Cable, Hsla)>>,
    /// The output jack under the pointer, which the panel previews.
    pointed_output: Rc<Cell<Option<(ModuleId, u8)>>>,
    /// The module clicked last: the Edit menu, its shortcuts and the inspector act on it.
    selected: Rc<Cell<Option<ModuleId>>>,
    /// Where the board's menu opened, for the module it adds.
    menu_at: Rc<Cell<Point<Pixels>>>,
}

impl PatchView {
    pub fn new() -> Self {
        Self { controls: Vec::new(), rack: Rack::default(), jacks: Rc::default(), dragging: Rc::default(),
            cable_mode: CableMode::default(), wires: Rc::default(),
            pointed_output: Rc::default(), selected: Rc::default(), menu_at: Rc::default() }
    }

    /// The selected module, while it is in the patch.
    pub fn selected(&self, session: &Session) -> Option<ModuleId> {
        self.selected.get().filter(|&id| session.patch.module(id).is_some())
    }

    pub fn select(&self, id: Option<ModuleId>) { self.selected.set(id); }

    /// Forgets the selection and the pointed jack: module IDs of a new document name other modules.
    pub fn reset(&mut self) {
        self.selected.set(None);
        self.pointed_output.set(None);
    }

    fn sync<V: Owner>(&mut self, session: &Session, window: &mut Window, cx: &mut Context<V>, main: &MainWindow) {
        let modules = &session.patch.modules;
        let reusable = self.controls.len() == modules.len()
            && self.controls.iter().zip(modules).all(|(c, m)| c.id == m.id && Arc::ptr_eq(&c.def, &m.def));
        if !reusable { self.rebuild(modules, window, cx, main); }
        for (controls, module) in self.controls.iter().zip(modules) {
            for (key, field) in &controls.fields { field.sync(module.settings.get(key).map_or("", String::as_str), window, cx); }
        }
    }

    fn rebuild<V: Owner>(&mut self, modules: &[Module], window: &mut Window, cx: &mut Context<V>, main: &MainWindow) {
        let mut old = std::mem::take(&mut self.controls);
        self.controls = modules.iter().map(|m| match old.iter().position(|c| c.id == m.id && Arc::ptr_eq(&c.def, &m.def)) {
            Some(k) => old.swap_remove(k),
            None => Controls {
                id: m.id, def: m.def.clone(), width: panel_width(&m.def), knobs: knobs(m, cx), fields: fields(m, window, cx),
                timeline: (m.def.native() == Some(Native::Timeline)).then(|| {
                    let main = main.clone();
                    (cx.new(|cx| TimelineEditor::new_rack(main, cx)), MediaTransport::new(m.id))
                }),
                fader: fader(m),
            },
        }).collect();
    }

    pub fn render<V: Owner>(&mut self, session: &Session, images: &PreviewImages, open: &Option<SharedString>, devices: &Devices,
        window: &mut Window, cx: &mut Context<V>, show_displays: bool, main: &MainWindow) -> AnyElement
    {
        self.sync(session, window, cx, main);
        self.jacks.borrow_mut().clear();
        let cables = &session.patch.cables;
        if self.cable_mode.opacity() > 0.0 && self.wires.iter().map(|(cable, _)| cable).ne(cables) {
            self.wires = Rc::new(wire_colors(cables));
        }
        let theme = cx.theme().clone();
        let families = program_widths(&session.registry.entries);
        let panels = session.patch.modules.iter().zip(&self.controls)
            .map(|(module, controls)| {
                let width = module.def.family.and_then(|family| families[family as usize])
                    .map_or(controls.width, |width| width.max(controls.width));
                (module.id, module.position, width,
                    self.module(module, controls, width, session, images, open, devices, &theme, window, cx, show_displays))
            })
            .collect::<Vec<_>>();
        let rack = self.rack.clone();
        let surface = rack.surface.clone();
        let (selected, menu_at) = (self.selected.clone(), self.menu_at.clone());
        let add_menu = add_menu(session, families, surface.clone(), menu_at.clone(), cx);
        rack.render(window, cx, panels, self.cables(&theme),
            dim("Drag modules here from the library, or right-click to add one.", cx))
            // Before the panels see the press: a press on a panel selects it again, one on the board clears.
            .capture_any_mouse_down(cx.listener(move |_: &mut V, event: &MouseDownEvent, _, cx| {
                menu_at.set(event.position);
                if selected.take().is_some() { cx.notify(); }
            }))
            .on_drop(cx.listener(move |this: &mut V, drag: &ModuleDrag, window, cx| {
                let mouse = window.mouse_position();
                let (_, width) = drag.footprint();
                match drag {
                    ModuleDrag::New(def) => {
                        let position = surface.new_position(mouse, width);
                        if let Some(at) = position { rack.reveal(at, width); }
                        this.send(Command::Edit(Edit::Add { kind: def.clone(), position }), window, cx);
                    }
                    ModuleDrag::Program(family, _) => {
                        let position = surface.new_position(mouse, width);
                        if let Some(at) = position { rack.reveal(at, width); }
                        this.send(Command::AddProgram { family: *family, position }, window, cx);
                    }
                    ModuleDrag::Existing { id, .. } => {
                        for (module, position) in surface.move_panel(*id, mouse).unwrap_or_default() {
                            if module == *id { rack.reveal(position, width); }
                            this.send(Command::Edit(Edit::Arrange(module, position)), window, cx);
                        }
                    }
                }
            }))
            .context_menu(add_menu)
            .into_any_element()
    }

    /// One module panel.
    #[allow(clippy::too_many_arguments)]
    fn module<V: Owner>(&self, module: &Module, controls: &Controls, width: Pixels, session: &Session, images: &PreviewImages,
        open: &Option<SharedString>, devices: &Devices, theme: &Theme, window: &Window, cx: &mut Context<V>, show_displays: bool) -> AnyElement
    {
        let (id, def, knobs) = (module.id, &module.def, &controls.knobs);
        let collapsed = module.collapsed;
        let color = palette::category(def.category);
        let timeline_open = !collapsed && controls.timeline.is_some();
        let surface = self.rack.surface.clone();
        let grip = div().flex().gap(px(2.)).children((0..2).map(|_| div().flex().flex_col().gap(px(2.))
            .children((0..3).map(|_| div().size(px(3.)).rounded_full().bg(theme.foreground.opacity(0.35))))));
        let title = div().id(SharedString::from(format!("module-{}", id.0))).test_support()
            .flex_1().min_w_0().flex().items_center().gap_2().cursor_grab()
            .child(grip)
            .child(div().min_w_0().truncate().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(color)
                .child(def.family.map_or_else(|| def.name.clone(), |f| format!("{} · {}", f.label(), def.name))))
            .on_mouse_down(MouseButton::Left, move |event, _, _| surface.grab(id, event.position))
            .on_drag(ModuleDrag::Existing { id, name: def.name.clone().into(), width }, |drag, _, _, cx| cx.new(|_| drag.clone()));
        let collapse = Button::new(SharedString::from(format!("module-collapse-{}", id.0))).ghost().xsmall()
            .icon(if collapsed { IconName::ChevronDown } else { IconName::ChevronUp })
            .tooltip(if collapsed { "Expand" } else { "Collapse to patch points" })
            .on_click(sender(cx, move || Command::Edit(Edit::Collapse(id, !collapsed))));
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
        let learn = |slot: usize| KnobLearn {
            pick: session.learning.then_some(Command::LearnTarget(id, slot as u16)),
            target: session.learn == Some((id, slot as u16)),
            binding: binding_label(&session.patch, id, slot as u16),
        };
        let dial = |slot: usize, compact: bool, pushed, cx: &mut Context<V>| {
            let param = &def.params[slot];
            let value = module.values[slot];
            match &knobs[slot] {
                Some(knob) => {
                    let label = if compact { "Base".into() } else { SharedString::from(param.label.clone()) };
                    knob.render(format!("knob-{}-{slot}", id.0), label, param.label.clone(),
                        f64::from(def.slot_spec(slot).to_unit(value)), pushed, learn(slot), window, cx).into_any_element()
                }
                None => {
                    let key = SharedString::from(format!("choice-{}-{slot}", id.0));
                    let pick = move |this: &mut V, k: usize, window: &mut Window, cx: &mut Context<V>| {
                        this.send(Command::Edit(Edit::SetParam { module: id, slot: slot as u16, value: k as f32 }), window, cx);
                    };
                    let choice = match param.choices.as_slice() {
                        [a, b] if a.eq_ignore_ascii_case("off") && b.eq_ignore_ascii_case("on") => Some(1),
                        [a, b] if a.eq_ignore_ascii_case("on") && b.eq_ignore_ascii_case("off") => Some(0),
                        _ => None,
                    };
                    let control = if let Some(on) = choice {
                        let checked = value.round() as usize == on;
                        div().id(key).test_support()
                            .child(Switch::new("toggle").xsmall().checked(checked)
                                .accessibility_label(param.label.clone())
                                .tooltip(format!("{}: {}", param.label, if checked { "On" } else { "Off" }))
                                .on_change(cx.listener(move |this: &mut V, checked: &bool, window, cx| {
                                    pick(this, if *checked { on } else { 1 - on }, window, cx);
                                }))).into_any_element()
                    } else {
                        let current = param.choices.get(value.round() as usize).cloned().unwrap_or_default();
                        Choice::lazy(key, current, open, || param.choices.iter().map(|c| SharedString::from(c.clone())).collect())
                            .render(open, cx, pick)
                    };
                    control_cell(DIAL_WIDTH, DIAL_DIAMETER + 6.0, param.label.clone(), control, cx).into_any_element()
                }
            }
        };
        // A control value or sound into a jack lights it, like the output it comes from.
        let incoming = |j: u8| {
            let source = session.patch.source((id, j));
            let kind = source.and_then(|s| session.patch.output_kind(s));
            let glow = source.filter(|_| matches!(kind, Some(PortKind::Control | PortKind::Audio)))
                .and_then(|s| images.control(s));
            (source.is_some(), kind, glow)
        };
        let cv_count = def.cv_params().count();
        let inputs = if collapsed { def.inputs.len() + cv_count } else { def.inputs.len() };
        // Open Timeline and fader panels organize their own jacks; folded panels use the standard banks.
        let have_jacks = (inputs > 0 || !def.outputs.is_empty()) && (collapsed || (def.fader.is_none() && !timeline_open));
        let input_jack = |j: u8, caption: &str, kind, group: Option<&str>, width, cx: &mut Context<V>| {
            let (patched, _, glow) = incoming(j);
            self.jack((id, false, j), caption, group, width, kind, patched, glow, theme, cx)
        };
        let output_jack = |j: u8, caption: &str, kind, group: Option<&str>, width, cx: &mut Context<V>| {
            self.jack((id, true, j), caption, group, width, kind, false, images.control((id, j)), theme, cx)
        };
        let input_jacks = (have_jacks && inputs > 0).then(|| jack_bank(jack_bank_width(inputs), false, theme)
            .child(div().flex().flex_wrap().gap(px(FACE_GAP)).children(def.input_jacks().take(inputs).enumerate().map(|(j, (name, kind))|
                input_jack(j as u8, name, kind, None, JACK_WIDTH, cx)))));
        let output_jacks = (have_jacks && !def.outputs.is_empty()).then(|| jack_bank(jack_bank_width(def.outputs.len()), true, theme)
            .child(div().flex().flex_wrap().gap(px(FACE_GAP)).children(def.outputs.iter().enumerate().map(|(j, port)|
                output_jack(j as u8, &port.name, port.kind, None, JACK_WIDTH, cx)))));
        let patch_bay = |input, output| have_jacks.then(|| div().flex_none().flex().self_start().items_start().gap(px(FACE_GAP))
            .when(collapsed, |bay| bay.w_full().flex_wrap()).children(input).children(output));
        // A failed reload of the module's file shows here while the last good version runs.
        let error = session.registry.entries.get(&module.kind).and_then(|e| e.error.clone())
            .or_else(|| session.module_errors.get(&id).cloned());
        let expand = timeline_open.then(|| button(format!("timeline-edit-{}", id.0), "Expand").xsmall()
            .tooltip("Open the full Timeline editor")
            .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| this.edit_timeline(id, window, cx))));
        let header = div().flex_none().flex().items_center().gap_1().py_1()
            .child(title).children(programs).children(learn_cc).children(expand).child(collapse).child(remove);
        let body = div().flex().flex_col().gap(px(FACE_GAP)).px(px(FACE_PAD)).pb(px(FACE_PAD))
            .when(timeline_open, |body| body.flex_1().min_h_0()).child(header);
        let error = error.map(|error| {
            let error = SharedString::from(error);
            div().id("module-error").min_w_0().text_xs().line_height(px(13.)).text_color(theme.danger).truncate()
                .child(error.clone()).tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx))
        });
        let content_id = SharedString::from(format!("module-content-{}", id.0));
        // Folded panels keep every socket, in jack order, so their cables still land.
        let body = if collapsed {
            if let Some((editor, _)) = &controls.timeline {
                editor.update(cx, |editor, cx| editor.cancel_pointer(cx));
            }
            body.children(patch_bay(input_jacks, output_jacks)).children(error.map(|error| div().id(content_id).child(error)))
        } else {
            let display = (show_displays && show_monitor(def)).then(|| {
                let display = if show_meters(def) {
                    meters(def, id, images, theme)
                } else {
                    let image = if def.native() == Some(Native::Output) {
                        // The main Output shows the graded image; the others show what feeds them.
                        if session.patch.outputs().first() == Some(&id) { images.main_preview() }
                        else { session.patch.source((id, 0)).and_then(|source| images.get(source)) }
                    } else {
                        let output = self.pointed_output.get().filter(|(m, _)| *m == id).map_or(0, |(_, k)| k);
                        images.get((id, output))
                    };
                    preview(image)
                };
                display.id(SharedString::from(format!("module-display-{}", id.0))).test_support()
            });
            let pads = (def.native() == Some(Native::ClipBank)).then(|| clip_pads(module, session, cx));
            let fader = controls.fader.as_ref().zip(def.fader).map(|(fader, slot)| {
                let (param, spec) = (&def.params[slot], def.slot_spec(slot));
                // A control signal on the fader's CV jack moves it, as on the CV card's dial.
                let pushed = def.cv_params().position(|(k, _)| k == slot).zip(def.amount_slot(slot)).and_then(|(cv, amount)| {
                    let (_, source_kind, glow) = incoming((def.inputs.len() + cv) as u8);
                    let signal = glow.filter(|_| source_kind == Some(PortKind::Control))?;
                    let value = (module.values[slot] + module.values[amount] * signal * (param.max - param.min)).clamp(param.min, param.max);
                    Some(f64::from(spec.to_unit(value)))
                });
                fader.render(format!("fader-{}", id.0), f64::from(spec.to_unit(module.values[slot])), pushed, learn(slot), MIX_WIDTH, cx)
            });
            // One CV card: the param's base dial and CV amount over its jack.
            let cv_card = |cv: usize, cx: &mut Context<V>| {
                let (slot, param) = def.cv_params().nth(cv).expect("a CV param");
                let j = def.inputs.len() + cv;
                let (name, kind) = def.input_jack(j).expect("a CV jack");
                let (patched, source_kind, glow) = incoming(j as u8);
                let amount = def.params.len() + cv;
                // A scalar CV moves the dial; a video signal varies across the image.
                let pushed = glow.filter(|_| source_kind == Some(PortKind::Control)).map(|signal| {
                    let value = (module.values[slot] + module.values[amount] * signal * (param.max - param.min))
                        .clamp(param.min, param.max);
                    f64::from(def.slot_spec(slot).to_unit(value))
                });
                let base = dial(slot, true, pushed, cx);
                let jack = self.jack((id, false, j as u8), &param.label, None, CV_WIDTH - 2.0 * CV_PAD, kind, patched, glow, theme, cx);
                let amount_dial = knobs[amount].as_ref().expect("CV amounts are dials")
                    .render(format!("knob-{}-{amount}", id.0), "Amt", format!("{name} CV amount"),
                        f64::from(def.slot_spec(amount).to_unit(module.values[amount])), None, learn(amount), window, cx);
                div().w(px(CV_WIDTH)).flex_none().flex().flex_col().items_center().gap(px(FACE_GAP))
                    .p(px(CV_PAD)).rounded_sm().bg(theme.foreground.opacity(0.06))
                    .child(div().flex().items_start().gap(px(2.)).child(base).child(amount_dial))
                    .child(jack)
            };
            let content = div().id(content_id).flex().flex_col().gap(px(FACE_GAP));
            let content = content.when(timeline_open, |content| content.flex_1().min_h_0());
            let content = if def.fader.is_some() {
                // Inputs alternate between bus A on the left and bus B on the right; each row is a layer: its jack, then
                // the params named after it. The crossfader and everything else sit between the buses.
                let bus = |side: usize, cx: &mut Context<V>| {
                    let (title, accent) = if side == 0 { ("BUS A", palette::pink()) } else { ("BUS B", palette::cyan()) };
                    let rows = def.inputs.iter().enumerate().skip(side).step_by(2).map(|(j, port)| {
                        let (patched, _, glow) = incoming(j as u8);
                        let jack = self.jack((id, false, j as u8), &port.name, None, JACK_WIDTH, port.kind, patched, glow, theme, cx);
                        let dials: Vec<_> = layer_params(def, &port.name).map(|slot| dial(slot, false, None, cx)).collect();
                        // Cells top-aligned like the CONTROLS bank; the socket drops to the dials' centre line.
                        div().flex().items_start().gap(px(FACE_GAP))
                            .child(div().pt(px(22.0 + (DIAL_DIAMETER + 6.0 - JACK) / 2.0)).child(jack)).children(dials)
                    }).collect::<Vec<_>>();
                    div().w(px(bus_width(def))).flex_none().flex().flex_col().gap(px(FACE_GAP)).p(px(FACE_PAD)).rounded_sm()
                        .bg(accent.opacity(0.07)).border_t_2().border_color(accent)
                        .child(div().text_size(px(10.)).line_height(px(14.)).font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(accent).child(title))
                        .children(rows)
                };
                let layered = |slot: usize| def.inputs.iter().any(|input| layer_params(def, &input.name).any(|s| s == slot));
                let rest: Vec<_> = def.params.iter().enumerate().filter(|(slot, p)| !p.cv && !layered(*slot))
                    .map(|(slot, _)| dial(slot, false, None, cx)).collect();
                let cards: Vec<_> = (0..cv_count).map(|cv| cv_card(cv, cx)).collect();
                let outputs: Vec<_> = def.outputs.iter().enumerate().map(|(j, port)|
                    self.jack((id, true, j as u8), &port.name, None, JACK_WIDTH, port.kind, false, images.control((id, j as u8)), theme, cx)).collect();
                let mix = div().w(px(MIX_WIDTH + 2.0 * FACE_PAD)).flex_none().flex().flex_col().items_center().gap(px(FACE_GAP))
                    .p(px(FACE_PAD)).rounded_sm().bg(theme.foreground.opacity(0.04))
                    .children(display).children(fader)
                    .child(div().flex().items_start().gap(px(FACE_GAP)).children(rest).children(cards)
                        .child(div().flex_none().p(px(CV_PAD)).rounded_sm().bg(theme.primary.opacity(0.17)).children(outputs)));
                let (a, b) = (bus(0, cx), bus(1, cx));
                content.child(div().flex().items_start().gap(px(FACE_GAP)).child(a).child(mix).child(b))
            } else if let Some((editor, transport)) = &controls.timeline {
                let state = images.media(id);
                // The parent already has the session; never borrow it again through MainWindow while rendering.
                editor.update(cx, |editor, cx| editor.set_snapshot(Some(id), module.setting(TIMELINE_KEY),
                    session.patch.bpm, state, session.asset_dir(), session.format.fps, cx));

                let dials = div().flex().items_start().gap(px(FACE_GAP)).children(
                    def.params.iter().enumerate().map(|(slot, _)| dial(slot, false, None, cx)));
                let tools = div().flex_none().flex().items_center().gap_3().px(px(FACE_PAD))
                    .rounded_sm().bg(theme.foreground.opacity(0.04))
                    .child(dials).child(transport.render(state, !module.setting(LOOP_KEY).is_empty(), cx));
                let lanes = div().w(px(TIMELINE_WIDTH)).min_h_0().flex_none().flex().flex_col().gap(px(FACE_GAP))
                    .child(editor.clone()).child(tools);
                let playback_inputs = def.inputs.len() - LANES;
                let playback_outputs = def.outputs.len() - LANES;
                let w = TIMELINE_PLAYBACK_JACK_WIDTH;
                let global_inputs = jack_bank(bank_width(playback_inputs, w), false, theme)
                    .child(div().flex().gap(px(FACE_GAP)).children(def.inputs[..playback_inputs].iter().enumerate().map(|(j, port)|
                        input_jack(j as u8, &port.name, port.kind, Some("Timeline"), w, cx))));
                let global_outputs = jack_bank(bank_width(playback_outputs, w), true, theme)
                    .child(div().flex().gap(px(FACE_GAP)).children(def.outputs[..playback_outputs].iter().enumerate().map(|(j, port)|
                        output_jack(j as u8, &port.name, port.kind, Some("Timeline"), w, cx))));
                let lane_width = (TIMELINE_SIDEBAR_WIDTH + FACE_GAP) / LANES as f32 - FACE_GAP;
                let lane_patches = div().flex().gap(px(FACE_GAP)).children(TIMELINE_LANE_LABELS.into_iter().enumerate().map(|(lane, label)| {
                    let input = playback_inputs + lane;
                    let output = playback_outputs + lane;
                    let control = input_jack(input as u8, "Control", def.inputs[input].kind, Some(label), lane_width, cx);
                    let status = output_jack(output as u8, "Status", def.outputs[output].kind, Some(label), lane_width, cx);
                    div().w(px(lane_width)).flex_none().flex().flex_col().items_center().gap(px(2.)).py(px(FACE_GAP))
                        .rounded_sm().bg(theme.foreground.opacity(0.04))
                        .child(panel_label(label, theme.foreground).h(px(14.)).font_weight(gpui_kit::FontWeight::SEMIBOLD))
                        .child(control)
                        .child(div().rounded_sm().bg(theme.primary.opacity(0.17)).child(status))
                }));
                // Putting the optional preview below the patch points keeps the canvas and sockets stationary.
                let sidebar = div().w(px(TIMELINE_SIDEBAR_WIDTH)).flex_none().flex().flex_col().gap(px(FACE_GAP))
                    .child(div().flex().justify_between().child(global_inputs).child(global_outputs))
                    .child(lane_patches)
                    .children(display.map(|preview| preview.self_center()));
                content.child(div().flex_1().min_h_0().flex().gap(px(FACE_GAP)).child(lanes).child(sidebar))
            } else {
                let dial_width = dial_bank_width(def, cv_count);
                let dials = (dial_width > 0.0).then(|| face_section("CONTROLS", theme).w(px(dial_width)).flex_none()
                    .child(div().flex().flex_wrap().items_start().gap(px(FACE_GAP)).children(
                        def.params.iter().enumerate().filter(|(_, param)| !param.cv).map(|(slot, _)| dial(slot, false, None, cx)))));
                let top = div().flex().items_start().gap(px(FACE_GAP));
                let jacks = patch_bay(input_jacks, output_jacks);
                let visual = (display.is_some() || pads.is_some()).then(|| {
                    div().w(px(visual_width(def))).flex_none().flex().flex_col().items_center().gap(px(FACE_GAP))
                        .p(px(FACE_PAD)).rounded_sm().bg(theme.foreground.opacity(0.04)).children(display).children(pads)
                });
                let settings = self.settings(module, &controls.fields, open, devices, session.warp_edit == Some(id), cx)
                    .map(|settings| face_section("SETTINGS", theme).w(px(settings_width(def))).flex_none().child(settings));
                if cv_count == 0 {
                    let details = (dials.is_some() || settings.is_some()).then(|| {
                        div().flex_none().flex().flex_col().gap(px(FACE_GAP)).children(dials).children(settings)
                    });
                    content.when(visual.is_some() || details.is_some(), |content| content.child(top.children(visual).children(details)))
                        .children(jacks)
                } else {
                    let top = top.children(visual).children(dials).children(settings).children(jacks);
                    let cards: Vec<_> = (0..cv_count).map(|cv| cv_card(cv, cx)).collect();
                    let modulation = face_section("CV INPUT", theme).w(px(bank_width(cv_count, CV_WIDTH))).self_start()
                        .child(div().flex().gap(px(FACE_GAP)).children(cards));
                    content.child(top).child(modulation)
                }
            };
            body.child(content.children(error))
        };
        let focused = session.learn.is_some_and(|(m, _)| m == id);
        let border = if focused { theme.ring } else if self.selected.get() == Some(id) { theme.primary } else { theme.border };
        let stripe = div().h(px(3.)).flex_none().bg(color);
        let selected = self.selected.clone();
        plate(div().h_full().flex().flex_col().child(stripe).child(body), border, theme).w(width).h(board::PANEL_HEIGHT)
            .id(SharedString::from(format!("module-panel-{}", id.0))).test_support()
            // After the board's capture cleared the selection.
            .capture_any_mouse_down(cx.listener(move |_: &mut V, _: &MouseDownEvent, _, cx| {
                selected.set(Some(id));
                cx.notify();
            }))
            .context_menu(move |menu, _, _| menu
                .menu("Duplicate", Box::new(DuplicateModule))
                .menu("Reset Knobs", Box::new(ResetModule))
                .menu(if collapsed { "Expand" } else { "Collapse" }, Box::new(ToggleCollapsed))
                .separator()
                .menu("Delete", Box::new(DeleteModule)))
            .into_any_element()
    }

    /// The string settings, each edited as its kind says. `warp_editing`: the output window shows this Output's corners.
    #[allow(clippy::too_many_arguments)]
    fn settings<V: Owner>(&self, module: &Module, fields: &[(String, TextField)], open: &Option<SharedString>, devices: &Devices,
        warp_editing: bool, cx: &mut Context<V>) -> Option<AnyElement>
    {
        let id = module.id;
        let rows = panel_settings(&module.def).map(|setting| {
            let key = setting.key.clone();
            let current = module.settings.get(&key).cloned().unwrap_or_default();
            match &setting.kind {
                SettingKind::Camera => {
                    let label = if current.is_empty() { "Default".to_owned() } else { current };
                    let names = devices.cameras.clone();
                    Choice::lazy(format!("setting-{}-{key}", id.0), label, open, || std::iter::once(SharedString::from("Default"))
                        .chain(devices.cameras.iter().map(|n| SharedString::from(n.clone()))).collect())
                        .render(open, cx, move |this: &mut V, k, window, cx| {
                        let value = if k == 0 { String::new() } else { names[k - 1].clone() };
                        this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
                    })
                }
                SettingKind::File { title, extensions } => {
                    let name = std::path::Path::new(&current).file_name().map_or("No file".into(), |n| n.to_string_lossy().into_owned());
                    let (title, extensions) = (title.clone(), extensions.clone());
                    div().flex().items_center().gap(px(FACE_GAP))
                        .child(button(format!("setting-{}-{key}-open", id.0), "Open…").primary().outline().flex_none()
                            .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                                this.pick_file(id, key.clone(), title.clone(), extensions.clone(), window, cx);
                            })))
                        .child(div().min_w_0().text_xs().truncate().child(name))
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
                    let choice = Choice::lazy(format!("setting-{}-{key}", id.0), label, open, || std::iter::once(SharedString::from("Window"))
                        .chain(displays.iter().map(|d| d.label.clone())).collect());
                    let keys: Vec<String> = displays.into_iter().map(|d| d.key).collect();
                    choice.render(open, cx, move |this: &mut V, k, window, cx| {
                        let value = k.checked_sub(1).map_or(String::new(), |k| keys[k].clone());
                        this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
                    })
                }
                SettingKind::Font => {
                    let families = vbash_engine::text::font_families();
                    let label = if current.is_empty() { "Sans".to_owned() } else { current };
                    Choice::lazy(format!("setting-{}-{key}", id.0), label, open, || std::iter::once(SharedString::from("Sans"))
                        .chain(families.iter().map(|f| SharedString::from(f.clone()))).collect())
                        .render(open, cx, move |this: &mut V, k, window, cx| {
                        let value = k.checked_sub(1).map_or(String::new(), |k| families[k].clone());
                        this.send(Command::Edit(Edit::SetSetting { module: id, key: key.clone(), value }), window, cx);
                    })
                }
                SettingKind::Warp => {
                    let tip = if warp_editing { "Stop editing the projection corners" }
                        else { "Drag the image's corners in the output window, for projection mapping" };
                    div().flex().items_center().gap(px(FACE_GAP))
                        .child(div().flex_1().min_w_0().text_xs().text_color(cx.theme().muted_foreground).child(setting.label.clone()))
                        .child(button(format!("setting-{}-warp-edit", id.0), "Edit").xsmall().selected(warp_editing).tooltip(tip)
                            .on_click(sender(cx, move || Command::EditWarp(id))))
                        .child(button(format!("setting-{}-warp-reset", id.0), "Reset").xsmall().disabled(current.is_empty())
                            .tooltip("Put the corners back at the window's corners")
                            .on_click(sender(cx, move || Command::Edit(Edit::SetSetting { module: id, key: WARP_KEY.into(), value: String::new() }))))
                        .into_any_element()
                }
                SettingKind::Timeline => unreachable!("Timeline settings are rendered on the faceplate"),
            }
        }).collect::<Vec<_>>();
        (!rows.is_empty()).then(|| div().flex().flex_col().gap_1().children(rows).into_any_element())
    }

    /// A jack socket with its label. Outputs start cables; inputs take them
    /// and unplug on click.
    /// `glow`, a control value, lights the socket in its colour.
    #[allow(clippy::too_many_arguments)]
    fn jack<V: Owner>(&self, key: JackKey, caption: &str, group: Option<&str>, width: f32, kind: PortKind, patched: bool,
        glow: Option<f32>, theme: &Theme, cx: &mut Context<V>) -> AnyElement
    {
        let (id, output, index) = key;
        let jacks = self.jacks.clone();
        let fill = match glow {
            Some(value) => kind_color(kind).opacity(value.clamp(0.0, 1.0)),
            None if patched => theme.foreground.opacity(0.15),
            None => gpui_kit::transparent_black(),
        };
        let socket = div().id("socket").test_support().size(px(JACK)).flex_none().rounded_full().border_2().border_color(kind_color(kind)).bg(fill)
            .child(canvas(move |bounds, _, _| { jacks.borrow_mut().insert(key, bounds.center()); }, |_, _, _, _| {}).size_full());
        let element_id = format!("jack-{}-{}-{index}", id.0, if output { "out" } else { "in" });
        let label = panel_label(caption.replace('_', " "), if output { theme.foreground } else { theme.muted_foreground });
        let jack = div().id(SharedString::from(element_id)).test_support().w(px(width)).flex_none()
            .flex().flex_col().items_center().gap(px(2.)).rounded_sm().border_1().border_color(gpui_kit::transparent_black())
            .child(socket).child(label);
        let (prefix, space) = group.map_or(("", ""), |group| (group, " "));
        let direction = if output { "output" } else { "input" };
        let action = if !output && patched { ": click to unplug" } else { "" };
        let tip = SharedString::from(format!("{prefix}{space}{caption} ({direction}){action}"));
        let jack = jack.when(group.is_some(), |jack| jack.role(Role::Group).aria_label(tip.clone()))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        if output {
            let dragging = self.dragging.clone();
            let pointed = self.pointed_output.clone();
            jack.cursor_grab()
                .on_hover(cx.listener(move |_: &mut V, inside: &bool, _, cx| {
                    if *inside {
                        if pointed.replace(Some((id, index))) != Some((id, index)) { cx.notify(); }
                    } else if pointed.get() == Some((id, index)) {
                        pointed.set(None);
                        cx.notify();
                    }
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
    fn cables(&self, theme: &Theme) -> impl IntoElement {
        let opacity = self.cable_mode.opacity();
        let wires = (opacity > 0.0).then(|| self.wires.clone());
        let (jacks, dragging) = (self.jacks.clone(), self.dragging.clone());
        let ring = theme.ring;
        canvas(|_, _, _| {}, move |_, _, window, cx| {
            let ends = jacks.borrow();
            if let Some(wires) = &wires {
                for (wire, color) in wires.iter() {
                    let from = (wire.from.0, true, wire.from.1);
                    let to = (wire.to.0, false, wire.to.1);
                    if let (Some(&a), Some(&b)) = (ends.get(&from), ends.get(&to)) {
                        paint_cable(a, b, color.opacity(opacity), window);
                    }
                }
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

/// The board's right-click menu: every module by category, added where the menu opened.
fn add_menu<V: Owner>(session: &Session, families: [Option<Pixels>; Family::ALL.len()], surface: Surface, at: Rc<Cell<Point<Pixels>>>, cx: &Context<V>)
    -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static
{
    let view = cx.entity().downgrade();
    let groups: Vec<(&'static str, Vec<Arc<ModuleDef>>)> = Category::ALL.into_iter().map(|category| {
        let defs = session.registry.entries.values()
            .filter(|e| e.error.is_none())
            .filter_map(|e| e.def.clone().filter(|d| d.category == category && d.family.is_none()))
            .collect::<Vec<_>>();
        (category.label(), defs)
    }).filter(|(_, defs)| !defs.is_empty()).collect();
    move |menu, window, cx| {
        let mut menu = menu.menu("Find Module…", Box::new(FindModule)).separator();
        for (label, defs) in &groups {
            let (defs, view, surface, at) = (defs.clone(), view.clone(), surface.clone(), at.clone());
            menu = menu.submenu(*label, window, cx, move |mut menu, _, _| {
                for def in &defs {
                    let (def, view, surface, at) = (def.clone(), view.clone(), surface.clone(), at.clone());
                    menu = menu.item(PopupMenuItem::new(def.name.clone()).on_click(move |_, window, cx| {
                        let position = surface.new_position(at.get(), panel_width(&def));
                        let cmd = Command::Edit(Edit::Add { kind: def.clone(), position });
                        let _ = view.update(cx, |this, cx| this.send(cmd, window, cx));
                    }));
                }
                menu
            });
        }
        if families.iter().any(Option::is_some) {
            let (view, surface, at) = (view.clone(), surface.clone(), at.clone());
            menu = menu.submenu("Programs", window, cx, move |mut menu, _, _| {
                for (family, width) in Family::ALL.into_iter().zip(families).filter_map(|(family, width)| Some((family, width?))) {
                    let (view, surface, at) = (view.clone(), surface.clone(), at.clone());
                    menu = menu.item(PopupMenuItem::new(family.label()).on_click(move |_, window, cx| {
                        let position = surface.new_position(at.get(), width);
                        let _ = view.update(cx, |this, cx| this.send(Command::AddProgram { family, position }, window, cx));
                    }));
                }
                menu
            });
        }
        menu
    }
}

/// The inspector's frame.
pub(super) fn info_panel(cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    div().id("module-info").max_h(px(360.)).overflow_y_scroll().flex().flex_col().gap_1().p_2().rounded_md()
        .border_1().border_color(theme.border).bg(theme.foreground.opacity(0.04)).text_sm()
}

/// What a module does and its jacks.
pub(super) fn describe(panel: Stateful<Div>, def: &ModuleDef, cx: &App) -> Stateful<Div> {
    let jacks = |ports: Vec<(&str, PortKind)>| {
        if ports.is_empty() { return "—".to_owned(); }
        ports.iter().map(|(name, kind)| format!("{name} ({})", kind.label())).collect::<Vec<_>>().join(", ")
    };
    let inputs = jacks(def.input_jacks().collect());
    let outputs = jacks(def.outputs.iter().map(|p| (p.name.as_str(), p.kind)).collect());
    panel
        .child(div().flex().items_center().gap_2()
            .child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).text_color(palette::category(def.category)).child(def.name.clone()))
            .child(dim(def.category.label(), cx)))
        .child(def.description.clone())
        .child(dim(format!("In: {inputs}"), cx))
        .child(dim(format!("Out: {outputs}"), cx))
}

/// The inspector for a library entry, or a hint when there is nothing to show.
pub(super) fn module_info(def: Option<Arc<ModuleDef>>, cx: &App) -> AnyElement {
    match def {
        Some(def) => describe(info_panel(cx), &def, cx).into_any_element(),
        None => info_panel(cx).child(dim("Click a module on the board to inspect it, or point at one in the library.", cx))
            .into_any_element(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cable_colors_stay_distinct_at_both_ends_even_after_palette_wrap() {
        let center = ModuleId(1);
        let mut cables = Vec::from([Cable { from: (center, 0), to: (center, 0) }]);
        for k in 1..MAX_CABLES {
            let other = ModuleId(2 + (k / 8) as u32);
            let slot = (k % 8) as u8;
            let (from, to) = if k % 2 == 0 { ((center, 1), (other, slot)) } else { ((other, 0), (center, (k / 2 + 1) as u8)) };
            cables.push(Cable { from, to });
        }
        let colored = wire_colors(&cables);
        for (k, (_, color)) in colored.iter().enumerate() {
            assert!(colored[..k].iter().all(|(_, prior)| prior != color), "repeated color on cable {k}");
        }

        // Two disjoint wires can share a color. A bridge has to avoid both colors at its target
        // even though only the first color was used at its source.
        let first = Cable { from: (ModuleId(1), 0), to: (ModuleId(2), 0) };
        let second = Cable { from: (ModuleId(3), 0), to: (ModuleId(4), 0) };
        let third = Cable { from: (ModuleId(5), 0), to: (ModuleId(3), 0) };
        let bridge = Cable { from: (ModuleId(2), 0), to: (ModuleId(3), 1) };
        let colored = wire_colors(&[first, second, third, bridge]);
        assert_ne!(colored[3].1, colored[1].1);
        assert_ne!(colored[3].1, colored[2].1);
    }
}
