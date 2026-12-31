//! Two transcripts with no names on them: which is better?

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use bench_core::compare::{self, Dice, Lean, Mark, Pick, Tally, Trial, Vote};
use bench_core::store::Library;
use gpui::{
    AnyElement, Bounds, Context, Div, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Render, SharedString, Stateful, Window, canvas, div, point, prelude::*, px, rgb, size,
};

use crate::bench::{Bench, Go};
use crate::shell::Screen;
use crate::results::{Playing, Sound, play_button, words};
use crate::theme::*;

/// The clip being judged. Nothing here reaches the screen by name until there's a pick.
struct Round {
    library: Arc<Library>,
    trial: Trial,
    path: PathBuf,
    pick: Option<Pick>,
    /// What each got wrong, worked out with the clip so the answer shows at once.
    marks: [Vec<Mark>; 2],
    /// How many words each got wrong, and how many were said, as Results counts them.
    wrong: [usize; 2],
    said: usize,
}

enum Stage {
    Start,
    Dealing,
    Round(Box<Round>),
    /// No clip left to judge.
    Done,
}

pub struct Blind {
    bench: Entity<Bench>,
    sound: Entity<Sound>,
    focus: FocusHandle,
    /// Model ids, None for any.
    pair: (Option<String>, Option<String>),
    stage: Stage,
    votes: Vec<Vote>,
    /// Where those are kept: beside the clips they're about.
    kept: PathBuf,
    failed: Option<String>,
}

impl Blind {
    pub fn new(bench: Entity<Bench>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&bench, |b: &mut Blind, _, cx| b.refresh(cx)).detach();
        let sound = cx.new(|_| Sound::new(bench.clone()));
        cx.observe(&sound, |_, _, cx| cx.notify()).detach();
        let mut this = Blind {
            bench,
            sound,
            focus: cx.focus_handle(),
            pair: (None, None),
            stage: Stage::Start,
            votes: Vec::new(),
            kept: PathBuf::new(),
            failed: None,
        };
        this.refresh(cx);
        this
    }

    /// Start afresh when the clips are other ones: the examples, or the person's own after them.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let root = self.bench.read(cx).to_judge().root.clone();
        if !self.bench.read(cx).ready || self.kept == root {
            return;
        }
        (self.kept, self.votes, self.pair, self.stage, self.failed) = (root.clone(), Vec::new(), (None, None), Stage::Start, None);
        cx.spawn(async move |this, cx| {
            let from = root.clone();
            let votes = cx.background_executor().spawn(async move { compare::votes(&from) }).await;
            let _ = this.update(cx, |b, cx| {
                if b.kept == root {
                    // Before any made since.
                    b.votes.splice(0..0, votes);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Deal the next clip and play it.
    fn next(&mut self, cx: &mut Context<Self>) {
        self.bench.read(cx).player.pause();
        self.stage = Stage::Dealing;
        cx.notify();
        let library = self.bench.read(cx).to_judge().clone();
        let find = |id: &Option<String>| id.as_ref().and_then(|id| library.runs.iter().position(|r| r.id == *id));
        let (pair, votes) = ((find(&self.pair.0), find(&self.pair.1)), self.votes.clone());
        cx.spawn(async move |this, cx| {
            let round = cx
                .background_executor()
                .spawn(async move {
                    let trial = compare::deal(&library, pair, &votes, &mut Dice::new())?;
                    let set = &library.sets[trial.set];
                    let clip = &set.refs[trial.clip];
                    let marks = [trial.a, trial.b].map(|r| {
                        let heard = library.runs[r].take(&set.name, &clip.file).map_or("", |t| &t.text);
                        compare::marks(compare::Scorer::of(&set.name), &clip.text, heard)
                    });
                    let scorer = compare::Scorer::of(&set.name);
                    let said = scorer.words(&clip.text);
                    let wrong = [trial.a, trial.b].map(|r| {
                        let heard = library.runs[r].take(&set.name, &clip.file).map_or("", |t| &t.text);
                        scorer.errors(&said, &scorer.words(heard))
                    });
                    let said = said.len();
                    let path = set.dir.join(&clip.file);
                    Some(Round { trial, path, pick: None, marks, wrong, said, library: library.clone() })
                })
                .await;
            let _ = this.update(cx, |b, cx| {
                // Left for the start meanwhile.
                if !matches!(b.stage, Stage::Dealing) {
                    return;
                }
                b.stage = match round {
                    Some(round) => {
                        b.sound.update(cx, |s, cx| s.load(&round.path, true, cx));
                        Stage::Round(Box::new(round))
                    }
                    None => Stage::Done,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        let Stage::Round(round) = &mut self.stage else { return };
        if round.pick.is_some() {
            return;
        }
        round.pick = Some(pick);
        let (library, t) = (&round.library, &round.trial);
        let vote = Vote {
            at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            set: library.sets[t.set].name.clone(),
            file: library.sets[t.set].refs[t.clip].file.clone(),
            a: library.runs[t.a].id.clone(),
            b: library.runs[t.b].id.clone(),
            pick,
        };
        self.votes.push(vote.clone());
        let root = library.root.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { compare::vote(&root, &vote) }).await;
            let _ = this.update(cx, |b, cx| {
                b.failed = done.err().map(|e| format!("Couldn't save your answer: {e}"));
                cx.notify();
            });
        })
        .detach();
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let held = &e.keystroke.modifiers;
        if e.is_held || held.control || held.alt || held.platform {
            return;
        }
        let (judged, path) = match &self.stage {
            Stage::Round(r) => (r.pick.is_some(), Some(r.path.clone())),
            _ => (false, None),
        };
        match (e.keystroke.key.as_str(), path) {
            ("1", Some(_)) => self.pick(Pick::A, cx),
            ("2", Some(_)) => self.pick(Pick::B, cx),
            ("3", Some(_)) => self.pick(Pick::Same, cx),
            ("space", Some(_)) if judged => self.next(cx),
            ("space", Some(path)) => self.sound.update(cx, |s, cx| s.toggle(&path, cx)),
            ("space", None) if matches!(self.stage, Stage::Start) && self.ready(cx) => self.next(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Two different models, or any.
    fn ready(&self, cx: &Context<Self>) -> bool {
        self.bench.read(cx).to_judge().runs.len() > 1 && (self.pair.0.is_none() || self.pair.0 != self.pair.1)
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.bench.read(cx).player.pause();
        self.stage = Stage::Start;
        cx.notify();
    }

    fn name(&self, id: &str, cx: &Context<Self>) -> String {
        self.bench.read(cx).to_judge().run(id).map_or(id.to_string(), |r| r.title.clone())
    }

    /// How the answers stand, in words: only shown where it can't give a clip away.
    fn tally(&self, first: &str, second: &str, cx: &Context<Self>) -> Div {
        let t = Tally::of(&self.votes, first, second);
        let (x, y) = (self.name(first, cx), self.name(second, cx));
        let so_far = match t.lean() {
            Lean::First => format!("You prefer {x}"),
            Lean::Second => format!("You prefer {y}"),
            Lean::Neither => "You have no favourite".into(),
            Lean::NotYet => "Not enough to say yet".into(),
        };
        let count = |n: u32, what: String| div().flex().items_baseline().gap(px(8.)).child(readout(n.to_string())).child(label(what));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(17.)).font_weight(FontWeight::MEDIUM).child(so_far))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(24.))
                    .gap_y(px(4.))
                    .child(count(t.first, x))
                    .child(count(t.second, y))
                    .child(count(t.same, "the same".into()))
                    .child(label(format!("{} judged", t.count()))),
            )
    }

    fn start(&self, cx: &mut Context<Self>) -> AnyElement {
        let library = self.bench.read(cx).to_judge().clone();
        if !self.bench.read(cx).ready {
            return div().into_any_element();
        }
        if library.runs.len() < 2 {
            return div()
                .p(px(48.))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(10.))
                .child(title("Blind test"))
                .child(body("This needs two models that have written down the same clips. Run them from Models first."))
                .child(button("to-models", "Go to Models", true).mt(px(14.)).on_click(cx.listener(|b, _, _, cx| b.bench.update(cx, |_, cx| cx.emit(Go(Screen::Models))))))
                .into_any_element();
        }
        let side = |first: bool, cx: &mut Context<Self>| {
            let now = if first { &self.pair.0 } else { &self.pair.1 };
            let options = std::iter::once((None, "Any model".to_string())).chain(library.runs.iter().filter(|r| library.sets.iter().any(|s| r.takes.contains_key(&s.name))).map(|r| (Some(r.id.clone()), r.title.clone())));
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label(if first { "One model" } else { "Against" }))
                .child(
                    div().id(if first { "one" } else { "against" }).flex_1().min_h_0().overflow_y_scroll().children(options.enumerate().map(
                        |(i, (id, name))| {
                            let on = *now == id;
                            div()
                                .id((if first { "one-model" } else { "other-model" }, i))
                                .py(px(5.))
                                .text_size(px(16.))
                                .text_color(rgb(if on { CREAM } else { SLATE }))
                                .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                                .hover(|d| d.text_color(rgb(CREAM)))
                                .cursor_pointer()
                                .on_click(cx.listener(move |b, _, _, cx| {
                                    *(if first { &mut b.pair.0 } else { &mut b.pair.1 }) = id.clone();
                                    cx.notify();
                                }))
                                .child(name)
                        },
                    )),
                )
        };
        let ready = self.ready(cx);
        let so_far = match (&self.pair.0, &self.pair.1) {
            (Some(x), Some(y)) if x != y => self.tally(x, y, cx),
            (Some(_), Some(_)) => body("Those are the same model. Choose another for one side."),
            _ if self.votes.is_empty() => body("Your answers add up here."),
            _ => {
                let picked = compare::picked(&self.votes);
                let sure = picked.iter().all(|p| p.2 >= 10);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(17.)).font_weight(FontWeight::MEDIUM).child(if sure { "Your picks so far" } else { "Not enough to say yet" }))
                    .child(label(format!("{} judged", self.votes.len())))
                    .children(picked.into_iter().take(8).map(|(id, won, of)| {
                        div()
                            .flex()
                            .justify_between()
                            .gap(px(16.))
                            .child(div().text_size(px(14.)).text_color(rgb(SLATE)).child(self.name(id.as_str(), cx)))
                            .child(readout(format!("{won} of {of}")).flex_none())
                    }))
            }
        };
        div()
            .size_full()
            .p(px(48.))
            .flex()
            .flex_col()
            .gap(px(36.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(title("Blind test"))
                    .child(
                        body("Hear a clip, read what two models made of it and pick the one you'd rather have. You find out which was which afterwards.")
                            .max_w(px(560.)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(48.))
                    .child(side(true, cx))
                    .child(side(false, cx))
                    .child(
                        div()
                            .w(px(320.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap(px(32.))
                            .child(so_far)
                            .children(self.failed.clone().map(|e| label(e).text_color(rgb(WRONG))))
                            .child(div().flex().child(if ready {
                                button("start", "Start", true).on_click(cx.listener(|b, _, _, cx| b.next(cx)))
                            } else {
                                button("start", "Start", false).opacity(0.4).cursor_default()
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The clip as a line of sound: gold where it has been. Click to move.
    fn wave(&self, state: Playing, cx: &mut Context<Self>) -> impl IntoElement {
        let through = match state {
            Playing::Yes(t) | Playing::Paused(t) => t,
            _ => 0.0,
        };
        let peaks = if state == Playing::Loading { Default::default() } else { self.sound.read(cx).peaks.clone() };
        let place: Rc<Cell<Bounds<Pixels>>> = Default::default();
        let kept = place.clone();
        div()
            .id("wave")
            .flex_1()
            .h(px(56.))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |b, e: &MouseDownEvent, _, cx| {
                    let bounds = place.get();
                    let through = f32::from(e.position.x - bounds.origin.x) / f32::from(bounds.size.width).max(1.0);
                    b.sound.update(cx, |s, cx| s.seek(through, cx));
                }),
            )
            .child(
                canvas(
                    move |bounds, _, _| kept.set(bounds),
                    move |bounds, _, window, _| {
                        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                        let step = w / peaks.len().max(1) as f32;
                        for (i, p) in peaks.iter().enumerate() {
                            let tall = (p * h).max(2.0);
                            let bar = Bounds::new(
                                bounds.origin + point(px(i as f32 * step), px((h - tall) / 2.0)),
                                size(px((step * 0.5).max(1.0)), px(tall)),
                            );
                            let played = (i as f32 + 0.5) / (peaks.len() as f32) < through;
                            window.paint_quad(gpui::fill(bar, rgb(if played { GOLD } else { DIM })).corner_radii(px(1.)));
                        }
                    },
                )
                .size_full(),
            )
    }

    fn round(&self, round: &Round, cx: &mut Context<Self>) -> AnyElement {
        let (library, t) = (&round.library, &round.trial);
        let set = &library.sets[t.set];
        let clip = &set.refs[t.clip];
        let state = self.sound.read(cx).state(&round.path, cx);
        let judged = round.pick.is_some();
        let hint = |b: Stateful<Div>, key: &'static str| {
            b.child(div().ml(px(10.)).font_family(MONO).text_size(px(11.)).opacity(0.6).child(key))
        };

        // Until the pick both sides are laid out alike, and say only A or B.
        let side = |i: usize, cx: &mut Context<Self>| {
            let (letter, run, pick) = [("A", t.a, Pick::A), ("B", t.b, Pick::B)][i];
            let run = &library.runs[run];
            let heard = run.take(&set.name, &clip.file).map(|k| k.text.trim()).unwrap_or_default();
            let wrong = round.wrong[i];
            let head: SharedString = if judged { run.title.clone().into() } else { letter.into() };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(14.))
                        .h(px(30.))
                        .child(div().text_size(px(20.)).font_weight(FontWeight::MEDIUM).child(head))
                        .when(judged, |d| {
                            d.child(label(match round.pick {
                                Some(p) if p == pick => format!("{letter}, your pick"),
                                _ => letter.to_string(),
                            }))
                        }),
                )
                .child(if judged {
                    words(&round.marks[i], 22.)
                } else {
                    div().text_size(px(26.)).line_height(px(39.)).child(if heard.is_empty() {
                        div().text_color(rgb(SLATE)).child("Nothing at all")
                    } else {
                        div().child(heard.to_string())
                    })
                })
                .child(if judged {
                    let said = round.said;
                    label(if wrong == 0 { "No mistakes".into() } else { format!("{wrong} wrong in {said} words") }).into_any_element()
                } else {
                    let (id, key) = [("a", "1"), ("b", "2")][i];
                    div()
                        .flex()
                        .pt(px(8.))
                        .child(
                            hint(button(id, format!("{letter} is better"), false), key)
                                .on_click(cx.listener(move |b, _, _, cx| b.pick(pick, cx))),
                        )
                        .into_any_element()
                })
        };
        let (a, b) = (side(0, cx), side(1, cx));
        let (first, second) = {
            // The same way round every time, not as A and B fell.
            let (x, y) = (library.runs[t.a].id.as_str(), library.runs[t.b].id.as_str());
            if self.pair.1.as_deref() == Some(x) || self.pair.0.as_deref() == Some(y) || (self.pair.0.as_deref() != Some(x) && self.pair.1.as_deref() != Some(y) && y < x) { (y, x) } else { (x, y) }
        };
        let path = round.path.clone();
        div()
            .id("round")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .p(px(48.))
                    .flex()
                    .flex_col()
                    .gap(px(40.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(24.))
                            .child(play_button("play", state, 56.).on_click(cx.listener(move |b, _, _, cx| b.sound.update(cx, |s, cx| s.toggle(&path, cx)))))
                            .child(self.wave(state, cx))
                            .child(
                                div()
                                    .w(px(150.))
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(label(set.title.clone()))
                                    .child(
                                        label("Stop here")
                                            .id("stop")
                                            .cursor_pointer()
                                            .hover(|d| d.text_color(rgb(CREAM)))
                                            .on_click(cx.listener(|b, _, _, cx| b.back(cx))),
                                    ),
                            ),
                    )
                    .when(state == Playing::Failed, |d| d.child(label("This clip couldn't be played").text_color(rgb(WRONG))))
                    .when(!self.bench.read(cx).player.has_output(), |d| d.child(label("There's no sound on this computer right now")))
                    .when(judged, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(label("What was said"))
                                .child(div().text_size(px(20.)).line_height(px(31.)).child(clip.text.clone())),
                        )
                    })
                    .child(div().flex().gap(px(40.)).child(a).child(div().w(px(1.)).flex_none().bg(rgb(HAIR))).child(b))
                    .child(if judged {
                        div()
                            .flex()
                            .items_end()
                            .justify_between()
                            .gap(px(32.))
                            .pt(px(24.))
                            .border_t_1()
                            .border_color(rgb(HAIR))
                            .child(self.tally(first, second, cx))
                            .child(hint(button("next", "Next clip", true), "space").on_click(cx.listener(|b, _, _, cx| b.next(cx))))
                    } else {
                        div().flex().justify_center().child(
                            hint(button("same", "About the same", false), "3").on_click(cx.listener(|b, _, _, cx| b.pick(Pick::Same, cx))),
                        )
                    })
                    .children(self.failed.clone().map(|e| label(e).text_color(rgb(WRONG)))),
            )
            .into_any_element()
    }
}

impl Render for Blind {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only drawn while it's the open screen, and nothing else on it takes keys.
        if !self.focus.is_focused(window) {
            window.focus(&self.focus);
        }
        if self.bench.read(cx).player.playing() {
            window.request_animation_frame();
        }
        let open = match &self.stage {
            Stage::Start => self.start(cx),
            Stage::Dealing => div().p(px(48.)).child(body("Finding a clip.")).into_any_element(),
            Stage::Round(round) => self.round(round, cx),
            Stage::Done => div()
                .p(px(48.))
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(title("Nothing left to judge"))
                .child(body("You've been through every clip where these two say something different, or they have no clips in common."))
                .child(div().flex().child(button("again", "Choose others", true).on_click(cx.listener(|b, _, _, cx| b.back(cx)))))
                .into_any_element(),
        };
        div().size_full().track_focus(&self.focus).on_key_down(cx.listener(Self::key)).child(open)
    }
}
