//! The window: a quiet row of screens at the top, and the one that's open.

use gpui::{AnyView, Context, Entity, FontWeight, IntoElement, Render, Window, div, prelude::*, px, rgb};

use bench_core::starter;

use crate::bench::{Bench, Go};
use crate::theme::*;
use crate::{blind, listen, models_view, noise, results, voice};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Screen {
    Listen,
    Voice,
    Models,
    Noise,
    Blind,
    Results,
}

const SCREENS: [(Screen, &str); 6] = [
    (Screen::Listen, "Listen"),
    (Screen::Voice, "Your voice"),
    (Screen::Models, "Models"),
    (Screen::Noise, "Noise"),
    (Screen::Blind, "Blind test"),
    (Screen::Results, "Results"),
];

pub struct Shell {
    bench: Entity<Bench>,
    screen: Screen,
    /// Who made the example clips, unfolded.
    credits: bool,
    listen: AnyView,
    voice: AnyView,
    models: AnyView,
    noise: AnyView,
    blind: AnyView,
    results: AnyView,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let bench = cx.new(Bench::new);
        cx.observe(&bench, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&bench, |this, _, go: &Go, cx| this.open(go.0, cx)).detach();
        // HEYRA_BENCH_SCREEN opens straight on a screen, for screenshots.
        let wanted = std::env::var("HEYRA_BENCH_SCREEN").unwrap_or_default().to_lowercase();
        let screen = SCREENS.iter().find(|(s, _)| format!("{s:?}").to_lowercase() == wanted).map_or(Screen::Listen, |s| s.0);
        Shell {
            screen,
            // Unfolded from the start, for screenshots.
            credits: std::env::var_os("HEYRA_BENCH_CREDITS").is_some(),
            listen: cx.new(|cx| listen::Listen::new(bench.clone(), window, cx)).into(),
            voice: cx.new(|cx| voice::Voice::new(bench.clone(), window, cx)).into(),
            models: cx.new(|cx| models_view::Models::new(bench.clone(), window, cx)).into(),
            noise: cx.new(|cx| noise::Noise::new(bench.clone(), window, cx)).into(),
            blind: cx.new(|cx| blind::Blind::new(bench.clone(), window, cx)).into(),
            results: cx.new(|cx| results::Results::new(bench.clone(), window, cx)).into(),
            bench,
        }
    }

    fn open(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if self.screen != screen {
            self.bench.read(cx).player.pause();
            self.screen = screen;
            cx.notify();
        }
    }

    /// Says so whenever what's on screen is the clips inside the program.
    fn examples(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let bench = self.bench.read(cx);
        let shown = match self.screen {
            Screen::Listen => bench.to_hear().examples,
            Screen::Blind => bench.to_judge().examples,
            _ => false,
        };
        let link = |id: &'static str, text: &'static str| {
            div().id(id).flex_none().text_size(px(13.)).text_color(rgb(CREAM)).cursor_pointer().hover(|d| d.text_color(rgb(GOLD))).child(text)
        };
        let side = px(if self.screen == Screen::Listen { 56. } else { 48. });
        shown.then(|| {
            div()
                .flex_none()
                .px(side)
                .py(px(12.))
                .border_y_1()
                .border_color(alpha(HAIR, 0.6))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(20.))
                        .child(label("These are examples that came with the app. They weren't run on this computer and don't count in Results.").flex_1().min_w_0())
                        .child(link("credits", if self.credits { "Hide credits" } else { "Credits" }).on_click(cx.listener(|this, _, _, cx| {
                            this.credits = !this.credits;
                            cx.notify();
                        })))
                        .child(link("run-your-own", "Run your own").on_click(cx.listener(|this, _, _, cx| this.open(Screen::Models, cx)))),
                )
                .when(self.credits, |d| d.children(starter::credits().into_iter().map(|c| label(c).max_w(px(900.)).text_size(px(12.)))))
        })
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = |h: f32, color: u32| div().w(px(3.6)).h(px(h)).rounded_full().bg(rgb(color));
        let mark = div().size(px(18.)).flex().items_center().gap(px(3.6)).child(bar(18., CREAM)).child(bar(7., GOLD)).child(bar(18., CREAM));
        let tabs = SCREENS.map(|(screen, name)| {
            let on = self.screen == screen;
            div()
                .id(name)
                .px(px(12.))
                .py(px(7.))
                .rounded(px(7.))
                .font_family(SANS)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(14.))
                .text_color(rgb(if on { CREAM } else { SLATE }))
                .when(on, |d| d.bg(rgb(PANEL)))
                .hover(|d| d.text_color(rgb(CREAM)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.open(screen, cx)))
                .child(name)
        });
        let open = match self.screen {
            Screen::Listen => &self.listen,
            Screen::Voice => &self.voice,
            Screen::Models => &self.models,
            Screen::Noise => &self.noise,
            Screen::Blind => &self.blind,
            Screen::Results => &self.results,
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(GROUND))
            .text_color(rgb(CREAM))
            .font_family(SANS)
            .child(
                div()
                    .flex_none()
                    .h(px(60.))
                    .px(px(28.))
                    .flex()
                    .items_center()
                    .gap(px(28.))
                    .child(div().flex().items_center().gap(px(11.)).child(mark).child(
                        div().font_family(DISPLAY).text_size(px(16.)).child("Heyra Bench"),
                    ))
                    .child(div().flex().gap(px(2.)).children(tabs)),
            )
            .children(self.examples(cx))
            .child(div().flex_1().min_h_0().child(open.clone()))
    }
}
