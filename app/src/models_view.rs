//! The models: the ones Heyra offers, and any you bring. Get one, run it, see how it did.

mod standard;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use bench_core::custom::{self, Plan};
use bench_core::job::{Event, Job};
use bench_core::leaderboard;
use bench_core::models::{self, STOPPED};
use bench_core::{MY_VOICE, fetch};
use bench_core::store::Library;
use gpui::{AnyElement, Context, Entity, FontWeight, IntoElement, PathPromptOptions, Render, SharedString, Window, div, prelude::*, px, relative, rgb};

use crate::bench::Bench;
use crate::theme::*;

pub struct Models {
    bench: Entity<Bench>,
    /// What the rows were made from, to leave them be when only the player changed.
    seen: Option<Arc<Library>>,
    rows: Option<Vec<Row>>,
    busy: Option<Busy>,
    adding: Adding,
    /// What went wrong last, and with which model.
    trouble: Option<(String, String)>,
    /// Asked once whether to remove this one.
    removing: Option<String>,
    full: standard::Full,
}

struct Row {
    id: String,
    name: String,
    about: String,
    credit: String,
    link: Option<String>,
    mb: f32,
    here: bool,
    mine: bool,
    /// Clips done, and clips there are.
    done: usize,
    clips: usize,
    score: Option<Score>,
}

/// Words wrong in every 100, averaged over the public sets it has finished.
struct Score {
    wrong: f32,
    sets: usize,
    of: usize,
}

/// The one thing going on: models take the whole processor, so never two at once.
struct Busy {
    /// The model's id, or nothing for one still being added.
    id: String,
    doing: String,
    part: Option<f32>,
    /// The last clip, as the model wrote it.
    heard: Option<String>,
    stop: Stop,
}

enum Stop {
    Run(Job),
    Download(Arc<AtomicBool>),
}

enum Adding {
    No,
    Looking,
    Choose(Vec<Plan>),
    Failed(String),
}

/// The busy id while the test clips download: no model can have it.
const CLIPS: &str = "test clips";

/// A sample of each public set, about 280 MB in all.
const PER_SET: usize = 100;

/// From a download's thread.
enum Got {
    Bytes(u64, Option<u64>),
    Done(Result<(), String>),
}

impl Models {
    pub fn new(bench: Entity<Bench>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&bench, |this, bench, cx| {
            let library = bench.read(cx).library.clone();
            if !this.seen.as_ref().is_some_and(|l| Arc::ptr_eq(l, &library)) {
                this.refresh(cx);
                if this.full.open {
                    this.look_full(cx);
                }
            }
        })
        .detach();
        let mut this = Models {
            bench,
            seen: None,
            rows: None,
            busy: None,
            adding: Adding::No,
            trouble: None,
            removing: None,
            full: Default::default(),
        };
        this.refresh(cx);
        // For screenshots.
        if std::env::var_os("HEYRA_BENCH_FULL").is_some() {
            this.open_full(cx);
        }
        this
    }

    fn root(&self, cx: &Context<Self>) -> PathBuf {
        self.bench.read(cx).library.root.clone()
    }

    /// Read what's here and score it, away from the window's thread.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).library.clone();
        self.seen = Some(library.clone());
        cx.spawn(async move |this, cx| {
            let from = library.clone();
            let rows = cx.background_executor().spawn(async move { rows(&from) }).await;
            let _ = this.update(cx, |this, cx| {
                // A newer read may have overtaken this one.
                if this.seen.as_ref().is_some_and(|l| Arc::ptr_eq(l, &library)) {
                    this.rows = Some(rows);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run(&mut self, id: String, again: bool, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.trouble = None;
        match Job::run(&id, &[], again) {
            Ok((job, events)) => {
                self.busy = Some(Busy { id, doing: "Starting".into(), part: None, heard: None, stop: Stop::Run(job) });
                self.follow(events, cx, Self::event);
            }
            Err(e) => self.trouble = Some((id, sentence(&e))),
        }
        cx.notify();
    }

    /// Download the test clips, counting them as they land.
    fn get_clips(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.trouble = None;
        match Job::fetch(PER_SET as u64) {
            Ok((job, events)) => {
                self.busy = Some(Busy { id: CLIPS.into(), doing: "Getting the test clips".into(), part: None, heard: None, stop: Stop::Run(job) });
                self.follow(events, cx, Self::event);
                let data = self.root(cx).join("data");
                cx.spawn(async move |this, cx| {
                    loop {
                        let data = data.clone();
                        let here = cx.background_executor().spawn(async move { clips_in(&data) }).await;
                        let going = this.update(cx, |this, cx| {
                            let Some(busy) = this.busy.as_mut().filter(|b| b.id == CLIPS) else { return false };
                            let of = PER_SET * fetch::SETS.len();
                            busy.doing = format!("Getting the test clips, {} of {of}", here.min(of));
                            busy.part = Some(here as f32 / of as f32);
                            cx.notify();
                            true
                        });
                        if !going.unwrap_or(false) {
                            return;
                        }
                        cx.background_executor().timer(Duration::from_millis(700)).await;
                    }
                })
                .detach();
            }
            Err(e) => self.trouble = Some((CLIPS.into(), sentence(&e))),
        }
        cx.notify();
    }

    /// Shown until every public set is here: without clips there's nothing to run.
    fn clips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let library = self.seen.as_ref()?;
        let missing = fetch::SETS.iter().filter(|s| library.set(s.name).is_none()).count();
        let mine = self.busy.as_ref().filter(|b| b.id == CLIPS);
        if missing == 0 && mine.is_none() {
            return None;
        }
        let none = missing == fetch::SETS.len();
        let action = if mine.is_some() {
            button("clips-stop", "Stop", false).on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            let b = button("clips-get", if none { "Get the test clips" } else { "Get the rest" }, none);
            if self.busy.is_some() { b.opacity(0.4).cursor_default() } else { b.on_click(cx.listener(|this, _, _, cx| this.get_clips(cx))) }
        };
        let say = if none {
            format!("{PER_SET} short recordings from each of {} public sets, about 280 MB, from Hugging Face.", fetch::SETS.len())
        } else {
            format!("{} of the {} public sets of test clips are here.", fetch::SETS.len() - missing, fetch::SETS.len())
        };
        let trouble = self.trouble.as_ref().filter(|(id, _)| id == CLIPS).map(|(_, why)| body(why.clone()).mt(px(12.)).text_color(rgb(CREAM)));
        let line = div().flex().items_center().justify_between().gap(px(24.));
        let line = line.child(div().flex_1().min_w_0().child(name("Test clips".into())).child(label(say))).child(action);
        Some(div().mt(px(36.)).child(line).children(mine.map(Self::progress)).children(trouble).into_any_element())
    }

    fn event(&mut self, event: Option<Event>, cx: &mut Context<Self>) -> bool {
        let Some(busy) = &mut self.busy else { return true };
        match event {
            Some(Event::Downloading { done, total, .. }) => (busy.doing, busy.part) = downloading(done, total),
            Some(Event::Loading { .. }) => (busy.doing, busy.part) = ("Loading the model".into(), None),
            Some(Event::Clip { set, done, total, take, .. }) => {
                let title = self.seen.as_ref().and_then(|l| l.set(&set)).map_or(set, |s| s.title.clone());
                busy.doing = format!("{title}, clip {done} of {total}");
                busy.part = Some(done as f32 / total.max(1) as f32);
                busy.heard = Some(take.text);
            }
            ended => {
                if let Some(Event::Failed { message, .. }) = ended {
                    self.trouble = Some((std::mem::take(&mut busy.id), sentence(&message)));
                }
                self.busy = None;
                self.bench.update(cx, |b, cx| b.reload(cx));
                return true;
            }
        }
        false
    }

    /// Hand over what a thread reports, a few times a second, until `each` says that's all.
    /// It hears None when the thread has gone.
    fn follow<T: 'static>(&mut self, from: Receiver<T>, cx: &mut Context<Self>, each: fn(&mut Self, Option<T>, &mut Context<Self>) -> bool) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let over = this.update(cx, |this, cx| {
                    let mut news = false;
                    loop {
                        let next = match from.try_recv() {
                            Ok(next) => Some(next),
                            Err(TryRecvError::Disconnected) => None,
                            Err(TryRecvError::Empty) => break,
                        };
                        news = true;
                        if each(this, next, cx) {
                            cx.notify();
                            return true;
                        }
                    }
                    if news {
                        cx.notify();
                    }
                    false
                });
                if over.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(busy) = &mut self.busy {
            busy.doing = "Stopping".into();
            match &mut busy.stop {
                Stop::Run(job) => job.stop(),
                Stop::Download(stop) => stop.store(true, Ordering::SeqCst),
            }
            cx.notify();
        }
    }

    /// Download on its own thread; `id` is empty for a model being added.
    fn download(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Path, &mut dyn FnMut(u64, Option<u64>) -> bool) -> Result<(), String> + Send + 'static,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.trouble = None;
        let (root, stop, (tx, rx)) = (self.root(cx), Arc::new(AtomicBool::new(false)), channel());
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let mut last = 0;
            let result = work(&root, &mut |done, total| {
                if done >= last + 500_000 || total == Some(done) {
                    last = done;
                    let _ = tx.send(Got::Bytes(done, total));
                }
                !stopped.load(Ordering::SeqCst)
            });
            let _ = tx.send(Got::Done(result));
        });
        self.busy = Some(Busy { id, doing: "Starting the download".into(), part: None, heard: None, stop: Stop::Download(stop) });
        self.follow(rx, cx, Self::got);
        cx.notify();
    }

    fn got(&mut self, got: Option<Got>, cx: &mut Context<Self>) -> bool {
        let Some(busy) = &mut self.busy else { return true };
        if let Some(Got::Bytes(done, total)) = got {
            // Bytes still on their way after Stop.
            if !matches!(&busy.stop, Stop::Download(s) if s.load(Ordering::SeqCst)) {
                (busy.doing, busy.part) = downloading(done, total);
            }
            return false;
        }
        let id = std::mem::take(&mut busy.id);
        self.busy = None;
        match got {
            Some(Got::Done(Err(e))) if e != STOPPED => {
                if id.is_empty() {
                    self.adding = Adding::Failed(sentence(&e));
                } else {
                    self.trouble = Some((id, sentence(&e)));
                }
            }
            Some(Got::Done(Ok(()))) if id.is_empty() => self.adding = Adding::No,
            _ => {}
        }
        self.refresh(cx);
        true
    }

    fn get(&mut self, id: String, cx: &mut Context<Self>) {
        let model = id.clone();
        self.download(id, cx, move |root, progress| {
            if let Some(m) = models::by_id(&model) {
                return m.get_with(root, progress).map(|_| ());
            }
            custom::by_id(root, &model).ok_or("It isn't on the list any more.")?.get_with(root, progress).map(|_| ())
        });
    }

    fn add_folder(&mut self, cx: &mut Context<Self>) {
        let ask = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Add this folder".into()) };
        let (chosen, root) = (cx.prompt_for_paths(ask), self.root(cx));
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(paths))) => {
                    let Some(dir) = paths.into_iter().next() else { return };
                    cx.background_executor().spawn(async move { custom::add_folder(&root, &dir).map(|_| ()) }).await
                }
                Ok(Err(e)) => Err(format!("The folder window couldn't be opened: {e}")),
                _ => return,
            };
            let _ = this.update(cx, |this, cx| {
                this.adding = result.map_or_else(|e| Adding::Failed(sentence(&e)), |_| Adding::No);
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn paste_link(&mut self, cx: &mut Context<Self>) {
        // HEYRA_BENCH_LINK stands in for the clipboard, for screenshots.
        let link = std::env::var("HEYRA_BENCH_LINK").ok().or_else(|| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
        // Nothing else that happens to be on the clipboard is sent anywhere.
        if !custom::is_link(&link) {
            self.adding = Adding::Failed("Copy the address of a model's page on Hugging Face, then press Paste link.".into());
            return cx.notify();
        }
        self.adding = Adding::Looking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { custom::look(&link) }).await;
            let _ = this.update(cx, |this, cx| {
                // Cancelled while it was looking.
                if matches!(this.adding, Adding::Looking) {
                    this.adding = found.map_or_else(|e| Adding::Failed(sentence(&e)), Adding::Choose);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        if self.removing.as_ref() != Some(&id) {
            self.removing = Some(id);
            return cx.notify();
        }
        self.removing = None;
        let root = self.root(cx);
        cx.spawn(async move |this, cx| {
            let model = id.clone();
            let result = cx.background_executor().spawn(async move { custom::remove(&root, &model) }).await;
            let _ = this.update(cx, |this, cx| {
                this.trouble = result.err().map(|e| (id, sentence(&e)));
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// What's going on, under the model it's happening to.
    fn progress(busy: &Busy) -> impl IntoElement {
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div().h(px(2.)).w_full().rounded_full().bg(rgb(HAIR)).child(
                    div().h_full().rounded_full().bg(rgb(GOLD)).w(relative(busy.part.unwrap_or(0.).clamp(0., 1.))),
                ),
            )
            .child(label(busy.doing.clone()))
            .children(busy.heard.clone().map(|t| body(opening(&t)).text_color(rgb(CREAM))))
    }

    fn adding(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = || div().mt(px(28.)).p(px(24.)).rounded(px(12.)).bg(rgb(PANEL)).flex().flex_col().gap(px(18.));
        let close = |text: &'static str| {
            button("add-close", text, false).on_click(cx.listener(|this, _, _, cx| {
                this.adding = Adding::No;
                cx.notify();
            }))
        };
        let line = || div().flex().items_center().justify_between().gap(px(24.));
        match &self.adding {
            Adding::No => None,
            Adding::Looking => Some(panel().child(line().child(body("Looking at what's there")).child(close("Cancel"))).into_any_element()),
            Adding::Failed(why) => {
                Some(panel().child(line().child(body(why.clone()).flex_1().min_w_0().text_color(rgb(CREAM))).child(close("Close"))).into_any_element())
            }
            Adding::Choose(plans) => {
                let busy = self.busy.as_ref();
                let mine = busy.filter(|b| b.id.is_empty());
                let several = plans.len() > 1;
                let list = plans.iter().enumerate().map(|(i, plan)| {
                    let about = [Some(plan.kind.name().to_string()), languages(&plan.languages), plan.licence.clone()];
                    let files = plan.files.iter().map(|f| {
                        let size = div().w(px(84.)).flex_none().child(size(f.size as f32 / 1e6));
                        div().flex().gap(px(14.)).font_family(MONO).text_size(px(12.)).text_color(rgb(SLATE)).child(size).child(f.name.clone())
                    });
                    let get = plan.clone();
                    let ask = button(("add", i), format!("Download {}", size(plan.bytes() as f32 / 1e6)), !several);
                    let ask = if busy.is_some() {
                        ask.opacity(0.4).cursor_default()
                    } else {
                        ask.on_click(cx.listener(move |this, _, _, cx| {
                            let plan = get.clone();
                            // Only the one being fetched stays in view.
                            this.adding = Adding::Choose(vec![plan.clone()]);
                            this.download(String::new(), cx, move |root, progress| custom::download(root, &plan, progress).map(|_| ()));
                        }))
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            line()
                                .child(
                                    div().flex_1().min_w_0().child(name(plan.name.clone())).child(label(about.into_iter().flatten().collect::<Vec<_>>().join(", "))),
                                )
                                .when(mine.is_none(), |d| d.child(ask)),
                        )
                        .when(!several, |d| d.child(div().flex().flex_col().gap(px(4.)).children(files)))
                });
                let say = if several { "There are a few models at that link. Pick one." } else { "Only these files are downloaded, from Hugging Face. Nothing in them is run as a program." };
                let end = match mine {
                    Some(_) => button("add-stop", "Stop", false).on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    None => close("Cancel"),
                };
                Some(
                    panel()
                        .children(list)
                        .children(mine.map(Self::progress))
                        .child(line().child(label(say)).child(end))
                        .into_any_element(),
                )
            }
        }
    }

    /// With clips here and nothing run yet, the one model to start with: any already here, or
    /// the smallest.
    fn lead(&self) -> Option<&str> {
        let rows = self.rows.as_ref()?;
        if self.busy.is_some() || rows.iter().any(|r| r.clips == 0 || r.done > 0) {
            return None;
        }
        let smallest = || rows.iter().filter(|r| !r.mine).min_by(|a, b| a.mb.total_cmp(&b.mb));
        rows.iter().find(|r| r.here).or_else(smallest).map(|r| r.id.as_str())
    }

    fn row(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mine = self.busy.as_ref().filter(|b| b.id == row.id);
        let lead = self.lead() == Some(&row.id);
        let act = |text: &str| button(SharedString::from(format!("act-{}", row.id)), text.to_string(), lead);
        let id = row.id.clone();
        let action = if mine.is_some() {
            act("Stop").on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            let again = row.clips > 0 && row.done >= row.clips;
            let text = match (row.here, row.done) {
                (false, _) if row.mine && row.link.is_none() => "Missing",
                (false, _) => "Download",
                (true, 0) => "Run",
                _ if again => "Run again",
                _ => "Continue",
            };
            let can = self.busy.is_none() && text != "Missing" && (!row.here || row.clips > 0);
            let here = row.here;
            act(text).when(!can, |b| b.opacity(0.4).cursor_default()).when(can, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| if here { this.run(id.clone(), again, cx) } else { this.get(id.clone(), cx) }))
            })
        };
        let small = |id: String, text: &str| {
            div().id(SharedString::from(id)).font_family(SANS).text_size(px(13.)).text_color(rgb(DIM)).cursor_pointer().hover(|d| d.text_color(rgb(CREAM))).child(text.to_string())
        };
        let remove = (row.mine && mine.is_none()).then(|| {
            let (id, sure) = (row.id.clone(), self.removing.as_ref() == Some(&row.id));
            let text = if !sure { "Remove" } else if row.link.is_some() { "Delete its files?" } else { "Take it off the list?" };
            small(format!("remove-{id}"), text).on_click(cx.listener(move |this, _, _, cx| this.remove(id.clone(), cx)))
        });
        let credit = match row.link.clone() {
            Some(link) => small(format!("credit-{}", row.id), &row.credit).on_click(move |_, _, cx| cx.open_url(&link)).into_any_element(),
            None => label(row.credit.clone()).text_color(rgb(DIM)).truncate().into_any_element(),
        };
        let score = match &row.score {
            Some(s) => {
                let note = (s.sets < s.of).then(|| label(format!("on {} of {} sets", s.sets, s.of)).text_color(rgb(DIM)));
                div().child(readout(format!("{:.1}", s.wrong)).text_size(px(17.))).children(note)
            }
            None if row.done > 0 => div().child(label(format!("{} of {} clips done", row.done, row.clips)).text_color(rgb(DIM))),
            None => div().child(label("Not run yet").text_color(rgb(DIM))),
        };
        let trouble = self.trouble.as_ref().filter(|(id, _)| *id == row.id).map(|(_, why)| body(why.clone()).mt(px(12.)).text_color(rgb(CREAM)));
        div()
            .py(px(22.))
            .border_b_1()
            .border_color(alpha(HAIR, 0.6))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(24.))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(name(row.name.clone())).child(label(row.about.clone())).child(credit))
                    .child(
                        div()
                            .w(SIZE)
                            .flex_none()
                            .pt(px(3.))
                            .child(readout(size(row.mb)))
                            .child(label(if row.here { "On this computer" } else { "Not here" }).text_color(rgb(DIM))),
                    )
                    .child(div().w(WRONGS).flex_none().child(score))
                    .child(div().w(ACTION).flex_none().flex().flex_col().items_end().gap(px(8.)).child(action).children(remove)),
            )
            .children(mine.map(Self::progress))
            .children(trouble)
    }
}

const SIZE: gpui::Pixels = px(136.);
const WRONGS: gpui::Pixels = px(168.);
const ACTION: gpui::Pixels = px(130.);

impl Render for Models {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.full.open {
            return self.full_page(cx);
        }
        if !self.bench.read(cx).ready {
            return div().into_any_element();
        }
        let public: usize = self.seen.iter().flat_map(|l| &l.sets).filter(|s| on_board(&s.name)).map(|s| s.refs.len()).sum();
        let own = self.seen.as_ref().is_some_and(|l| l.set(MY_VOICE).is_some());
        let intro = if self.seen.as_ref().is_some_and(|l| l.sets.is_empty()) {
            "Get the test clips first, then run a model on them and see how many words it gets wrong.".to_string()
        } else if public > 0 {
            format!("Run a model on every test clip here. Its score is how many words in every 100 it gets wrong, averaged over the public sets ({public} clips), so lower is better.{}", if own { " Your own recordings are run too, and never counted in it." } else { "" })
        } else {
            "Run a model on every test clip here.".to_string()
        };
        let head = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(48.))
            .child(div().flex_1().min_w_0().max_w(px(560.)).flex().flex_col().gap(px(10.)).child(title("Models")).child(body(intro)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(label("Add your own").mr(px(6.)))
                    .child(button("add-folder", "Choose a folder", false).on_click(cx.listener(|this, _, _, cx| this.add_folder(cx))))
                    .child(button("add-link", "Paste link", false).on_click(cx.listener(|this, _, _, cx| this.paste_link(cx)))),
            );
        let columns = div()
            .mt(px(36.))
            .pb(px(10.))
            .flex()
            .gap(px(24.))
            .border_b_1()
            .border_color(alpha(HAIR, 0.6))
            .child(label("Model").flex_1())
            .child(label("Size").w(SIZE).flex_none())
            .child(label("Wrong in 100 words").w(WRONGS).flex_none())
            .child(div().w(ACTION).flex_none());
        let rows = match &self.rows {
            Some(rows) => rows.iter().map(|r| self.row(r, cx).into_any_element()).collect(),
            None => vec![body("Reading what's here").py(px(22.)).into_any_element()],
        };
        div().id("models").size_full().overflow_y_scroll().child(
            div()
                .max_w(px(1080.))
                .mx_auto()
                .px(px(48.))
                .pt(px(36.))
                .pb(px(64.))
                .child(head)
                .children(self.adding(cx))
                .children(self.clips(cx))
                .child(columns)
                .children(rows)
                .child(self.full_door(cx)),
        ).into_any_element()
    }
}

fn name(text: String) -> gpui::Div {
    div().font_family(SANS).font_weight(FontWeight::MEDIUM).text_size(px(17.)).line_height(px(24.)).text_color(rgb(CREAM)).child(text)
}

/// About two lines of what a model wrote.
fn opening(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if out.len() + word.len() > 200 {
            return out + " …";
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn downloading(done: u64, total: Option<u64>) -> (String, Option<f32>) {
    let mb = |b: u64| b as f32 / 1e6;
    match total {
        Some(total) if done >= total => ("Checking and unpacking it".into(), Some(1.)),
        Some(total) => (format!("Downloading, {:.0} of {}", mb(done), size(mb(total))), Some(done as f32 / total.max(1) as f32)),
        None => (format!("Downloading, {:.0} MB so far", mb(done)), None),
    }
}

fn size(mb: f32) -> String {
    match mb {
        m if m >= 1000. => format!("{:.1} GB", m / 1000.),
        m if m >= 10. => format!("{m:.0} MB"),
        m if m >= 0.1 => format!("{m:.1} MB"),
        m => format!("{:.0} KB", (m * 1000.).max(1.)),
    }
}

/// The engine's messages, which start small and stop without a full stop on the command line.
fn sentence(text: &str) -> String {
    let mut c = text.trim().chars();
    let mut s: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
    if !s.ends_with(['.', '!', '?']) {
        s.push('.');
    }
    s
}

fn languages(codes: &[String]) -> Option<String> {
    let one = |c: &str| match c {
        "en" => Some("English"),
        "de" => Some("German"),
        "fr" => Some("French"),
        "es" => Some("Spanish"),
        "it" => Some("Italian"),
        "pt" => Some("Portuguese"),
        "ru" => Some("Russian"),
        "zh" => Some("Chinese"),
        "ja" => Some("Japanese"),
        "ko" => Some("Korean"),
        "ar" => Some("Arabic"),
        "hi" => Some("Hindi"),
        _ => None,
    };
    match codes {
        [] => None,
        [c] => Some(one(c).map_or_else(|| format!("Language: {c}"), String::from)),
        many => Some(format!("{} languages", many.len())),
    }
}

/// The public sets, counted as the leaderboard does: not the off-the-cuff one, nor your own.
fn on_board(set: &str) -> bool {
    set != "disfluency" && fetch::SETS.iter().any(|s| s.name == set)
}

/// Sound files so far in the public sets' folders.
fn clips_in(data: &Path) -> usize {
    let files = |set: &fetch::Set| std::fs::read_dir(data.join(set.name)).into_iter().flatten().flatten();
    fetch::SETS.iter().flat_map(files).filter(|f| f.path().extension().is_some_and(|e| e == "wav")).count()
}

fn rows(library: &Library) -> Vec<Row> {
    let row = |id: String, name: String| {
        let (mut done, mut clips, mut of, mut rates) = (0, 0, 0, Vec::new());
        for set in &library.sets {
            let takes = library.run(&id).and_then(|r| r.takes.get(&set.name)).map_or(&[][..], |t| t);
            let pairs: Vec<_> = set.refs.iter().zip(takes).filter(|(r, t)| r.file == t.file).collect();
            clips += set.refs.len();
            done += pairs.len();
            if !on_board(&set.name) {
                continue;
            }
            of += 1;
            // Only a finished set is scored, by the same rules as everywhere else.
            if pairs.len() == set.refs.len() {
                rates.extend(leaderboard::rate(leaderboard::score_set(&set.refs, &[], takes)));
            }
        }
        let score = (!rates.is_empty()).then(|| Score { wrong: leaderboard::average(&rates).unwrap_or_default() as f32, sets: rates.len(), of });
        Row { id, name, about: String::new(), credit: String::new(), link: None, mb: 0., here: false, mine: false, done, clips, score }
    };
    let root = &library.root;
    let heyras = models::list().into_iter().map(|m| {
        let (credit, link) = match m.credit.split_once(": https://") {
            Some((credit, rest)) => (credit.to_string(), Some(format!("https://{rest}"))),
            None => (m.credit.clone(), None),
        };
        let here = m.find(root).is_some();
        Row { about: m.note, credit, link, mb: m.mb as f32, here, ..row(m.id, m.name) }
    });
    let own = custom::list(root).into_iter().map(|c| {
        let about = [languages(&c.languages), Some(c.kind.clone())].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let from = c.link.as_deref().and_then(|l| l.strip_prefix("https://huggingface.co/")).map(|l| l.split("/tree/").next().unwrap_or(l).to_string());
        let credit = match from {
            Some(repo) => format!("{repo}, {}", c.licence.as_deref().unwrap_or("no licence given")),
            None => c.dir(root).display().to_string(),
        };
        Row { about, credit, mb: c.mb, here: c.here(root), mine: true, link: c.link, ..row(c.id, c.name) }
    });
    heyras.chain(own).collect()
}
