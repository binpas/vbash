// SPDX-License-Identifier: GPL-3.0-only

//! Controls shared by the views: a dropdown choice, a rotary knob and text
//! fields that send commands to the session.

use std::{cell::{Cell, RefCell}, rc::Rc};

use gpui_kit::{Focusable as _, TestSupportExt as _};
use gpui_kit::{
    anchored, canvas, deferred, div, fill, point, prelude::*, px, rgb, AnyElement, Bounds, ClickEvent, Context, Div, DragMoveEvent, Entity,
    FocusHandle, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, ScrollEvent, SharedString,
    Subscription, Window,
};
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    tooltip::Tooltip,
    ActiveTheme, Selectable, Sizable,
};

use super::palette;
use crate::session::Command;

/// A view that shows at most one open choice menu at a time.
pub(super) trait ChoiceOwner: 'static + Sized {
    fn open_choice(&mut self) -> &mut Option<SharedString>;
}

/// A view whose controls send commands to the session.
pub(super) trait Owner: ChoiceOwner {
    fn send(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>);
    /// Asks for a file for the setting `key` of `module`: a dialog titled `title`, filtered by `extensions` unless empty.
    fn pick_file(&mut self, module: vbash_core::patch::ModuleId, key: String, title: String, extensions: Vec<String>,
        window: &mut Window, cx: &mut Context<Self>);
    fn edit_timeline(&mut self, module: vbash_core::patch::ModuleId, window: &mut Window, cx: &mut Context<Self>);
    fn timeline_clip_options(&mut self, module: vbash_core::patch::ModuleId, lane: usize, clip: usize, window: &mut Window,
        cx: &mut Context<Self>);
}

/// A click handler that sends the command `make` builds.
pub(super) fn sender<V: Owner>(cx: &Context<V>, make: impl Fn() -> Command + 'static)
    -> impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static
{
    let view = cx.entity().downgrade();
    move |_, window, cx| { let _ = view.update(cx, |this, cx| this.send(make(), window, cx)); }
}

/// A dropdown button. Its menu lists `options`; picking one calls `pick` with its index.
pub(super) struct Choice {
    id: SharedString,
    current: SharedString,
    options: Vec<SharedString>,
    /// The button's tooltip; the current option without one.
    tip: Option<SharedString>,
}

impl Choice {
    pub fn new(id: impl Into<SharedString>, current: impl Into<SharedString>, options: Vec<SharedString>) -> Self {
        Self { id: id.into(), current: current.into(), options, tip: None }
    }

    /// A dropdown that builds its options only while it is the owner's open choice.
    pub fn lazy(id: impl Into<SharedString>, current: impl Into<SharedString>, open: &Option<SharedString>,
        options: impl FnOnce() -> Vec<SharedString>) -> Self
    {
        let id = id.into();
        let options = if open.as_ref() == Some(&id) { options() } else { Vec::new() };
        Self::new(id, current, options)
    }

    pub fn tooltip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    /// `open` is the owner's open choice. The compact faceplate button keeps room for its value and caret.
    pub fn render<V: ChoiceOwner>(
        self,
        open: &Option<SharedString>,
        cx: &Context<V>,
        pick: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + 'static,
    ) -> AnyElement {
        let Self { id, current, options, tip } = self;
        let open = open.as_ref() == Some(&id);
        let toggle = {
            let id = id.clone();
            cx.listener(move |this: &mut V, _: &ClickEvent, _, cx| {
                let slot = this.open_choice();
                *slot = if slot.as_ref() == Some(&id) { None } else { Some(id.clone()) };
                cx.notify();
            })
        };
        let button = Button::new(id.clone()).tooltip(tip.unwrap_or_else(|| current.clone())).label(current).dropdown_caret(true)
            .xsmall().w_full().selected(open).on_click(toggle);
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        let mut root = div().relative().w_full().child(button)
            .child(canvas(move |area, _, _| measure.set(area), |_, (), _, _| ()).absolute().size_full());
        if open {
            let pick = Rc::new(pick);
            // A press on the button is its own toggle: closing here too would let the click open the menu again.
            let close = cx.listener(move |this: &mut V, event: &MouseDownEvent, _, cx| {
                if bounds.get().contains(&event.position) { return; }
                *this.open_choice() = None;
                cx.notify();
            });
            let list = div().id(SharedString::from(format!("{id}-menu"))).flex().flex_col().p_1().gap_0p5()
                .max_h(px(320.)).overflow_y_scroll().bg(cx.theme().popover).border_1().border_color(cx.theme().border)
                .rounded_md().shadow_md().on_mouse_down_out(close)
                .children(options.into_iter().enumerate().map(|(k, label)| {
                    let pick = pick.clone();
                    Button::new(SharedString::from(format!("{id}-option-{k}"))).label(label).ghost().small()
                        .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                            *this.open_choice() = None;
                            pick(this, k, window, cx);
                            cx.notify();
                        }))
                }));
            root = root.child(deferred(anchored().child(div().mt_1().child(list))).with_priority(1));
        }
        root.into_any_element()
    }
}

/// A horizontal A/B crossfader: press A or B to jump to an end, or click and drag along the track. Bus A is pink,
/// bus B cyan, as on a VJ console.
pub(super) struct Fader {
    command: Rc<dyn Fn(f64) -> Command>,
    /// The track's bounds this frame, recorded at prepaint.
    track: Rc<Cell<Bounds<Pixels>>>,
    drag: Rc<Cell<Option<DragStart>>>,
}

impl Fader {
    pub fn new(command: impl Fn(f64) -> Command + 'static) -> Self {
        Self { command: Rc::new(command), track: Rc::default(), drag: Rc::default() }
    }

    /// `unit` is the fader's position, 0 at A and 1 at B; `pushed` is where a control signal on its CV jack moves it.
    pub fn render<V: Owner>(&self, id: impl Into<SharedString>, unit: f64, pushed: Option<f64>, learn: KnobLearn, width: f32,
        cx: &mut Context<V>) -> AnyElement
    {
        let id: SharedString = id.into();
        let theme = cx.theme();
        let colors = FaderColors { a: palette::pink(), b: palette::cyan(), track: theme.foreground.opacity(0.18),
            thumb: theme.foreground, pushed: Hsla::from(rgb(super::patch_view::CONTROL)) };
        let ring = if learn.target { theme.ring } else { gpui_kit::transparent_black() };
        let tip = SharedString::from(match (&learn.pick, &learn.binding) {
            (Some(_), _) => "A/B crossfader: click, then move a MIDI control or send OSC to bind it".to_owned(),
            (None, Some(binding)) => format!("A/B crossfader ({binding}): click or drag along the track"),
            (None, None) => "A/B crossfader: click or drag along the track".to_owned(),
        });
        let end = |side: &str, color: Hsla, to: f64, cx: &mut Context<V>| {
            let pick = learn.pick.clone();
            let command = self.command.clone();
            div().id(SharedString::from(format!("{id}-{}", side.to_lowercase()))).test_support().flex_none().px_1()
                .text_xs().font_weight(gpui_kit::FontWeight::BOLD).text_color(color).cursor_pointer().child(side.to_owned())
                .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                    this.send(pick.clone().unwrap_or_else(|| command(to)), window, cx);
                }))
        };
        let (a, b) = (end("A", colors.a, 0.0, cx), end("B", colors.b, 1.0, cx));
        let bounds = self.track.clone();
        let fraction = unit.clamp(0.0, 1.0) as f32;
        let pushed = pushed.map(|p| p.clamp(0.0, 1.0) as f32);
        let mut track = div().id(id.clone()).test_support().flex_1().min_w_0().h(px(18.)).rounded_sm().border_1().border_color(ring)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(canvas(move |area, _, _| bounds.set(area), move |area, (), window, _| paint_fader(area, fraction, pushed, colors, window))
                .size_full());
        if let Some(pick) = learn.pick {
            track = track.cursor_pointer().on_mouse_down(MouseButton::Left, cx.listener(move |this: &mut V, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.send(pick.clone(), window, cx);
            }));
        } else {
            let at = |area: Bounds<Pixels>, x: Pixels| {
                let width = f32::from(area.size.width).max(1.0);
                f64::from((f32::from(x - area.origin.x) / width).clamp(0.0, 1.0))
            };
            let (command, start, bounds) = (self.command.clone(), self.drag.clone(), self.track.clone());
            let (drag_command, drag, drag_bounds) = (self.command.clone(), self.drag.clone(), self.track.clone());
            track = track
                .on_mouse_down(MouseButton::Left, cx.listener(move |this: &mut V, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let value = at(bounds.get(), event.position.x);
                    start.set(Some(DragStart { y: event.position.y, value, sent: value }));
                    this.send(command(value), window, cx);
                }))
                .on_drag(KnobDrag(self.drag.clone()), |drag, _, _, cx| cx.new(|_| drag.clone()))
                .on_drag_move(cx.listener(move |this: &mut V, event: &DragMoveEvent<KnobDrag>, window, cx| {
                    if !Rc::ptr_eq(&event.drag(cx).0, &drag) { return; }
                    let Some(mut start) = drag.get() else { return };
                    let next = at(drag_bounds.get(), event.event.position.x);
                    if next == start.sent { return; }
                    start.sent = next;
                    drag.set(Some(start));
                    this.send(drag_command(next), window, cx);
                }));
        }
        div().w(px(width)).flex_none().flex().items_center().gap_1().child(a).child(track).child(b).into_any_element()
    }
}

#[derive(Clone, Copy)]
struct FaderColors { a: Hsla, b: Hsla, track: Hsla, thumb: Hsla, pushed: Hsla }

/// The track: pink up to the fader, cyan after it, the thumb, and a tick where a control signal pushes it.
fn paint_fader(bounds: Bounds<Pixels>, fraction: f32, pushed: Option<f32>, colors: FaderColors, window: &mut Window) {
    let (left, width) = (bounds.origin.x, bounds.size.width);
    let x = |f: f32| left + width * f;
    let rail = Bounds { origin: point(left, bounds.center().y - px(3.)), size: gpui_kit::size(width, px(6.)) };
    window.paint_quad(fill(rail, colors.track).corner_radii(px(3.)));
    let split = x(fraction);
    window.paint_quad(fill(Bounds { origin: rail.origin, size: gpui_kit::size(split - left, px(6.)) }, colors.a.opacity(0.6))
        .corner_radii(px(3.)));
    window.paint_quad(fill(Bounds { origin: point(split, rail.origin.y), size: gpui_kit::size(left + width - split, px(6.)) },
        colors.b.opacity(0.6)).corner_radii(px(3.)));
    if let Some(pushed) = pushed {
        let tick = Bounds { origin: point(x(pushed) - px(1.), bounds.origin.y + px(2.)), size: gpui_kit::size(px(2.), bounds.size.height - px(4.)) };
        window.paint_quad(fill(tick, colors.pushed));
    }
    let thumb = Bounds { origin: point(split - px(5.), bounds.center().y - px(9.)), size: gpui_kit::size(px(10.), px(18.)) };
    window.paint_quad(fill(thumb, colors.thumb).corner_radii(px(2.)));
}

/// Where a knob drag started, and the value it last sent.
#[derive(Clone, Copy)]
struct DragStart { y: Pixels, value: f64, sent: f64 }

/// The drag payload of one knob; its cell tells knobs apart.
#[derive(Clone)]
struct KnobDrag(Rc<Cell<Option<DragStart>>>);

impl Render for KnobDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement { gpui_kit::Empty }
}

/// Pixels of vertical drag that sweep the whole range.
const KNOB_TRAVEL: f32 = 200.0;
/// The dial sweeps 270 degrees clockwise from the lower left (screen angles, y down).
const KNOB_START: f32 = 135.0;
const KNOB_SWEEP: f32 = 270.0;

/// A knob's range; `step` 0 means continuous.
#[derive(Clone, Copy)]
struct KnobRange { min: f64, max: f64, step: f64 }

impl KnobRange {
    fn snap(self, value: f64) -> f64 {
        let value = if self.step > 0.0 { self.min + ((value - self.min) / self.step).round() * self.step } else { value };
        value.clamp(self.min, self.max)
    }

    /// One arrow-key or wheel step: the knob's step, at least 1% of the range.
    fn nudge(self, value: f64, direction: f64) -> f64 {
        self.snap(value + direction * self.step.max((self.max - self.min) / 100.0))
    }

    /// One wheel notch: a step of a stepped knob, else 2% of the range, or 0.4% with Shift.
    fn wheel(self, value: f64, direction: f64, fine: bool) -> f64 {
        let step = if self.step > 0.0 { self.step } else { (self.max - self.min) * if fine { 0.004 } else { 0.02 } };
        self.snap(value + direction * step)
    }

    fn fraction(self, value: f64) -> f32 {
        if self.max > self.min { ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0) as f32 } else { 0.0 }
    }
}

/// MIDI learn state of one knob.
pub(super) struct KnobLearn {
    /// While learning: the command a press sends instead of turning the knob.
    pub pick: Option<Command>,
    /// The knob is the learn target.
    pub target: bool,
    /// The bound control, such as `CC21`.
    pub binding: Option<String>,
}

/// A rotary control: an arc around the dial shows the value. Drag up or down, or
/// scroll over it, to turn it (Shift for fine steps); when focused, the arrow keys step it.
pub(super) struct Knob {
    range: KnobRange,
    format: Rc<dyn Fn(f64) -> String>,
    command: Rc<dyn Fn(f64) -> Command>,
    drag: Rc<Cell<Option<DragStart>>>,
    /// The value the last wheel notch saw drawn, and the value it sent: notches before the next
    /// redraw add up from what was sent.
    wheel: Rc<Cell<Option<(f64, f64)>>>,
    focus: FocusHandle,
    diameter: f32,
    width: f32,
}

impl Knob {
    pub fn new(cx: &mut gpui_kit::App, min: f64, max: f64, step: f64, format: impl Fn(f64) -> String + 'static,
        command: impl Fn(f64) -> Command + 'static) -> Self
    {
        Self { range: KnobRange { min, max, step }, format: Rc::new(format), command: Rc::new(command), drag: Rc::default(),
            wheel: Rc::default(), focus: cx.focus_handle(), diameter: 46.0, width: 84.0 }
    }

    /// Fit the dial and its label to a faceplate cell.
    pub fn with_size(mut self, diameter: f32, width: f32) -> Self {
        self.diameter = diameter;
        self.width = width;
        self
    }

    /// `id` names the dial for tests; `tip` names it in its tooltip.
    /// `pushed` is the knob position a control signal on the param's CV jack moves it to: the stretch from `value`
    /// to it is shaded in the control colour.
    #[allow(clippy::too_many_arguments)]
    pub fn render<V: Owner>(&self, id: impl Into<SharedString>, label: impl Into<SharedString>, tip: impl Into<SharedString>,
        value: f64, pushed: Option<f64>, learn: KnobLearn, window: &Window, cx: &mut Context<V>) -> impl IntoElement
    {
        let theme = cx.theme();
        let range = self.range;
        let fraction = range.fraction(value);
        let pushed = pushed.map(|position| range.fraction(position));
        // Tints of the text colour read on both the page and card backgrounds.
        let colors = DialColors {
            track: theme.foreground.opacity(0.18),
            value: theme.primary,
            pushed: Hsla::from(rgb(super::patch_view::CONTROL)).opacity(0.85),
            pointer: palette::orange(theme),
            body: theme.foreground.opacity(0.08),
        };
        let ring = if learn.target || self.focus.is_focused(window) { theme.ring } else { gpui_kit::transparent_black() };
        let value_color = palette::orange(theme);
        let tip: SharedString = tip.into();
        let tip = SharedString::from(match (&learn.pick, &learn.binding) {
            (Some(_), _) => format!("{tip}: click, then move a MIDI control or send OSC to bind it"),
            (None, Some(binding)) => format!("{tip} ({binding}): drag or scroll to turn, Shift for fine steps"),
            (None, None) => format!("{tip}: drag or scroll to turn, Shift for fine steps"),
        });
        let mut dial = div().id(id.into()).test_support().track_focus(&self.focus).size(px(self.diameter)).flex_none()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(canvas(|_, _, _| (), move |bounds, (), window, _| paint_dial(bounds, fraction, pushed, colors, window)).size_full());
        if let Some(pick) = learn.pick {
            dial = dial.cursor_pointer().on_mouse_down(MouseButton::Left, cx.listener(move |this: &mut V, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.send(pick.clone(), window, cx);
            }));
        } else {
            let (command, drag) = (self.command.clone(), self.drag.clone());
            let start = self.drag.clone();
            let focus = self.focus.clone();
            let (up, down) = (range.nudge(value, 1.0), range.nudge(value, -1.0));
            let wheel_command = self.command.clone();
            let wheel = self.wheel.clone();
            let key_command = self.command.clone();
            dial = dial
                .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                    window.focus(&focus, cx);
                    start.set(Some(DragStart { y: event.position.y, value, sent: value }));
                })
                .on_drag(KnobDrag(self.drag.clone()), |drag, _, _, cx| cx.new(|_| drag.clone()))
                .on_drag_move(cx.listener(move |this: &mut V, event: &DragMoveEvent<KnobDrag>, window, cx| {
                    if !Rc::ptr_eq(&event.drag(cx).0, &drag) { return; }
                    let Some(mut start) = drag.get() else { return };
                    let travel = if event.event.modifiers.shift { KNOB_TRAVEL * 10.0 } else { KNOB_TRAVEL };
                    let moved = f64::from(f32::from(start.y - event.event.position.y) / travel);
                    let next = range.snap(start.value + moved * (range.max - range.min));
                    if next == start.sent { return; }
                    start.sent = next;
                    drag.set(Some(start));
                    this.send(command(next), window, cx);
                }))
                .on_scroll(cx.listener(move |this: &mut V, event: &ScrollEvent, window, cx| {
                    let dy = f32::from(event.delta.pixel_delta(px(16.)).y);
                    if dy == 0.0 { return; }
                    cx.stop_propagation();
                    let from = match wheel.get() { Some((seen, sent)) if seen == value => sent, _ => value };
                    let next = range.wheel(from, if dy > 0.0 { 1.0 } else { -1.0 }, event.modifiers.shift);
                    wheel.set(Some((value, next)));
                    if next != from { this.send(wheel_command(next), window, cx); }
                }))
                .on_key_down(cx.listener(move |this: &mut V, event: &KeyDownEvent, window, cx| {
                    let next = match event.keystroke.key.as_str() { "up" | "right" => up, "down" | "left" => down, _ => return };
                    cx.stop_propagation();
                    this.send(key_command(next), window, cx);
                }));
        }
        let value = div().text_xs().text_color(value_color).child((self.format)(value));
        let binding = learn.binding.map(|binding| div().w_full().text_xs().text_center().truncate().text_color(theme.ring).child(binding));
        let dial = div().p(px(2.)).rounded_full().border_1().border_color(ring).child(dial);
        control_cell(self.width, self.diameter + 6.0, label, dial, cx)
            .child(div().w_full().h(px(24.)).flex_none().flex().flex_col().items_center().line_height(px(12.))
                .child(value).children(binding))
    }
}

#[derive(Clone, Copy)]
struct DialColors { track: Hsla, value: Hsla, pushed: Hsla, pointer: Hsla, body: Hsla }

/// The point at `degrees` (clockwise from +x, y down) on a circle.
fn polar(center: Point<Pixels>, radius: f32, degrees: f32) -> Point<Pixels> {
    let (sin, cos) = degrees.to_radians().sin_cos();
    point(center.x + px(radius * cos), center.y + px(radius * sin))
}

fn paint_arc(center: Point<Pixels>, radius: f32, from: f32, to: f32, width: f32, color: Hsla, window: &mut Window) {
    if to - from < 0.5 { return; }
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(polar(center, radius, from));
    path.arc_to(point(px(radius), px(radius)), px(0.), to - from > 180.0, true, polar(center, radius, to));
    if let Ok(path) = path.build() { window.paint_path(path, color); }
}

/// The dial: the track, the value's arc from the start, the stretch a control signal pushes the value to (either
/// way), the body and the pointer at the value.
fn paint_dial(bounds: Bounds<Pixels>, fraction: f32, pushed: Option<f32>, colors: DialColors, window: &mut Window) {
    let center = bounds.center();
    let outer = f32::from(bounds.size.width.min(bounds.size.height)) / 2.0 - 3.0;
    let width = if outer > 16.0 { 4.0 } else { 3.0 };
    let at = |fraction: f32| KNOB_START + KNOB_SWEEP * fraction;
    let end = at(fraction);
    paint_arc(center, outer, KNOB_START, KNOB_START + KNOB_SWEEP, width, colors.track, window);
    paint_arc(center, outer, KNOB_START, end, width, colors.value, window);
    if let Some(pushed) = pushed {
        paint_arc(center, outer, at(fraction.min(pushed)), at(fraction.max(pushed)), width, colors.pushed, window);
    }
    let body = outer - width - 2.0;
    let corner = Bounds { origin: point(center.x - px(body), center.y - px(body)), size: gpui_kit::size(px(2.0 * body), px(2.0 * body)) };
    window.paint_quad(fill(corner, colors.body).corner_radii(px(body)));
    let mut pointer = PathBuilder::stroke(px(2.5));
    pointer.move_to(polar(center, body * 0.3, end));
    pointer.line_to(polar(center, body * 0.9, end));
    if let Ok(path) = pointer.build() { window.paint_path(path, colors.pointer); }
}

/// A small labelled button.
pub(super) fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Button {
    Button::new(id.into()).label(label).small()
}

/// A fixed two-line caption shared by controls and jacks: wrapping never moves the widget.
pub(super) fn panel_label(label: impl Into<SharedString>, color: Hsla) -> Div {
    div().w_full().h(px(22.)).flex_none().flex().flex_col().justify_center().overflow_hidden()
        .child(div().w_full().text_center().text_size(px(10.)).line_height(px(11.)).line_clamp(2).text_color(color).child(label.into()))
}

pub(super) fn control_cell(width: f32, widget_height: f32, label: impl Into<SharedString>, widget: impl IntoElement, cx: &gpui_kit::App) -> Div {
    div().w(px(width)).flex_none().flex().flex_col().items_center()
        .child(panel_label(label, cx.theme().muted_foreground))
        .child(div().w_full().h(px(widget_height)).flex_none().flex().items_center().justify_center().child(widget))
}

/// Secondary text.
pub(super) fn dim(text: impl Into<SharedString>, cx: &gpui_kit::App) -> impl IntoElement {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

enum FieldState {
    Line(Entity<InputState>),
    Lines(Entity<TextareaState>),
}

/// A text setting. One line commits on Enter; several lines commit on Ctrl+Enter (Cmd+Enter on macOS).
/// Both commit when they lose focus, and only when the text differs from the patch's.
pub(super) struct TextField {
    state: FieldState,
    /// The text the patch had when `sync` last saw it; a commit counts only once the patch shows it.
    last: Rc<RefCell<String>>,
    _subscription: Subscription,
}

impl TextField {
    pub fn new<V: Owner>(lines: bool, value: &str, window: &mut Window, cx: &mut Context<V>,
        commit: impl Fn(&mut V, String, &mut Window, &mut Context<V>) + 'static) -> Self
    {
        let last = Rc::new(RefCell::new(value.to_owned()));
        let known = last.clone();
        let changed = move |text: String| (*known.borrow() != text).then_some(text);
        let value = value.to_owned();
        if lines {
            // Scroll within the editor rather than letting long text push the faceplate's controls out of reach.
            let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 2).default_value(value));
            let subscription = cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { secondary: true, .. }) {
                    if let Some(text) = changed(state.read(cx).value().to_string()) { commit(this, text, window, cx); }
                }
            });
            Self { state: FieldState::Lines(state), last, _subscription: subscription }
        } else {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(value));
            let subscription = cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    if let Some(text) = changed(state.read(cx).value().to_string()) { commit(this, text, window, cx); }
                }
            });
            Self { state: FieldState::Line(state), last, _subscription: subscription }
        }
    }

    /// Follows the patch: when its text for this setting changed (Undo, Redo, Open), an unfocused field shows it.
    pub fn sync(&self, value: &str, window: &mut Window, cx: &mut gpui_kit::App) {
        if *self.last.borrow() == value { return; }
        *self.last.borrow_mut() = value.to_owned();
        match &self.state {
            FieldState::Line(state) => {
                if !state.read(cx).focus_handle(cx).contains_focused(window, cx) {
                    state.update(cx, |state, cx| state.set_value(value.to_owned(), window, cx));
                }
            }
            FieldState::Lines(state) => {
                if !state.read(cx).focus_handle(cx).contains_focused(window, cx) {
                    state.update(cx, |state, cx| state.set_value(value.to_owned(), window, cx));
                }
            }
        }
    }

    pub fn render(&self, id: impl Into<SharedString>) -> AnyElement {
        let field = div().id(id.into()).test_support().flex_1().min_w_0();
        match &self.state {
            FieldState::Line(state) => field.child(Input::new(state).small()).into_any_element(),
            FieldState::Lines(state) => field.child(Textarea::new(state).small()).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTINUOUS: KnobRange = KnobRange { min: -1.0, max: 3.0, step: 0.0 };
    const STEPPED: KnobRange = KnobRange { min: 1.0, max: 9.0, step: 2.0 };

    #[test]
    fn snap_rounds_to_steps_from_the_minimum_and_clamps() {
        assert_eq!(STEPPED.snap(3.9), 3.0);
        assert_eq!(STEPPED.snap(4.1), 5.0);
        assert_eq!(STEPPED.snap(100.0), 9.0);
        assert_eq!(STEPPED.snap(-100.0), 1.0);
        assert_eq!(CONTINUOUS.snap(0.123), 0.123);
        assert_eq!(CONTINUOUS.snap(7.0), 3.0);
    }

    #[test]
    fn nudge_and_wheel_move_by_the_documented_amounts() {
        // Continuous: 1% of the range for keys, 2% (0.4% with Shift) per wheel notch.
        assert!((CONTINUOUS.nudge(0.0, 1.0) - 0.04).abs() < 1e-12);
        assert!((CONTINUOUS.wheel(0.0, -1.0, false) + 0.08).abs() < 1e-12);
        assert!((CONTINUOUS.wheel(0.0, 1.0, true) - 0.016).abs() < 1e-12);
        // A stepped knob moves one step; its step wins over 1% of the range.
        assert_eq!(STEPPED.nudge(3.0, 1.0), 5.0);
        assert_eq!(STEPPED.wheel(3.0, -1.0, true), 1.0);
        assert_eq!(STEPPED.wheel(9.0, 1.0, false), 9.0);
    }

    #[test]
    fn fraction_is_clamped_and_zero_for_an_empty_range() {
        assert_eq!(CONTINUOUS.fraction(1.0), 0.5);
        assert_eq!(CONTINUOUS.fraction(-5.0), 0.0);
        assert_eq!(CONTINUOUS.fraction(5.0), 1.0);
        assert_eq!(KnobRange { min: 2.0, max: 2.0, step: 0.0 }.fraction(2.0), 0.0);
    }
}
