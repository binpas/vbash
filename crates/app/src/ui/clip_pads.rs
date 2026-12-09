// SPDX-License-Identifier: GPL-3.0-only

//! A Clip Bank's eight launch pads and its Stop button, in the VJ console's pad colours.

use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, prelude::*, px, AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, Window};
use gpui_kit::component::{tooltip::Tooltip, ActiveTheme, Selectable, Sizable};
use vbash_core::{def::{clip_key, CLIPS}, patch::{Edit, Module}};

use super::{controls::{button, Owner}, palette, patch_view::binding_label};
use crate::session::{Command, Session};

const PAD: [f32; 2] = [52.0, 30.0];
const GAP: f32 = 4.0;
/// Four pads to a row.
pub(super) const PADS_WIDTH: f32 = 4.0 * PAD[0] + 3.0 * GAP;

/// Click a pad to launch its clip (again to restart it), or to choose a file for an empty one; right-click to choose
/// its file, Shift+right-click to clear it. While learning, a click picks the pad as the learn target.
pub(super) fn clip_pads<V: Owner>(module: &Module, session: &Session, cx: &mut Context<V>) -> AnyElement {
    let (id, def) = (module.id, &module.def);
    let base = def.slot_count();
    let active = def.slot_index("clip").map_or(0, |slot| module.values[slot].round() as usize);
    let learning = session.learning;
    let theme = cx.theme().clone();
    let pads = (0..CLIPS).map(|k| {
        let key = clip_key(k);
        let path = module.setting(&key).to_owned();
        let stem = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned());
        let slot = (base + k) as u16;
        let color = palette::pad(k);
        let on = active == k + 1;
        let border = if session.learn == Some((id, slot)) { theme.ring } else if on { color } else { color.opacity(0.45) };
        let mut tip = match &stem {
            Some(stem) if on => format!("Clip {}: {stem} (playing): click to restart", k + 1),
            Some(stem) => format!("Clip {}: {stem}: click to launch", k + 1),
            None => format!("Clip {} is empty: click to choose a file", k + 1),
        };
        tip.push_str("; right-click to choose a file, Shift+right-click to clear");
        if let Some(label) = binding_label(&session.patch, id, slot) { tip = format!("{tip} ({label})"); }
        let tip = SharedString::from(tip);
        let has_file = stem.is_some();
        let (click_key, menu_key) = (key.clone(), key);
        let name = match stem {
            Some(stem) => div().min_w_0().truncate().text_color(if on { theme.foreground } else { theme.muted_foreground }).child(stem),
            None => div().text_color(theme.muted_foreground.opacity(0.6)).child("empty"),
        };
        div().id(SharedString::from(format!("clip-pad-{}-{k}", id.0))).test_support()
            .w(px(PAD[0])).h(px(PAD[1])).flex_none().flex().flex_col().justify_center().px_1().overflow_hidden()
            .rounded_sm().border_1().border_color(border).bg(if on { color.opacity(0.35) } else { theme.foreground.opacity(0.04) })
            .text_size(px(9.)).line_height(px(11.)).cursor_pointer()
            .child(div().font_weight(gpui_kit::FontWeight::BOLD).text_color(color).child(format!("{}", k + 1)))
            .child(name)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
                if learning {
                    this.send(Command::LearnTarget(id, slot), window, cx);
                } else if has_file {
                    this.send(Command::LaunchClip { module: id, clip: k + 1 }, window, cx);
                } else {
                    this.pick_file(id, click_key.clone(), "Open clip".into(), Vec::new(), window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this: &mut V, event: &MouseDownEvent, window: &mut Window, cx| {
                cx.stop_propagation();
                if event.modifiers.shift {
                    this.send(Command::Edit(Edit::SetSetting { module: id, key: menu_key.clone(), value: String::new() }), window, cx);
                } else {
                    this.pick_file(id, menu_key.clone(), "Open clip".into(), Vec::new(), window, cx);
                }
            }))
    }).collect::<Vec<_>>();
    let stop_slot = (base + CLIPS) as u16;
    let mut stop_tip = "Stop: black until the next launch".to_owned();
    if let Some(label) = binding_label(&session.patch, id, stop_slot) { stop_tip = format!("{stop_tip} ({label})"); }
    let stop = button(format!("clip-stop-{}", id.0), "■ Stop").xsmall().selected(session.learn == Some((id, stop_slot)))
        .tooltip(stop_tip)
        .on_click(cx.listener(move |this: &mut V, _: &ClickEvent, window, cx| {
            let cmd = if learning { Command::LearnTarget(id, stop_slot) } else { Command::LaunchClip { module: id, clip: 0 } };
            this.send(cmd, window, cx);
        }));
    div().w(px(PADS_WIDTH)).flex_none().flex().flex_col().items_center().gap(px(GAP))
        .child(div().w_full().flex().flex_wrap().gap(px(GAP)).children(pads))
        .child(stop)
        .into_any_element()
}
