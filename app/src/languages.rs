//! How models do in languages other than English: every one side by side, or one language
//! closely. A tab of Results, never mixed with the English numbers.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use bench_core::compare::{Call, Mistake, Scores, Versus, View};
use bench_core::job::{Event, Job};
use bench_core::languages::{self, CLIPS, Claim, LANGUAGES, Language};
use bench_core::store::Library;
use bench_core::{custom, models};
use gpui::{AnyElement, Context, Div, Entity, IntoElement, Render, Window, div, prelude::*, px, relative, rgb};

use crate::bench::Bench;
use crate::results::{Playing, Sound, heading, play_button, plural, progress, words};
use crate::theme::*;

struct Data {
    library: Arc<Library>,
    scores: Scores,
    /// In the order of `LANGUAGES`.
    pages: Vec<Page>,
    /// The languages here all together, over the models that have done every one.
    all: View,
}

struct Page {
    language: &'static Language,
    here: bool,
    view: View,
    /// Each model in the view against the first.
    gaps: Vec<Option<Versus>>,
    /// Models that speak it and haven't done all its clips.
    waiting: Vec<Waiting>,
    not_for: Vec<String>,
    /// Models that don't say.
    unsaid: Vec<String>,
}

struct Waiting {
    id: String,
    title: String,
    done: usize,
    /// To download first, if it isn't here.
    mb: Option<u32>,
}

/// One download or run at a time.
struct Busy {
    job: Job,
    code: &'static str,
    /// The model running, or nothing for clips on their way.
    model: Option<String>,
    doing: String,
    part: f32,
}

pub struct Languages {
    bench: Entity<Bench>,
    sound: Entity<Sound>,
    data: Option<Arc<Data>>,
    counting: Option<Arc<Library>>,
    /// Which of `LANGUAGES`; None for all of them.
    open: Option<usize>,
    chosen: Option<usize>,
    worst: Option<Vec<Mistake>>,
    /// Drops answers to a question no longer asked.
    asked: usize,
    more: bool,
    busy: Option<Busy>,
    trouble: Option<(&'static str, String)>,
}

impl Languages {
    pub fn new(bench: Entity<Bench>, cx: &mut Context<Self>) -> Self {
        cx.observe(&bench, |_, _, cx| cx.notify()).detach();
        let sound = cx.new(|_| Sound::new(bench.clone()));
        cx.observe(&sound, |_, _, cx| cx.notify()).detach();
        Languages {
            bench,
            sound,
            data: None,
            counting: None,
            open: None,
            chosen: None,
            worst: None,
            asked: 0,
            more: false,
            busy: None,
            trouble: None,
        }
    }

    fn count(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).library.clone();
        if self.counting.as_ref().is_some_and(|l| Arc::ptr_eq(l, &library)) {
            return;
        }
        self.counting = Some(library.clone());
        cx.spawn(async move |this, cx| {
            let counted = library.clone();
            let data = cx.background_executor().spawn(async move { Arc::new(read(counted)) }).await;
            let _ = this.update(cx, |l, cx| {
                if !l.counting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &library)) {
                    return;
                }
                let id = l.data.as_ref().zip(l.chosen).map(|(d, r)| d.scores.runs[r].id.clone());
                l.chosen = id.and_then(|id| data.scores.runs.iter().position(|r| r.id == id));
                l.data = Some(data);
                l.settle(cx);
            });
        })
        .detach();
    }

    /// After any change: a model of this page chosen, and its mistakes found.
    fn settle(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        (self.worst, self.more) = (None, false);
        self.asked += 1;
        let (Some(data), Some(open)) = (self.data.clone(), self.open) else { return };
        let view = &data.pages[open].view;
        let there = self.chosen.filter(|r| view.models.iter().any(|m| m.run == *r));
        self.chosen = there.or(view.models.first().map(|m| m.run));
        let Some(run) = self.chosen else { return };
        let asked = self.asked;
        cx.spawn(async move |this, cx| {
            let find = async move { data.scores.worst(&data.library, run, &data.pages[open].view.columns, 12) };
            let worst = cx.background_executor().spawn(find).await;
            let _ = this.update(cx, |l, cx| {
                if l.asked == asked {
                    l.worst = Some(worst);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start(&mut self, code: &'static str, model: Option<String>, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.trouble = None;
        let started = match &model {
            Some(id) => Job::run(id, &[&format!("fleurs-{code}")], false),
            None => Job::fetch_language(code),
        };
        match started {
            Ok((job, events)) => {
                self.busy = Some(Busy { job, code, model, doing: "Starting".into(), part: 0.0 });
                self.follow(events, cx);
            }
            Err(e) => self.trouble = Some((code, e)),
        }
        cx.notify();
    }

    fn follow(&mut self, from: Receiver<Event>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let over = this.update(cx, |l, cx| {
                    loop {
                        let event = match from.try_recv() {
                            Ok(event) => Some(event),
                            Err(TryRecvError::Disconnected) => None,
                            Err(TryRecvError::Empty) => return false,
                        };
                        cx.notify();
                        if l.hear(event, cx) {
                            return true;
                        }
                    }
                });
                if over.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Whether that was the last of it.
    fn hear(&mut self, event: Option<Event>, cx: &mut Context<Self>) -> bool {
        let Some(busy) = &mut self.busy else { return true };
        let mb = |b: u64| b as f32 / 1e6;
        match event {
            Some(Event::Downloading { done, total: Some(total), .. }) if done >= total => (busy.doing, busy.part) = ("Unpacking".into(), 1.0),
            Some(Event::Downloading { done, total: Some(total), .. }) => {
                (busy.doing, busy.part) = (format!("Downloading, {:.0} of {:.0} MB", mb(done), mb(total)), done as f32 / total as f32);
            }
            Some(Event::Downloading { done, .. }) => busy.doing = format!("Downloading, {:.0} MB so far", mb(done)),
            Some(Event::Loading { .. }) => (busy.doing, busy.part) = ("Loading the model".into(), 0.0),
            Some(Event::Clip { done, total, .. }) => {
                (busy.doing, busy.part) = (format!("Clip {done} of {total}"), done as f32 / total.max(1) as f32);
            }
            ended => {
                if let Some(Event::Failed { message, .. }) = ended {
                    self.trouble = Some((busy.code, message));
                }
                self.busy = None;
                self.bench.update(cx, |b, cx| b.reload(cx));
                return true;
            }
        }
        false
    }
}

fn read(library: Arc<Library>) -> Data {
    let scores = Scores::languages(&library);
    let root = &library.root;
    // Every model there is: Heyra's, the person's own, and any that has results.
    let mut known: Vec<(String, String, Option<Vec<String>>, Option<Option<u32>>)> = Vec::new();
    for m in models::list() {
        let get = m.find(root).is_none().then_some(m.mb);
        known.push((m.id, m.name, Some(m.languages), Some(get)));
    }
    for c in custom::list(root) {
        let claims = languages::claims(root, &c.id, Some(&c.dir(root)));
        let can = c.here(root).then_some(None);
        known.push((c.id, c.name, claims, can));
    }
    for r in &library.runs {
        if !known.iter().any(|k| k.0 == r.id) {
            known.push((r.id.clone(), r.title.clone(), r.languages.clone(), None));
        }
    }
    let page = |language: &'static Language| {
        let column = scores.columns.iter().position(|c| c.set == language.set());
        let view = column.map(|c| scores.view(&[c])).unwrap_or_default();
        let first = view.models.first().map(|m| m.run);
        let gaps = view.models.iter().map(|m| first.filter(|f| *f != m.run).and_then(|f| scores.versus(m.run, f, &view.columns))).collect();
        let (mut waiting, mut not_for, mut unsaid) = (Vec::new(), Vec::new(), Vec::new());
        for (id, title, claims, can) in &known {
            match languages::claim(claims.as_deref(), language) {
                Claim::No => not_for.push(title.clone()),
                Claim::Unsaid => unsaid.push(title.clone()),
                Claim::Yes => {
                    let done = library.run(id).and_then(|r| r.takes.get(&language.set())).map_or(0, Vec::len);
                    let of = library.set(&language.set()).map_or(0, |s| s.refs.len());
                    if let (Some(get), true) = (can, done < of) {
                        waiting.push(Waiting { id: id.clone(), title: title.clone(), done, mb: *get });
                    }
                }
            }
        }
        Page { language, here: column.is_some(), view, gaps, waiting, not_for, unsaid }
    };
    let pages = LANGUAGES.iter().map(page).collect();
    let every: Vec<usize> = (0..scores.columns.len()).collect();
    let all = scores.view(&every);
    Data { library, scores, pages, all }
}

/// "a, b and c", or the first few and how many more.
fn listed(names: &[String]) -> String {
    const MOST: usize = 5;
    match names {
        [] => String::new(),
        [one] => one.clone(),
        many if many.len() > MOST + 1 => format!("{} and {} more", many[..MOST].join(", "), many.len() - MOST),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// How a model stands beside the best, in words.
fn verdict(gap: Option<&Versus>) -> String {
    let Some(v) = gap else { return "Fewest mistakes".into() };
    match v.call() {
        Call::Worse => format!("Behind, likely by {:.1} to {:.1}", v.low, v.high),
        Call::TooFew => "Too few clips to say".into(),
        _ => "Too close to call".into(),
    }
}

impl Languages {
    fn list(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let row = |i: usize, name: &'static str, note: String, open: Option<usize>, cx: &mut Context<Self>| {
            let on = self.open == open;
            div()
                .id(("language", i))
                .flex()
                .items_baseline()
                .justify_between()
                .py(px(9.))
                .text_size(px(16.))
                .text_color(rgb(if on { CREAM } else { SLATE }))
                .hover(|d| d.text_color(rgb(CREAM)))
                .cursor_pointer()
                .on_click(cx.listener(move |l, _, _, cx| {
                    l.open = open;
                    l.settle(cx);
                }))
                .child(name)
                .child(label(note).text_color(rgb(DIM)))
        };
        let mut rows = vec![row(0, "Side by side", String::new(), None, cx)];
        for (i, p) in data.pages.iter().enumerate() {
            let note = match (&self.busy, p.here) {
                (Some(b), _) if b.code == p.language.code => format!("{:.0}%", b.part * 100.0),
                (_, false) => format!("{:.0} MB", p.language.bytes as f32 / 1e6),
                _ => String::new(),
            };
            rows.push(row(i + 1, p.language.name, note, Some(i), cx));
        }
        div().w(px(190.)).flex_none().flex().flex_col().children(rows)
    }

    /// Every language beside the others.
    fn together(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let pages: Vec<(usize, &Page)> = data.pages.iter().enumerate().filter(|(_, p)| !p.view.models.is_empty()).collect();
        let panel = div().flex_1().min_w_0().flex().flex_col();
        if pages.is_empty() {
            let say = if data.pages.iter().any(|p| p.here) {
                "The clips are here. Pick a language and run a model that speaks it."
            } else {
                "See how models do in German, French, Spanish, Italian, Polish and Ukrainian. Pick one to get its clips."
            };
            return panel.gap(px(8.)).child(heading("Nothing here yet")).child(body(say));
        }
        // An average over fewer languages than the rest would pass for the same thing.
        let average = pages.len() > 1 && pages.len() == data.scores.columns.len();
        let mean = |run: usize| data.all.models.iter().position(|m| m.run == run).filter(|_| average);
        let mut runs: Vec<usize> = Vec::new();
        for m in pages.iter().flat_map(|(_, p)| &p.view.models) {
            if !runs.contains(&m.run) {
                runs.push(m.run);
            }
        }
        runs.sort_by_key(|r| mean(*r).unwrap_or(usize::MAX));
        let cell = || div().w(px(84.)).flex_none().flex().justify_end();
        let number = |rate: f32, lead: bool| readout(format!("{rate:.1}")).text_size(px(15.)).text_color(rgb(if lead { CREAM } else { DIM }));
        let head = div()
            .flex()
            .items_end()
            .pb(px(10.))
            .child(div().flex_1())
            .children(pages.iter().map(|&(i, p)| {
                cell().child(
                    label(p.language.name)
                        .id(("open", i))
                        .cursor_pointer()
                        .hover(|d| d.text_color(rgb(CREAM)))
                        .on_click(cx.listener(move |l, _, _, cx| {
                            l.open = Some(i);
                            l.settle(cx);
                        })),
                )
            }))
            .when(average, |d| d.child(cell().w(px(96.)).child(label("Average"))));
        let rows = runs.iter().map(|&run| {
            let place = mean(run);
            let note = place.and_then(|i| match i {
                0 if data.all.models.len() > 1 => Some("Fewest mistakes on average"),
                i if i > 0 && data.all.models[i].near_best => Some("Too close to the best to call"),
                _ => None,
            });
            div()
                .flex()
                .items_center()
                .h(px(58.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(15.)).line_height(px(21.)).child(data.scores.runs[run].title.clone()))
                        .children(note.map(label)),
                )
                .children(pages.iter().map(|(_, p)| {
                    let at = p.view.models.iter().position(|m| m.run == run);
                    cell().child(match at {
                        Some(i) => number(p.view.models[i].rate, i == 0 || p.view.models[i].near_best),
                        None => label("–").text_color(rgb(DIM)),
                    })
                }))
                .when(average, |d| {
                    d.child(cell().w(px(96.)).child(match place {
                        Some(i) => number(data.all.models[i].rate, i == 0 || data.all.models[i].near_best),
                        None => label("–").text_color(rgb(DIM)),
                    }))
                })
        });
        panel
            .child(heading("Words wrong in every 100"))
            .child(
                body("Bright numbers are the fewest mistakes in that language, or too close to it to call. Dim ones are clearly behind.")
                    .pt(px(6.))
                    .pb(px(26.)),
            )
            .child(head)
            .children(rows)
            .child(Self::source().pt(px(22.)))
    }

    fn source() -> Div {
        label("People reading aloud, from Google's FLEURS recordings, CC BY 4.0. None of this counts toward the English results.").text_color(rgb(DIM))
    }

    fn page(&self, data: &Data, page: &Page, cx: &mut Context<Self>) -> Div {
        let (code, name) = (page.language.code, page.language.name);
        let panel = div().flex_1().min_w_0().flex().flex_col();
        let trouble = self.trouble.as_ref().filter(|t| t.0 == code).map(|t| body(sentence(&t.1)).pt(px(16.)).text_color(rgb(WRONG)));
        let stop = || {
            button("stop", "Stop", false).on_click(cx.listener(|l, _, _, cx| {
                if let Some(busy) = &mut l.busy {
                    busy.doing = "Stopping".into();
                    busy.job.stop();
                    cx.notify();
                }
            }))
        };
        let quiet = |b: gpui::Stateful<Div>| b.opacity(0.4).cursor_default();
        if !page.here {
            let mine = self.busy.as_ref().filter(|b| b.code == code && b.model.is_none());
            let get = button("get", format!("Get the {name} clips"), true);
            let get = if self.busy.is_some() { quiet(get) } else { get.on_click(cx.listener(move |l, _, _, cx| l.start(code, None, cx))) };
            return panel
                .child(heading(name).text_size(px(24.)))
                .child(
                    body(format!(
                        "{CLIPS} recordings of people reading aloud, {:.0} MB to download from Hugging Face. They come from Google's FLEURS, under CC BY 4.0.",
                        page.language.bytes as f32 / 1e6
                    ))
                    .max_w(px(520.))
                    .pt(px(8.))
                    .pb(px(24.)),
                )
                .child(match mine {
                    Some(b) => div().max_w(px(520.)).flex().items_end().gap(px(24.)).child(going(b).flex_1()).child(stop()),
                    None => div().flex().child(get),
                })
                .children(trouble);
        }
        // The best of one is nothing to say.
        let alone = page.view.models.len() == 1;
        let most = page.view.models.iter().map(|m| m.rate).fold(1.0f32, f32::max);
        let rows = page.view.models.iter().zip(&page.gaps).map(|(m, gap)| {
            let (run, on) = (m.run, self.chosen == Some(m.run));
            let color = if on { CREAM } else { SLATE };
            div()
                .id(("model", run))
                .py(px(14.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .flex()
                .items_center()
                .gap(px(24.))
                .text_color(rgb(color))
                .hover(|d| d.text_color(rgb(CREAM)))
                .cursor_pointer()
                .on_click(cx.listener(move |l, _, _, cx| {
                    l.chosen = Some(run);
                    l.settle(cx);
                }))
                .child(div().w(px(250.)).flex_none().text_size(px(16.)).child(data.scores.runs[run].title.clone()))
                .child(
                    div()
                        .flex_1()
                        .h(px(4.))
                        .child(div().h_full().rounded_r(px(2.)).bg(rgb(if on { CREAM } else { DIM })).w(relative((m.rate / most).max(0.004)))),
                )
                .child(readout(format!("{:.1}", m.rate)).text_size(px(17.)).text_color(rgb(color)).w(px(48.)).flex().justify_end())
                .child(label(if alone { String::new() } else { verdict(gap.as_ref()) }).w(px(180.)).flex_none())
        });
        let waiting = page.waiting.iter().enumerate().map(|(i, w)| {
            let mine = self.busy.as_ref().filter(|b| b.code == code && b.model.as_ref() == Some(&w.id));
            let id = w.id.clone();
            let text = match (w.done, w.mb) {
                (_, Some(_)) => "Get and run",
                (0, _) => "Run",
                _ => "Continue",
            };
            let run = button(("run", i), text, false);
            let run = if self.busy.is_some() { quiet(run) } else { run.on_click(cx.listener(move |l, _, _, cx| l.start(code, Some(id.clone()), cx))) };
            let note = match (w.done, w.mb) {
                (0, None) => "Not run yet".into(),
                (0, Some(mb)) => format!("Not run yet, {mb} MB to download first"),
                (n, _) => format!("{n} of {CLIPS} clips done"),
            };
            div()
                .py(px(12.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .flex()
                .items_center()
                .gap(px(24.))
                .child(div().w(px(250.)).flex_none().text_size(px(16.)).text_color(rgb(SLATE)).child(w.title.clone()))
                .child(match mine {
                    Some(b) => going(b).flex_1(),
                    None => label(note).flex_1(),
                })
                .child(if mine.is_some() { stop() } else { run })
        });
        let (done, wait) = (page.view.models.len(), page.waiting.len());
        let intro = match (done, wait) {
            (0, 0) => format!("The clips are here, but no model on this computer says it speaks {name}."),
            (0, _) => format!("The clips are here. Run a model that speaks {name}."),
            _ => format!("Words wrong in every 100, over the same {}.", plural(page.view.clips, "clip", "clips")),
        };
        let aside = |text: String| label(text).line_height(px(20.)).text_color(rgb(DIM));
        panel
            .child(heading(name).text_size(px(24.)))
            .child(body(intro).pt(px(6.)).pb(px(22.)))
            .children(rows)
            .children(waiting)
            .child(div().border_t_1().border_color(rgb(HAIR)))
            .children(trouble)
            .child(
                div()
                    .pt(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(!page.not_for.is_empty(), |d| d.child(aside(format!("Not made for {name}: {}.", listed(&page.not_for))).text_color(rgb(SLATE))))
                    .when(!page.unsaid.is_empty(), |d| {
                        let they = if page.unsaid.len() == 1 { "Doesn't" } else { "Don't" };
                        d.child(aside(format!("{they} say which languages, so not run: {}.", listed(&page.unsaid))))
                    })
                    .child(Self::source()),
            )
            .when(done > 0, |d| d.child(self.mistakes(data, cx)))
    }

    fn mistakes(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let whose = self.chosen.map(|r| data.scores.runs[r].title.clone()).unwrap_or_default();
        let list = div().pt(px(48.)).flex().flex_col().gap(px(18.)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(heading(format!("Worst mistakes, {whose}")))
                .child(label("Wrong words have what was said above them. Struck out was left out, underlined was never said.")),
        );
        let Some(worst) = &self.worst else { return list.child(body("Looking for them.")) };
        if worst.is_empty() {
            return list.child(body("None on these clips."));
        }
        let shown = if self.more { worst.len() } else { 4 };
        list.children(worst.iter().take(shown).enumerate().map(|(i, m)| {
            let path = data.library.set(&m.set).map(|s| s.dir.join(&m.file)).unwrap_or_default();
            let state = self.sound.read(cx).state(&path, cx);
            let sound = self.sound.clone();
            div()
                .flex()
                .gap(px(18.))
                .pt(px(18.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .child(play_button(("play", i), state, 36.).on_click(move |_, _, cx| sound.update(cx, |s, cx| s.toggle(&path, cx))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .gap(px(16.))
                                .child(label(format!("{} wrong in {}", m.errors, plural(m.words as usize, "word", "words"))))
                                .when(state == Playing::Failed, |d| d.child(label("Couldn't play this clip").text_color(rgb(WRONG)))),
                        )
                        .child(progress(state))
                        .child(words(&m.marks, 18.)),
                )
        }))
        .when(!self.more && worst.len() > shown, |d| {
            d.child(div().flex().pl(px(54.)).child(button("more", "Show more", false).on_click(cx.listener(|l, _, _, cx| {
                l.more = true;
                cx.notify();
            }))))
        })
    }
}

/// A line that fills, and what's happening.
fn going(busy: &Busy) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(div().h(px(2.)).w_full().bg(rgb(HAIR)).child(div().h_full().bg(rgb(GOLD)).w(relative(busy.part.clamp(0.0, 1.0)))))
        .child(label(busy.doing.clone()))
}

/// The engine's messages start small and have no full stop.
fn sentence(text: &str) -> String {
    let mut c = text.trim().chars();
    let s: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
    if s.ends_with(['.', '!', '?']) { s } else { s + "." }
}

impl Render for Languages {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.count(cx);
        if self.bench.read(cx).player.playing() {
            window.request_animation_frame();
        }
        let Some(data) = self.data.clone() else { return body("Counting the words.").into_any_element() };
        let open: AnyElement = match self.open {
            Some(i) => self.page(&data, &data.pages[i], cx).into_any_element(),
            None => self.together(&data, cx).into_any_element(),
        };
        div().flex().items_start().gap(px(56.)).child(self.list(&data, cx)).child(open).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_read_well() {
        let s = |n: usize| (1..=n).map(|i| i.to_string()).collect::<Vec<_>>();
        assert_eq!([listed(&s(1)), listed(&s(2)), listed(&s(6))], ["1", "1 and 2", "1, 2, 3, 4, 5 and 6"]);
        assert_eq!(listed(&s(9)), "1, 2, 3, 4, 5 and 4 more");
    }

    #[test]
    fn says_a_close_gap_is_close() {
        let v = |low, high, clips| verdict(Some(&Versus { diff: 1.0, low, high, clips }));
        assert_eq!(v(0.4, 2.0, 100), "Behind, likely by 0.4 to 2.0");
        assert_eq!(v(-0.4, 2.0, 100), "Too close to call");
        assert_eq!(v(0.4, 2.0, 9), "Too few clips to say");
        assert_eq!(verdict(None), "Fewest mistakes");
    }
}
