// SPDX-License-Identifier: GPL-3.0-only

//! The rack's accent colours on top of the toolkit's light and dark themes:
//! neon blue for values and selection, orange for focus and value readouts.

use gpui_kit::{hsla, rgb, Hsla};
use gpui_kit::component::Theme;

const BLUE_DARK: u32 = 0x1ec8ff;
const BLUE_LIGHT: u32 = 0x0090d0;
const ORANGE_DARK: u32 = 0xff8c1a;
const ORANGE_LIGHT: u32 = 0xe86a00;
/// Text on a blue fill.
const ON_BLUE: u32 = 0x00131c;

fn color(hex: u32) -> Hsla { rgb(hex).into() }

fn blue(theme: &Theme) -> Hsla { color(if theme.is_dark() { BLUE_DARK } else { BLUE_LIGHT }) }

pub(super) fn orange(theme: &Theme) -> Hsla { color(if theme.is_dark() { ORANGE_DARK } else { ORANGE_LIGHT }) }

/// Paints the accents over the theme of the current mode.
pub(super) fn apply(theme: &mut Theme) {
    let (blue, orange, on_blue) = (blue(theme), orange(theme), color(ON_BLUE));
    let tint = |alpha| hsla(blue.h, blue.s, blue.l, alpha);
    let hover = hsla(blue.h, blue.s, (blue.l + 0.1).min(0.9), 1.0);
    let active = hsla(blue.h, blue.s, blue.l - 0.08, 1.0);
    theme.primary = blue;
    theme.primary_hover = hover;
    theme.primary_active = active;
    theme.primary_foreground = on_blue;
    theme.button_primary = blue;
    theme.button_primary_hover = hover;
    theme.button_primary_active = active;
    theme.button_primary_foreground = on_blue;
    theme.ring = orange;
    theme.link = blue;
    theme.link_hover = hover;
    theme.link_active = active;
    theme.accent = tint(0.18);
    theme.selection = tint(0.35);
    theme.list_active = tint(0.18);
    theme.list_active_border = blue;
    theme.switch = blue;
    theme.progress_bar = blue;
    theme.warning = orange;
    theme.chart_1 = blue;
    theme.chart_2 = orange;
}
