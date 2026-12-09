// SPDX-License-Identifier: GPL-3.0-only

//! The rack's accent colours on top of the toolkit's light and dark themes:
//! neon blue for values and selection, orange for focus and value readouts.

use gpui_kit::{hsla, rgb, Hsla};
use gpui_kit::component::Theme;
use vbash_core::def::Category;

const BLUE_DARK: u32 = 0x1ec8ff;
const BLUE_LIGHT: u32 = 0x0090d0;
const ORANGE_DARK: u32 = 0xff8c1a;
const ORANGE_LIGHT: u32 = 0xe86a00;
/// Text on a blue fill.
const ON_BLUE: u32 = 0x00131c;
/// The performance accents: bus A and beat 1 pink, bus B cyan, and green, as on a VJ console.
pub(super) const PINK: u32 = 0xff3ea5;
pub(super) const GREEN: u32 = 0x4ade80;

fn color(hex: u32) -> Hsla { rgb(hex).into() }

pub(super) fn pink() -> Hsla { color(PINK) }

pub(super) fn cyan() -> Hsla { color(BLUE_DARK) }

/// The colour of clip pad (and column) `k`.
pub(super) fn pad(k: usize) -> Hsla { color([PINK, BLUE_DARK, GREEN, BLUE_DARK, PINK, BLUE_DARK, GREEN, PINK][k % 8]) }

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
    // The toolkit's Switch uses this for the unchecked track; checked uses primary.
    theme.switch = color(if theme.is_dark() { 0x43484e } else { 0xc9ced3 });
    theme.switch_thumb = on_blue;
    theme.progress_bar = blue;
    theme.warning = orange;
    theme.chart_1 = blue;
    theme.chart_2 = orange;
}

/// Each library category's colour: module headers and library entries. Bright enough on the dark board, and apart
/// from the jack colours where they could be confused.
pub(super) fn category(category: Category) -> Hsla {
    color(match category {
        Category::Source => 0x5ec8ff,
        Category::Generator => 0x4ade80,
        Category::Processor => 0xa78bfa,
        Category::Color => 0xf472b6,
        Category::Key => 0x2dd4bf,
        Category::Feedback => 0xfb923c,
        Category::Control => 0xfacc15,
        Category::Audio => 0xf87171,
        Category::Output => 0xe5e7eb,
    })
}
