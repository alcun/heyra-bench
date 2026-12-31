//! A clip plays and the models write it down as it's heard. Wrong words glow, missed
//! words show struck through where they should have been. Click any word to hear that moment.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use bench_core::fetch::fit_to_show;
use bench_core::languages;
use bench_core::marks::Scorer;
use bench_core::store::{Library, Run, Set};
use gpui::{
    Bounds, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, MouseDownEvent, Pixels, Render, SharedString,
    Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};

use crate::bench::Bench;
use crate::marks::{self, Mark, Pace, Word};
use crate::player::Cue;
use crate::theme::*;

const LANES: usize = 3;
/// Shown first when they're here.
const FIRST: [&str; 5] = ["parakeet-ultra", "fluid-speech-mini", "peel-listen-1-71mb", "bark-3.0-clean", "parakeet-v3-rebuilt"];

struct Lane {
    title: SharedString,
    words: Vec<Word>,
    wrong: usize,
    said: usize,
    timed: bool,
}

struct Clip {
    samples: Arc<Vec<f32>>,
    rate: u32,
    /// The transcript the clips came with.
    truth: SharedString,
    peaks: Vec<f32>,
    secs: f32,
    lanes: Vec<Lane>,
    /// When a wrong word is heard, in any lane, for the tick.
    slips: Vec<f32>,
}

pub struct Listen {
    bench: Entity<Bench>,
    focus: FocusHandle,
    /// The models being compared, by id.
    chosen: Vec<String>,
    /// Which lane's model is being changed.
    picking: Option<usize>,
    /// None: every kind of speech.
    set: Option<String>,
    /// Clips to go through, the ones models disagree on most first: (set, index).
    queue: Vec<(String, usize)>,
    at: usize,
    clip: Option<Clip>,
    failed: Option<SharedString>,
    /// Counts loads, so a slow one that's been overtaken is dropped.
    loads: usize,
    last: f32,
    /// The furthest point heard: words up to here stay on the page.
    reached: f32,
    /// One moment being replayed: where it ends, and where to go back to.
    moment: Option<(f32, f32)>,
    /// When this clip came up, for its entrance.
    since: Instant,
    truth: bool,
    wave: Rc<Cell<Bounds<Pixels>>>,
    /// The clips are the examples inside the program.
    examples: bool,
}

impl Listen {
    pub fn new(bench: Entity<Bench>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Listen {
            focus: cx.focus_handle(),
            chosen: Vec::new(),
            picking: None,
            set: None,
            queue: Vec::new(),
            at: 0,
            clip: None,
            failed: None,
            loads: 0,
            last: 0.0,
            reached: 0.0,
            moment: None,
            since: Instant::now(),
            truth: false,
            wave: Rc::default(),
            examples: false,
            bench: bench.clone(),
        };
        this.refresh(cx);
        cx.observe(&bench, |this, _, cx| this.refresh(cx)).detach();
        this
    }

    /// The results on disk changed: keep the models that are still there, fill the rest.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).to_hear().clone();
        if self.examples != library.examples {
            (self.examples, self.set) = (library.examples, None);
            self.chosen.clear();
            self.queue.clear();
        }
        if self.set.is_none() && library.sets.is_empty() {
            self.set = spoken(&library).next().map(|s| s.name.clone());
        }
        let set = self.set.clone();
        let here = |id: &str| library.run(id).is_some_and(|r| heard(r, set.as_deref()));
        let before = self.chosen.clone();
        self.chosen.retain(|id| here(id));
        let rest = FIRST.iter().map(|s| s.to_string()).chain(library.runs.iter().map(|r| r.id.clone()));
        for id in rest {
            if self.chosen.len() < LANES && here(&id) && !self.chosen.contains(&id) {
                self.chosen.push(id);
            }
        }
        if self.chosen != before || self.queue.is_empty() {
            self.line_up(cx);
        }
    }

    /// Work out which clips to play, off the main thread, then load the first.
    fn line_up(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).to_hear().clone();
        let (chosen, only) = (self.chosen.clone(), self.set.clone());
        cx.spawn(async move |this, cx| {
            let queue = cx.background_executor().spawn(async move { rank(&library, &chosen, only.as_deref()) }).await;
            let _ = this.update(cx, |this, cx| {
                (this.queue, this.at) = (queue, 0);
                this.open(false, cx);
            });
        })
        .detach();
    }

    fn open(&mut self, play: bool, cx: &mut Context<Self>) {
        self.bench.read(cx).player.pause();
        self.loads += 1;
        let load = self.loads;
        let Some((set, index)) = self.queue.get(self.at).cloned() else {
            self.clip = None;
            return cx.notify();
        };
        let library = self.bench.read(cx).to_hear().clone();
        let chosen = self.chosen.clone();
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { read(&library, &chosen, &set, index) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.loads != load {
                    return;
                }
                (this.last, this.reached, this.moment, this.since) = (0.0, 0.0, None, Instant::now());
                match read {
                    Ok((clip, samples, rate)) => {
                        let player = &this.bench.read(cx).player;
                        player.load(samples, rate);
                        // For screenshots: part way through, silently.
                        if let Some(secs) = std::env::var("HEYRA_BENCH_SEEK").ok().and_then(|s| s.parse().ok()) {
                            player.seek(secs);
                        }
                        if play {
                            player.play();
                        }
                        (this.clip, this.failed) = (Some(clip), None);
                    }
                    Err(e) => (this.clip, this.failed) = (None, Some(e.into())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if !self.queue.is_empty() {
            self.at = (self.at as isize + by).rem_euclid(self.queue.len() as isize) as usize;
            self.open(true, cx);
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let player = &self.bench.read(cx).player;
        if let Some((_, back)) = self.moment.take() {
            player.pause();
            player.seek(back);
        } else if player.playing() {
            player.pause()
        } else {
            if player.position() >= player.duration() - 0.01 {
                (self.last, self.reached) = (0.0, 0.0);
            }
            player.play()
        }
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "space" => self.toggle(cx),
            "right" => self.step(1, cx),
            "left" => self.step(-1, cx),
            "escape" => {
                self.picking = None;
                cx.notify();
            }
            _ => {}
        }
    }

    fn seek(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (b, Some(clip)) = (self.wave.get(), &self.clip) else { return };
        let share = ((e.position.x - b.left()) / b.size.width).clamp(0.0, 1.0);
        self.last = share * clip.secs;
        self.moment = None;
        self.bench.read(cx).player.seek(self.last);
        cx.notify();
    }

    /// Hear one moment, then go back to where we were.
    fn hear(&mut self, from: f32, to: f32, cx: &mut Context<Self>) {
        let player = &self.bench.read(cx).player;
        let back = self.moment.map_or_else(|| player.position(), |m| m.1);
        let from = from.max(0.0);
        player.seek(from);
        player.play();
        (self.last, self.moment) = (from, player.playing().then_some((to, back)));
        cx.notify();
    }

    fn lane(&self, i: usize, lane: &Lane, secs: f32, now: f32, started: bool, over: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let reached = self.reached;
        let slips: Vec<f32> = lane.words.iter().filter(|w| w.mark != Mark::Right).map(|w| w.at).collect();
        // The line above each model is the clip itself, with a notch at each mistake.
        let line = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let mut bar = |x: f32, w: Pixels, h: f32, color: u32| {
                    window.paint_quad(fill(Bounds::new(point(b.left() + b.size.width * x, b.top()), size(w, px(h))), rgb(color)))
                };
                bar(0.0, b.size.width, 1.0, HAIR);
                if started {
                    bar(0.0, b.size.width * (now / secs).min(1.0), 1.0, GOLD);
                }
                for &at in slips.iter().filter(|&&at| started && at <= reached) {
                    bar((at / secs).min(0.998), px(2.), 8.0, WRONG);
                }
            },
        );
        let words = lane.words.iter().enumerate().map(|(n, w)| {
            // Before the first play the finished text is faintly there; then it's written as it's heard.
            let since = now - w.at;
            let shown = match (started, w.at <= reached) {
                (false, _) => 0.5,
                (true, false) => 0.0,
                // Heard before and not yet this time round: waiting.
                (true, true) => 0.4 + 0.6 * (since / 0.16).clamp(0.0, 1.0),
            };
            let color = match w.mark {
                _ if !started => rgb(SLATE).into(),
                // Gold as it's said, then it settles.
                Mark::Right if since >= 0.0 => mix(GOLD, CREAM, since / 0.6),
                Mark::Right => rgb(CREAM).into(),
                _ => rgb(WRONG).into(),
            };
            let tip: Option<SharedString> = match w.mark {
                Mark::Right => None,
                Mark::Missed => Some("Said, and left out".into()),
                Mark::Wrong if w.said.is_empty() => Some("Not said here".into()),
                Mark::Wrong => Some(format!("Said: {}", w.said).into()),
            };
            // A word left out is placed at the one after it.
            let (from, to) = if w.mark == Mark::Missed { (w.at - 1.1, w.at + 0.5) } else { (w.at - 0.4, w.at + 0.9) };
            div()
                .id(("word", i * 10_000 + n))
                .when(shown > 0.0, |d| {
                    d.cursor_pointer()
                        .rounded(px(4.))
                        .hover(|d| d.bg(rgb(HAIR)))
                        .on_click(cx.listener(move |this, _, _, cx| this.hear(from, to, cx)))
                        .when_some(tip.filter(|_| started), |d, t| d.tooltip(move |_, cx| cx.new(|_| Tip(t.clone())).into()))
                })
                .opacity(shown * if w.mark == Mark::Missed { 0.55 } else { 1.0 })
                .text_color(color)
                .when(w.mark == Mark::Missed, |d| d.line_through())
                .child(SharedString::from(w.text.clone()))
        });
        let score = match lane.wrong {
            0 => "Every word right".to_string(),
            1 => format!("1 wrong of {}", lane.said),
            n => format!("{n} wrong of {}", lane.said),
        };
        div()
            .flex()
            .gap(px(32.))
            .py(px(22.))
            .relative()
            .child(line.absolute().top_0().left_0().right_0().h(px(8.)))
            .child(
                div()
                    .flex_none()
                    .w(px(176.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .id(("lane", i))
                            .cursor_pointer()
                            .text_size(px(15.))
                            .line_height(px(34.))
                            .font_weight(FontWeight::MEDIUM)
                            .hover(|d| d.text_color(rgb(GOLD)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.picking = if this.picking == Some(i) { None } else { Some(i) };
                                cx.notify();
                            }))
                            .child(lane.title.clone()),
                    )
                    .child(label(score).opacity(if over { 1.0 } else { 0.0 })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(7.))
                    .text_size(px(23.))
                    .line_height(px(34.))
                    .children(words),
            )
    }

    fn picker(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let library = self.bench.read(cx).to_hear().clone();
        let rows: Vec<_> = library
            .runs
            .iter()
            .filter(|r| heard(r, self.set.as_deref()))
            .enumerate()
            .map(|(n, r)| {
                let id = r.id.clone();
                let used = self.chosen.contains(&id);
                div()
                    .id(("pick", n))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .text_size(px(14.))
                    .text_color(rgb(if used { DIM } else { CREAM }))
                    .when(!used, |d| {
                        d.cursor_pointer().hover(|d| d.bg(rgb(HAIR))).on_click(cx.listener(move |this, _, _, cx| {
                            this.chosen[i] = id.clone();
                            this.picking = None;
                            this.line_up(cx);
                        }))
                    })
                    .child(SharedString::from(r.title.clone()))
            })
            .collect();
        div()
            .id("picker")
            .occlude()
            .absolute()
            .left(px(56.))
            .bottom(px(84.))
            .w(px(300.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(px(8.))
            .rounded(px(12.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(HAIR))
            .shadow_lg()
            .child(label("Compare with").px(px(14.)).py(px(8.)))
            .children(rows)
    }
}

impl Render for Listen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            window.focus(&self.focus);
        }
        let library = self.bench.read(cx).to_hear().clone();
        let page = div().track_focus(&self.focus).on_key_down(cx.listener(Self::key)).size_full().relative().flex().flex_col().px(px(56.));
        if !self.bench.read(cx).ready {
            return page;
        }
        if (library.sets.is_empty() && library.languages.is_empty()) || self.chosen.is_empty() {
            let (what, next) = if library.sets.is_empty() && library.languages.is_empty() {
                ("Nothing to listen to yet", "Download the test clips and run a model in Models, then hear how it did here.")
            } else {
                ("No results yet", "Run a model in Models, then hear how it did here.")
            };
            return page.justify_center().gap(px(12.)).child(title(what)).child(body(next));
        }
        if let Some(e) = &self.failed {
            return page.justify_center().gap(px(16.)).child(title("That clip wouldn't play")).child(body(e.clone())).child(
                div().flex().child(button("skip", "Next clip", true).on_click(cx.listener(|this, _, _, cx| this.step(1, cx)))),
            );
        }
        let (Some(clip), Some((set, _))) = (&self.clip, self.queue.get(self.at)) else {
            let text = if self.queue.is_empty() && self.loads > 0 { "These models have no clips in common here." } else { "" };
            return page.justify_center().child(body(text));
        };

        let player = &self.bench.read(cx).player;
        if !player.holds(&clip.samples) {
            // Another screen played something of its own. Put ours back where it was.
            player.load(clip.samples.clone(), clip.rate);
            player.seek(self.moment.take().map_or(self.last, |m| m.1));
        }
        if let Some((to, back)) = self.moment && (player.position() >= to || !player.playing()) {
            player.pause();
            player.seek(back);
            self.moment = None;
        }
        let (now, playing, sound) = (player.position(), player.playing(), player.has_output());
        let entrance = self.since.elapsed().as_secs_f32();
        if entrance < 1.0 && !playing {
            window.request_animation_frame();
        }
        if playing {
            if clip.slips.iter().any(|&t| t > self.last && t <= now) {
                player.cue(Cue::Tick);
            }
            window.request_animation_frame();
        }
        // A moment played before the clip has been heard shows only itself.
        self.reached = self.reached.max(now);
        let reached = self.reached;
        let started = playing || now > 0.0 || reached > 0.0;
        let over = started && reached >= clip.secs - 0.05;
        let ended = now >= clip.secs - 0.05;
        self.last = now;

        let peaks = clip.peaks.clone();
        let (share, bounds) = ((now / clip.secs.max(0.01)).min(1.0), self.wave.clone());
        let wave = canvas(
            move |b, _, _| bounds.set(b),
            move |b, _, window, _| {
                let step = b.size.width / peaks.len() as f32;
                for (i, &p) in peaks.iter().enumerate() {
                    let x = (i as f32 + 0.5) / peaks.len() as f32;
                    // It opens from the left, and the sound swells as it passes.
                    let open = 1.0 - (1.0 - ((entrance - x * 0.45) / 0.5).clamp(0.0, 1.0)).powi(3);
                    let near = if playing { (-((x - share) / 0.012).powi(2)).exp() } else { 0.0 };
                    let h = (b.size.height * p * open * (0.88 + 0.12 * near)).max(px(3.));
                    let bar = Bounds::new(point(b.left() + step * i as f32, b.center().y - h / 2.), size(step * 0.55, h));
                    let color = if x <= share { mix(GOLD, CREAM, near * 0.7) } else { rgb(HAIR).into() };
                    window.paint_quad(fill(bar, color).corner_radii(step * 0.27));
                }
            },
        )
        .size_full();

        let title_of = |name: &str| library.set(name).map_or(name.to_string(), |s| s.title.clone());
        let kinds: Vec<_> = std::iter::once(None).chain(library.sets.iter().chain(spoken(&library)).map(|s| Some(s.name.clone()))).enumerate().map(|(i, name)| {
            let on = self.set == name;
            let text = name.as_deref().map_or("Everything".into(), title_of);
            div()
                .id(("kind", i))
                .text_size(px(13.))
                .text_color(rgb(if on { CREAM } else { SLATE }))
                .cursor_pointer()
                .hover(|d| d.text_color(rgb(CREAM)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set = name.clone();
                    this.refresh(cx);
                    this.line_up(cx);
                }))
                .child(SharedString::from(text))
        }).collect();
        let estimated = clip.lanes.iter().any(|l| !l.timed);
        let clock = |s: f32| format!("{}:{:02}", s as u32 / 60, s as u32 % 60);
        let lanes: Vec<_> = clip.lanes.iter().enumerate().map(|(i, l)| self.lane(i, l, clip.secs, now, started, over, cx).into_any_element()).collect();

        page.child(
            div()
                .flex_none()
                .pt(px(26.))
                .flex()
                .items_end()
                .justify_between()
                .child(title(title_of(set)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(26.))
                        .child(
                            label(if self.truth { "Hide what was said" } else { "Show what was said" })
                                .id("truth")
                                .cursor_pointer()
                                .hover(|d| d.text_color(rgb(CREAM)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.truth = !this.truth;
                                    cx.notify();
                                })),
                        )
                        .child(readout(format!("{} / {}", clock(now), clock(clip.secs))).text_color(rgb(SLATE))),
                ),
        )
        .child(
            div().id("wave").flex_none().h(px(150.)).my(px(26.)).cursor_pointer().on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::seek)).child(wave),
        )
        .when(self.truth, |d| {
            d.child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(32.))
                    .pb(px(22.))
                    .child(label("What was said").flex_none().w(px(176.)).line_height(px(27.)))
                    .child(body(clip.truth.clone()).flex_1().min_w_0().text_size(px(17.)).line_height(px(27.))),
            )
        })
        .child(div().id("lanes").flex_1().min_h_0().overflow_y_scroll().children(lanes))
        .child(
            div()
                .flex_none()
                .h(px(76.))
                .flex()
                .items_center()
                .gap(px(10.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .child(button("play", if playing { "Pause" } else if ended { "Play again" } else { "Play" }, true).on_click(cx.listener(|this, _, _, cx| this.toggle(cx))))
                .child(button("next", "Next clip", false).on_click(cx.listener(|this, _, _, cx| this.step(1, cx))))
                .child(div().ml(px(18.)).flex().flex_1().min_w_0().flex_wrap().gap_x(px(16.)).gap_y(px(2.)).children(kinds))
                .when(!sound, |d| d.child(label("No speakers found").text_color(rgb(WRONG))))
                .when(sound && estimated, |d| d.child(label("Word timing is approximate").flex_none())),
        )
        .when_some(self.picking, |d, i| d.child(self.picker(i, cx)))
    }
}

/// Whether a model has takes to hear in this set; in any English one, if none is picked.
fn heard(run: &Run, set: Option<&str>) -> bool {
    match set.filter(|s| languages::is_set(s)) {
        Some(set) => run.takes.contains_key(set),
        None => run.takes.keys().any(|k| !languages::is_set(k)),
    }
}

/// Other languages some model has done.
fn spoken(library: &Library) -> impl Iterator<Item = &Set> {
    library.languages.iter().filter(|s| library.runs.iter().any(|r| r.takes.contains_key(&s.name)))
}

/// Clips of a comfortable length, most disagreement first, taking turns between kinds of speech.
fn rank(library: &bench_core::store::Library, chosen: &[String], only: Option<&str>) -> Vec<(String, usize)> {
    let runs: Vec<_> = chosen.iter().filter_map(|id| library.run(id)).collect();
    let mut by_set: Vec<Vec<(String, usize)>> = Vec::new();
    // "Everything" is everything in English: another language is only played when picked.
    let sets: Vec<_> = only.map_or_else(|| library.sets.iter().collect(), |o| library.set(o).into_iter().collect());
    for set in sets {
        let scorer = Scorer::of(&set.name);
        let mut clips: Vec<(usize, usize)> = set
            .refs
            .iter()
            .enumerate()
            .filter(|(_, r)| fit_to_show(&r.text))
            .filter_map(|(i, r)| {
                let takes: Option<Vec<_>> = runs.iter().map(|run| run.take(&set.name, &r.file)).collect();
                let takes = takes?;
                let secs = takes.first()?.secs;
                let said = scorer.words(&r.text);
                if !(4.0..=20.0).contains(&secs) || said.len() < 6 {
                    return None;
                }
                let wrong: Vec<usize> = takes.iter().map(|t| scorer.errors(&said, &scorer.words(&t.text))).collect();
                Some((i, wrong.iter().max()? - wrong.iter().min()?))
            })
            .collect();
        clips.sort_by_key(|&(i, spread)| (std::cmp::Reverse(spread), i));
        by_set.push(clips.into_iter().map(|(i, _)| (set.name.clone(), i)).collect());
    }
    let longest = by_set.iter().map(Vec::len).max().unwrap_or(0);
    (0..longest).flat_map(|i| by_set.iter().filter_map(move |s| s.get(i).cloned())).collect()
}

type Loaded = (Clip, Arc<Vec<f32>>, u32);

fn read(library: &bench_core::store::Library, chosen: &[String], set: &str, index: usize) -> Result<Loaded, String> {
    let set = library.set(set).ok_or("That set of clips is gone.")?;
    let r = set.refs.get(index).ok_or("That clip is gone.")?;
    let (samples, rate) = bench_core::read_audio(&set.dir.join(&r.file))?;
    let pace = Pace::of(&samples, rate);
    let scorer = Scorer::of(&set.name);
    let said = scorer.words(&r.text);
    let lanes: Vec<Lane> = chosen
        .iter()
        .filter_map(|id| {
            let run = library.run(id)?;
            let take = run.take(&set.name, &r.file)?;
            let (words, timed) = marks::words(scorer, &said, take, &pace);
            Some(Lane {
                title: run.title.clone().into(),
                wrong: scorer.errors(&said, &scorer.words(&take.text)),
                said: said.len(),
                words,
                timed,
            })
        })
        .collect();
    let slips = lanes.iter().flat_map(|l| l.words.iter().filter(|w| w.mark != Mark::Right).map(|w| w.at)).collect();
    // The loudest moment in each slice, scaled so the loudest of all fills the height.
    let slice = samples.len().div_ceil(190).max(1);
    let mut peaks: Vec<f32> = samples.chunks(slice).map(|c| c.iter().fold(0.0f32, |m, x| m.max(x.abs()))).collect();
    let top = peaks.iter().copied().fold(0.001, f32::max);
    peaks.iter_mut().for_each(|p| *p = (*p / top).powf(0.8));
    let secs = samples.len() as f32 / rate as f32;
    let samples = Arc::new(samples);
    Ok((Clip { samples: samples.clone(), rate, peaks, secs, lanes, slips, truth: r.text.clone().into() }, samples, rate))
}
