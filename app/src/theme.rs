//! Heyra's look: graphite ground, cream words, gold for anything live, slate for labels.
//! The mono for numbers, the sans for words, the display face for titles only.

use gpui::{Div, Hsla, SharedString, Stateful, FontWeight, div, prelude::*, px, rgb};

pub const GROUND: u32 = 0x1f2026;
pub const PANEL: u32 = 0x262831;
pub const HAIR: u32 = 0x343744;
pub const CREAM: u32 = 0xebebed;
pub const SLATE: u32 = 0x8a9aa6;
pub const DIM: u32 = 0x5b6470;
pub const GOLD: u32 = 0xd9a86a;
/// A mistake: a wrong word.
pub const WRONG: u32 = 0xe0795a;

pub const SANS: &str = "Space Grotesk";
/// Windows goes by the name inside each file, which includes the width and weight.
pub const MONO: &str = if cfg!(windows) { "Martian Mono Std Rg" } else { "Martian Mono" };
pub const DISPLAY: &str = "Outland";

pub fn alpha(color: u32, a: f32) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    c.a = a;
    c
}

/// Part of the way from one colour to another.
pub fn mix(from: u32, to: u32, share: f32) -> Hsla {
    let part = |shift: u32| {
        let (a, b) = ((from >> shift & 0xff) as f32, (to >> shift & 0xff) as f32);
        ((a + (b - a) * share.clamp(0.0, 1.0)).round() as u32) << shift
    };
    rgb(part(16) | part(8) | part(0)).into()
}

/// A small label in sentence case.
pub fn label(text: impl Into<SharedString>) -> Div {
    div().font_family(SANS).text_size(px(13.)).text_color(rgb(SLATE)).child(text.into())
}

/// A number.
pub fn readout(text: impl Into<SharedString>) -> Div {
    div().font_family(MONO).text_size(px(13.)).text_color(rgb(CREAM)).child(text.into())
}

/// A screen's title.
pub fn title(text: impl Into<SharedString>) -> Div {
    div().font_family(DISPLAY).text_size(px(30.)).line_height(px(36.)).text_color(rgb(CREAM)).child(text.into())
}

/// Body text.
pub fn body(text: impl Into<SharedString>) -> Div {
    div().font_family(SANS).text_size(px(15.)).line_height(px(23.)).text_color(rgb(SLATE)).child(text.into())
}

/// A button. `primary` is the one gold action on a screen.
pub fn button(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, primary: bool) -> Stateful<Div> {
    let b = div()
        .id(id)
        .flex_none()
        .px(px(16.))
        .h(px(36.))
        .flex()
        .items_center()
        .rounded(px(8.))
        .font_family(SANS)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(14.))
        .cursor_pointer()
        .child(text.into());
    if primary {
        b.bg(rgb(GOLD)).text_color(rgb(GROUND)).hover(|s| s.bg(alpha(GOLD, 0.88)))
    } else {
        b.border_1().border_color(rgb(HAIR)).text_color(rgb(CREAM)).hover(|s| s.bg(rgb(PANEL)))
    }
}

/// A line of help beside the pointer.
pub struct Tip(pub SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        div()
            .px(px(12.))
            .py(px(7.))
            .rounded(px(8.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(HAIR))
            .shadow_lg()
            .child(label(self.0.clone()).text_color(rgb(CREAM)))
    }
}
