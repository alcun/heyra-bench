//! The leaderboard's public sets in full, inside Models: what they are and what they cost
//! first, then getting them and running a model on them.

use std::sync::Arc;
use std::time::Instant;

use bench_core::fetch::{self, FULL};
use bench_core::job::{Event, Job};
use bench_core::standard::{self, Done, Look, SPARE};
use gpui::{AnyElement, Context, Div, FontWeight, IntoElement, Pixels, Stateful, div, prelude::*, px, rgb};

use super::{Busy, Models, Stop, sentence};
use crate::theme::*;

/// The busy id while full sets download, and what one starts with while a model runs on them.
const GETTING: &str = "full sets";
const RUNNING: &str = "full sets, ";

const SPEECH: Pixels = px(180.);
const DOWNLOAD: Pixels = px(90.);
const HERE: Pixels = px(130.);
const WRONGS: Pixels = px(168.);

#[derive(Default)]
pub struct Full {
    pub open: bool,
    look: Option<Arc<Look>>,
    /// Counts reads of the disk, so a slow one that's been overtaken is dropped.
    looks: usize,
    /// Which sets, in the order of `FULL`. None until the first look.
    chosen: Option<[bool; FULL.len()]>,
    model: Option<String>,
    pace: Option<Pace>,
    done: Option<String>,
}

/// How a run on the full sets is going, to say how long is left from what it has just done.
struct Pace {
    /// Seconds of speech to go when it started.
    total: f32,
    heard: f32,
    since: Instant,
    /// Clips so far, for leaving the first few out of it.
    clips: usize,
}

/// What the button under the sets does.
enum Next {
    Get(Vec<usize>),
    /// The model, the sets it hasn't finished and the seconds of speech left in them.
    Run(String, Vec<usize>, f32),
}

impl Full {
    /// Everything chosen has to be here before a model runs on it.
    fn next(&self, look: &Look) -> Option<Next> {
        let chosen = self.chosen?;
        let sets = || (0..FULL.len()).filter(|&i| chosen[i]);
        let missing: Vec<usize> = sets().filter(|&i| !look.sets[i].whole).collect();
        if !missing.is_empty() {
            return Some(Next::Get(missing));
        }
        let model = look.models.iter().find(|m| Some(&m.id) == self.model.as_ref())?;
        let left: Vec<usize> = sets().filter(|&i| model.sets[i].rate.is_none()).collect();
        let secs = left.iter().map(|&i| model.sets[i].left).sum();
        (!left.is_empty()).then(|| Next::Run(model.id.clone(), left, secs))
    }
}

impl Models {
    /// The way in, under the list of models.
    pub(super) fn full_door(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .mt(px(44.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.))
            .child(
                div().flex_1().min_w_0().max_w(px(640.)).child(super::name("The leaderboard's full test sets".into())).child(label(format!(
                    "Every public clip the Open ASR Leaderboard averages: {:.0} hours of speech and a {} download. You can take one set at a time.",
                    hours(FULL.iter().map(|s| s.secs).sum()),
                    gigabytes(FULL.iter().map(|s| s.bytes).sum())
                ))),
            )
            .child(button("full-open", "Look at the sets", false).on_click(cx.listener(|this, _, _, cx| this.open_full(cx))))
    }

    pub(super) fn open_full(&mut self, cx: &mut Context<Self>) {
        self.full.open = true;
        self.look_full(cx);
        cx.notify();
    }

    pub(super) fn look_full(&mut self, cx: &mut Context<Self>) {
        self.full.looks += 1;
        let look = self.full.looks;
        if !self.bench.read(cx).ready {
            return;
        }
        let library = self.bench.read(cx).library.clone();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { standard::look(&library.root, &library) }).await;
            let _ = this.update(cx, |this, cx| {
                let full = &mut this.full;
                if full.looks != look {
                    return;
                }
                // What has been started, or the smallest to start with.
                full.chosen.get_or_insert_with(|| {
                    let small = (0..FULL.len()).min_by_key(|&i| FULL[i].bytes);
                    let none = found.sets.iter().all(|s| s.have == 0);
                    std::array::from_fn(|i| found.sets[i].have > 0 || (none && Some(i) == small))
                });
                if !found.models.iter().any(|m| Some(&m.id) == full.model.as_ref()) {
                    full.model = found.models.first().map(|m| m.id.clone());
                }
                full.look = Some(Arc::new(found));
                // Presses the button, for screenshots.
                #[cfg(debug_assertions)]
                if this.bench.read(cx).ready && this.full.done.is_none() && std::env::var("HEYRA_BENCH_FULL").is_ok_and(|v| v == "go") {
                    this.full_go(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn full_busy(&self) -> Option<&Busy> {
        self.busy.as_ref().filter(|b| b.id == GETTING || b.id.starts_with(RUNNING))
    }

    fn full_go(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let names = |sets: Vec<usize>| -> Vec<&str> { sets.into_iter().map(|i| FULL[i].name).collect() };
        match self.full.look.as_ref().and_then(|l| self.full.next(l)) {
            Some(Next::Get(sets)) => self.full_start(GETTING.into(), "Asking Hugging Face what's there", Job::fetch_full(&names(sets)), cx),
            Some(Next::Run(model, sets, total)) => {
                self.full.pace = Some(Pace { total, heard: 0.0, since: Instant::now(), clips: 0 });
                self.full_start(format!("{RUNNING}{model}"), "Starting", Job::run_full(&model, &names(sets)), cx);
            }
            None => {}
        }
    }

    fn full_start(&mut self, id: String, doing: &str, job: Result<(Job, std::sync::mpsc::Receiver<Event>), String>, cx: &mut Context<Self>) {
        (self.trouble, self.full.done) = (None, None);
        match job {
            Ok((job, events)) => {
                self.busy = Some(Busy { id, doing: doing.into(), part: None, heard: None, stop: Stop::Run(job) });
                self.follow(events, cx, Self::full_event);
            }
            Err(e) => self.trouble = Some((GETTING.into(), sentence(&e))),
        }
        cx.notify();
    }

    fn full_event(&mut self, event: Option<Event>, cx: &mut Context<Self>) -> bool {
        let Some(busy) = &mut self.busy else { return true };
        let title = |set: &str| fetch::title(set).unwrap_or_default();
        match event {
            Some(Event::Downloading { model, done, total }) => {
                let total = total.unwrap_or(done).max(1);
                busy.part = Some(done as f32 / total as f32);
                busy.doing = if done >= total {
                    format!("{}: checking and unpacking", title(&model))
                } else {
                    format!("{}: {} of {}", title(&model), gigabytes(done), gigabytes(total))
                };
            }
            Some(Event::Loading { .. }) => busy.doing = "Loading the model".into(),
            Some(Event::Clip { set, done, total, take, .. }) => {
                busy.doing = format!("{}: clip {} of {}", title(&set), count(done as u64), count(total as u64));
                if let Some(pace) = &mut self.full.pace {
                    if pace.clips == 0 {
                        // Loading the model is behind us: time from here.
                        (pace.since, pace.total) = (Instant::now(), pace.total - take.secs);
                    } else {
                        pace.heard += take.secs;
                    }
                    pace.clips += 1;
                    busy.part = Some((pace.heard / pace.total.max(1.0)).min(1.0));
                    if pace.clips > 20 {
                        let left = (pace.total - pace.heard).max(0.0) / pace.heard * pace.since.elapsed().as_secs_f32();
                        busy.doing += &format!(". {} left at this speed", roughly(left));
                    }
                }
                busy.heard = Some(take.text);
            }
            ended => {
                match ended {
                    Some(Event::Failed { message, .. }) => self.trouble = Some((GETTING.into(), sentence(&message))),
                    Some(_) if busy.id == GETTING => self.full.done = Some("Downloaded, and ready to run.".into()),
                    Some(_) => self.full.done = Some("Finished.".into()),
                    None => {}
                }
                self.busy = None;
                self.look_full(cx);
                return true;
            }
        }
        false
    }

    pub(super) fn full_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let back = label("Back to Models").id("full-back").cursor_pointer().hover(|d| d.text_color(rgb(CREAM))).on_click(cx.listener(|this, _, _, cx| {
            this.full.open = false;
            cx.notify();
        }));
        let sum = |f: fn(&fetch::Full) -> u64| FULL.iter().map(f).sum::<u64>();
        let head = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().flex().child(back))
            .child(title("The full test sets"))
            .child(body(format!(
                "All seven public sets the Open ASR Leaderboard averages: {} clips, {:.1} hours of speech, {} to download. The test clips in Models are a small sample of sets like these. Take one at a time if you like.",
                count(sum(|s| s.clips)),
                hours(sum(|s| s.secs)),
                gigabytes(sum(|s| s.bytes))
            ))
            .max_w(px(800.)))
            .child(
                body("Scores here follow the leaderboard's rules, but they aren't official. The real one also averages in private sets nobody can download, and runs on other hardware.")
                    .max_w(px(800.))
                    .text_color(rgb(CREAM)),
            );
        let page = |inside: Div| div().w_full().max_w(px(1080.)).mx_auto().px(px(48.)).child(inside);
        let Some(look) = self.full.look.clone() else {
            return div().size_full().child(page(div().pt(px(30.)).child(head).child(body("Reading what's here").py(px(28.))))).into_any_element();
        };
        let chosen = self.full.chosen.unwrap_or_default();
        let model = look.models.iter().find(|m| Some(&m.id) == self.full.model.as_ref());
        let free = self.busy.is_none();

        let models = (!look.models.is_empty()).then(|| {
            div().mt(px(26.)).flex().flex_wrap().items_baseline().gap_x(px(20.)).gap_y(px(4.)).child(label("Model")).children(look.models.iter().enumerate().map(|(i, m)| {
                let (id, on) = (m.id.clone(), Some(&m.id) == self.full.model.as_ref());
                div()
                    .id(("full-model", i))
                    .text_size(px(15.))
                    .text_color(rgb(if on { CREAM } else { SLATE }))
                    .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                    .when(free, |d| {
                        d.cursor_pointer().hover(|d| d.text_color(rgb(CREAM))).on_click(cx.listener(move |this, _, _, cx| {
                            this.full.model = Some(id.clone());
                            cx.notify();
                        }))
                    })
                    .child(m.name.clone())
            }))
        });
        let columns = div()
            .mt(px(22.))
            .pb(px(8.))
            .flex()
            .gap(px(24.))
            .border_b_1()
            .border_color(alpha(HAIR, 0.6))
            .child(label("Set").flex_1())
            .child(label("Speech").w(SPEECH).flex_none())
            .child(label("Download").w(DOWNLOAD).flex_none())
            .child(label("On this computer").w(HERE).flex_none())
            .child(label("Wrong in 100 words").w(WRONGS).flex_none());
        let rows = look.sets.iter().enumerate().map(|(i, s)| {
            let on = chosen[i];
            let mark = div().size(px(16.)).flex_none().rounded(px(4.)).border_1().flex().items_center().justify_center();
            let mark = if on { mark.border_color(rgb(CREAM)).child(div().size(px(7.)).rounded(px(2.)).bg(rgb(CREAM))) } else { mark.border_color(rgb(DIM)) };
            let here = match s {
                s if s.whole => label("All of it").text_color(rgb(CREAM)),
                s if s.have == 0 => label("Not here").text_color(rgb(DIM)),
                s => label(format!("Part of it, {:.0}%", (100.0 * s.have as f64 / s.set.bytes as f64).clamp(1.0, 99.0))),
            };
            let how = match model.map(|m| m.sets[i]) {
                Some(Done { rate: Some(rate), .. }) => readout(format!("{rate:.1}")).text_size(px(15.)),
                Some(d) if d.clips > 0 => label(format!("{} of {} clips done", count(d.clips as u64), count(d.of as u64))),
                Some(_) if s.whole => label("Not run yet").text_color(rgb(DIM)),
                _ if s.have > 0 && !s.whole => label("Needs the whole set").text_color(rgb(DIM)),
                _ => div(),
            };
            div()
                .id(("full-set", i))
                .h(px(42.))
                .flex()
                .items_center()
                .gap(px(24.))
                .border_b_1()
                .border_color(alpha(HAIR, 0.6))
                .when(free, |d| {
                    d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(chosen) = &mut this.full.chosen {
                            chosen[i] = !chosen[i];
                        }
                        this.full.done = None;
                        cx.notify();
                    }))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(mark)
                        .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).text_color(rgb(if on { CREAM } else { SLATE })).child(s.set.title)),
                )
                .child(div().w(SPEECH).flex_none().child(label(format!("{:.1} hours, {} clips", hours(s.set.secs), count(s.set.clips)))))
                .child(div().w(DOWNLOAD).flex_none().child(readout(gigabytes(s.set.bytes))))
                .child(div().w(HERE).flex_none().child(here))
                .child(div().w(WRONGS).flex_none().child(how))
        });
        let rows: Vec<_> = rows.collect();
        let average = model.filter(|m| m.sets.iter().any(|s| s.rate.is_some())).map(|m| {
            let finished = m.sets.iter().filter(|s| s.rate.is_some()).count();
            div().py(px(14.)).flex().items_baseline().justify_end().child(match m.average() {
                Some(a) => div().flex().items_baseline().gap(px(24.)).child(label("Average of the seven")).child(div().w(WRONGS).flex_none().child(readout(format!("{a:.1}")).text_size(px(17.)))),
                None => label(format!("{} is done on {finished} of the {} sets. The average waits until it has all of them.", m.name, FULL.len())),
            })
        });
        let foot = self.full_foot(&look, chosen, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().id("full").flex_1().min_h_0().overflow_y_scroll().child(page(
                    div().pt(px(30.)).pb(px(28.)).child(head).children(models).child(columns).children(rows).children(average),
                )),
            )
            .child(div().flex_none().border_t_1().border_color(rgb(HAIR)).child(page(foot)))
            .into_any_element()
    }

    /// What the chosen sets would cost, always in view, and the one thing to do next.
    fn full_foot(&self, look: &Look, chosen: [bool; FULL.len()], cx: &mut Context<Self>) -> Div {
        let foot = div().min_h(px(132.)).py(px(20.)).flex().items_center().gap(px(36.));
        if let Some(busy) = self.full_busy() {
            return foot
                .child(div().flex_1().min_w_0().mt(px(-16.)).child(Self::progress(busy)))
                .child(button("full-stop", "Stop", false).on_click(cx.listener(|this, _, _, cx| this.stop(cx))));
        }
        let sets: Vec<usize> = (0..FULL.len()).filter(|&i| chosen[i]).collect();
        let missing: Vec<usize> = sets.iter().copied().filter(|&i| !look.sets[i].whole).collect();
        let bytes: u64 = missing.iter().map(|&i| look.sets[i].set.bytes - look.sets[i].have).sum();
        let model = look.models.iter().find(|m| Some(&m.id) == self.full.model.as_ref());
        let tight = look.free.is_some_and(|free| !missing.is_empty() && free < bytes + SPARE);

        let figure = |value: String, about: String| div().flex_none().child(readout(value).text_size(px(19.)).line_height(px(28.))).child(label(about));
        let mut line = foot;
        if !missing.is_empty() {
            line = line.child(figure(gigabytes(bytes), "to download".into()));
        }
        if let Some(free) = look.free {
            line = line.child(figure(gigabytes(free), "free on this drive".into()));
        }
        let busy_elsewhere = self.busy.is_some();
        let time = match model {
            _ if sets.is_empty() => label("Choose a set to see what it would cost."),
            None => label("Get a model in Models first, and this can say how long it would take."),
            Some(m) => match (m.time(sets.iter().copied()), m.speed) {
                (Some(t), Some(_)) if t <= 0.0 => label(format!("{} has finished every set you've chosen.", m.name)),
                (Some(t), Some(s)) => figure(roughly(t), format!("for {}, an estimate", m.name)).child(
                    label(format!("It did {} of speech here at {:.0} times real time", spoken(s.over), s.times)).text_color(rgb(DIM)),
                ),
                _ => label(format!("Run {} on the test clips in Models first, and this can say how long it would take.", m.name)),
            },
        };
        let say = if let Some((_, why)) = self.trouble.as_ref().filter(|t| t.0 == GETTING) {
            Some(label(why.clone()).text_color(rgb(CREAM)))
        } else if busy_elsewhere {
            Some(label("Something else is running in Models."))
        } else if tight {
            Some(label(format!("Not enough room: this needs {} free.", gigabytes(bytes + SPARE))).text_color(rgb(CREAM)))
        } else {
            self.full.done.clone().map(label)
        };
        let action: Option<Stateful<Div>> = self.full.next(look).map(|next| {
            let text = match &next {
                Next::Get(sets) if sets.iter().any(|&i| look.sets[i].have > 0) => "Carry on downloading".to_string(),
                Next::Get(_) => format!("Download {}", gigabytes(bytes)),
                Next::Run(_, sets, _) => {
                    let begun = model.is_some_and(|m| sets.iter().any(|&i| m.sets[i].clips > 0));
                    format!("{} {}", if begun { "Carry on with" } else { "Run" }, model.map_or("", |m| &m.name))
                }
            };
            let can = !tight && !busy_elsewhere;
            let b = button("full-go", text, can);
            if can { b.on_click(cx.listener(|this, _, _, cx| this.full_go(cx))) } else { b.opacity(0.4).cursor_default() }
        });
        line.child(div().flex_1().min_w_0().child(time))
            .child(div().flex_none().max_w(px(280.)).flex().flex_col().items_end().gap(px(8.)).children(action).children(say))
    }
}

fn hours(secs: u64) -> f64 {
    secs as f64 / 3600.0
}

fn gigabytes(bytes: u64) -> String {
    match bytes as f64 / 1e9 {
        g if g >= 0.95 => format!("{g:.1} GB"),
        g => format!("{:.0} MB", g * 1000.0),
    }
}

/// 69985 as "69,985".
fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A length of time as loosely as an estimate deserves.
fn roughly(secs: f32) -> String {
    let (mins, hours) = (secs / 60.0, secs / 3600.0);
    match () {
        _ if mins < 1.5 => "About a minute".into(),
        _ if mins < 55.0 => format!("About {mins:.0} minutes"),
        _ if hours < 1.25 => "About an hour".into(),
        _ if hours < 4.75 => format!("About {} hours", (hours * 2.0).round() / 2.0),
        _ if hours < 36.0 => format!("About {hours:.0} hours"),
        _ => format!("About {:.0} days", hours / 24.0),
    }
}

fn spoken(secs: f32) -> String {
    if secs >= 5400.0 { format!("{:.1} hours", secs / 3600.0) } else { format!("{:.0} minutes", secs / 60.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!([0, 999, 1000, 69_985, 1_234_567].map(count), ["0", "999", "1,000", "69,985", "1,234,567"]);
        assert_eq!([220_845_008, 1_848_264_937].map(gigabytes), ["221 MB", "1.8 GB"]);
        let said = [20.0, 1500.0, 3500.0, 5400.0, 9000.0, 25_000.0, 200_000.0].map(roughly);
        assert_eq!(said, ["About a minute", "About 25 minutes", "About an hour", "About 1.5 hours", "About 2.5 hours", "About 7 hours", "About 2 days"]);
    }
}
