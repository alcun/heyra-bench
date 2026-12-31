//! Rea a few passages aloud and see which model hears you best. One thing at a time:
//! start, read each passage, choose models, wait, see your result. The microphone is open
//! only while a passage waits to be read, or while you check the level.

mod draw;
mod runs;
#[cfg(debug_assertions)]
mod sample;
mod score;
mod takes;

use std::sync::Arc;
use std::time::Duration;

use bench_core::store::Library;
use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, FontWeight, HighlightStyle, IntoElement, KeyDownEvent, Render, ScrollHandle, SharedString,
    StrikethroughStyle, StyledText, Window, div, prelude::*, px, relative, rgb, linear_color_stop, linear_gradient,
};

use crate::bench::Bench;
use crate::player::Cue;
use crate::recorder::{self, Mic, Recorder, State, Trouble};
use crate::theme::*;
use runs::{Runs, Stage};
use score::{Mark, Marked, Scored};
use takes::Passage;

/// A take is stopped here, in case someone walks off.
const LONGEST_SECS: f32 = 120.0;
/// Shorter than this was a slip of the finger.
const SHORTEST_SECS: f32 = 1.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Start,
    Read,
    Models,
    Running,
    Result,
}

/// Where the open passage has got to.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Ready,
    Recording,
    /// Recorded. `saved` once it's on disk.
    Review { saved: bool },
    /// Reading or writing the disk.
    Busy,
}

/// A recording on the player, or ready to be.
struct Clip {
    n: usize,
    samples: Arc<Vec<f32>>,
    rate: u32,
    peaks: Arc<Vec<f32>>,
    /// Seconds in, kept here because other screens share the player.
    at: f32,
    playing: bool,
}

impl Clip {
    fn new(n: usize, samples: Vec<f32>, rate: u32) -> Clip {
        Clip { n, peaks: Arc::new(draw::peaks(&samples)), samples: Arc::new(samples), rate, at: 0.0, playing: false }
    }

    fn secs(&self) -> f32 {
        self.samples.len() as f32 / self.rate.max(1) as f32
    }
}

struct Choice {
    id: String,
    name: String,
    note: String,
    here: bool,
    on: bool,
}

pub struct Voice {
    bench: Entity<Bench>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    passages: Vec<Passage>,
    /// Which passages have a recording. None while finding out.
    kept: Option<Vec<bool>>,
    step: Step,
    at: usize,
    phase: Phase,
    recorder: Option<Recorder>,
    /// The start page is showing the level.
    checking: bool,
    /// A short window: everything sits closer.
    compact: bool,
    /// Counts redraws, to notice when this screen isn't the one showing.
    drawn: usize,
    mics: Vec<Mic>,
    default_mic: Option<String>,
    /// None is the computer's default.
    mic: Option<Mic>,
    choosing_mic: bool,
    clip: Option<Clip>,
    choices: Vec<Choice>,
    runs: Option<Runs>,
    /// Counts runs, so a stopped one's updates end.
    run: usize,
    /// None while working it out; Some(None) when there's nothing to show.
    scored: Option<Option<Arc<Scored>>>,
    scored_from: Option<Arc<Library>>,
    deleting: bool,
    /// The last thing that needs saying, if anything.
    notice: Option<String>,
    sample: bool,
}

impl Voice {
    pub fn new(bench: Entity<Bench>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Voice {
            bench: bench.clone(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            passages: takes::passages(),
            kept: None,
            step: Step::Start,
            at: 0,
            phase: Phase::Busy,
            recorder: None,
            checking: false,
            compact: false,
            drawn: 0,
            mics: Vec::new(),
            default_mic: None,
            mic: None,
            choosing_mic: false,
            clip: None,
            choices: Vec::new(),
            runs: None,
            run: 0,
            scored: None,
            scored_from: None,
            deleting: false,
            notice: None,
            sample: false,
        };
        #[cfg(debug_assertions)]
        this.open_sample(cx);
        cx.observe(&bench, |this, _, cx| this.rescore(cx)).detach();
        this.find_takes(cx);
        this.find_mics(cx);
        this.rescore(cx);
        this
    }

    fn root(&self, cx: &Context<Self>) -> std::path::PathBuf {
        self.bench.read(cx).library.root.clone()
    }

    fn kept(&self, n: usize) -> bool {
        self.kept.as_ref().is_some_and(|k| k[n])
    }

    fn count(&self) -> usize {
        self.kept.iter().flatten().filter(|k| **k).count()
    }

    fn find_takes(&mut self, cx: &mut Context<Self>) {
        let root = self.root(cx);
        cx.spawn(async move |this, cx| {
            let kept = cx.background_executor().spawn(async move { takes::load(&root, &takes::passages()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.kept = Some(kept);
                cx.notify();
            });
        })
        .detach();
    }

    // The microphone.

    fn find_mics(&mut self, cx: &mut Context<Self>) {
        if self.sample {
            let mic = |name: &str| Mic { id: name.into(), name: name.into() };
            self.mics = vec![mic("Desk microphone"), mic("Headset")];
            self.default_mic = Some("Desk microphone".into());
            return;
        }
        cx.spawn(async move |this, cx| {
            let (mics, default) = cx.background_executor().spawn(async { recorder::mics() }).await;
            let _ = this.update(cx, |this, cx| {
                (this.mics, this.default_mic) = (mics, default);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_mic(&mut self, cx: &mut Context<Self>) {
        self.bench.read(cx).player.pause();
        self.recorder = Some(self.new_recorder());
        // This screen redraws every frame while the microphone is open. When that stops, it isn't
        // showing any more (another screen, a minimised window), so nothing should be listening.
        cx.spawn(async move |this, cx| {
            let (mut last, mut still) = (0, 0);
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let open = this.update(cx, |this, cx| {
                    still = if this.drawn == last { still + 1 } else { 0 };
                    last = this.drawn;
                    if still >= 3 && this.recorder.is_some() {
                        this.close_mic();
                        if this.phase == Phase::Recording {
                            this.phase = Phase::Ready;
                            this.notice = Some("Recording stopped because you left this screen. Nothing was kept.".into());
                        }
                        cx.notify();
                    }
                    this.recorder.is_some()
                });
                if !open.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn new_recorder(&self) -> Recorder {
        #[cfg(debug_assertions)]
        if self.sample {
            return Recorder::pretend();
        }
        Recorder::open(self.mic.as_ref().map(|m| m.id.clone()))
    }

    fn close_mic(&mut self) {
        (self.recorder, self.checking) = (None, false);
    }

    // Reading the passages.

    fn open_passage(&mut self, n: usize, cx: &mut Context<Self>) {
        self.stop_playing(cx);
        self.close_mic();
        (self.step, self.at, self.clip, self.notice) = (Step::Read, n, None, None);
        if !self.kept(n) {
            // Rendering opens the microphone.
            self.phase = Phase::Ready;
            return cx.notify();
        }
        self.phase = Phase::Busy;
        let root = self.root(cx);
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { takes::read(&root, n).map(|(s, r)| Clip::new(n, s, r)) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.step != Step::Read || this.at != n || this.phase != Phase::Busy {
                    return;
                }
                match read {
                    Ok(clip) => (this.clip, this.phase) = (Some(clip), Phase::Review { saved: true }),
                    Err(e) => {
                        this.notice = Some(format!("That recording couldn't be opened, so it needs reading again. {e}"));
                        this.phase = Phase::Ready;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The first passage still to read, or on to the models.
    fn carry_on(&mut self, cx: &mut Context<Self>) {
        let count = self.passages.len();
        let from = if self.step == Step::Read { self.at + 1 } else { 0 };
        match (from..count).chain(0..from.min(count)).find(|n| !self.kept(*n)) {
            Some(n) => self.open_passage(n, cx),
            None => self.open_models(cx),
        }
    }

    fn begin(&mut self, cx: &mut Context<Self>) {
        let Some(recorder) = self.recorder.as_ref().filter(|r| r.state() == State::Live) else { return };
        if self.phase == Phase::Ready {
            recorder.begin();
            (self.phase, self.notice) = (Phase::Recording, None);
            cx.notify();
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Recording {
            return;
        }
        let Some(recorder) = &self.recorder else { return };
        let (samples, rate) = recorder.end();
        self.phase = Phase::Ready;
        let secs = samples.len() as f32 / rate.max(1) as f32;
        let peak = samples.iter().fold(0.0f32, |p, x| p.max(x.abs()));
        if secs < SHORTEST_SECS {
            self.notice = Some("That was too short to keep. Record, read the passage, then stop.".into());
        } else if peak < 0.001 {
            self.notice = Some("Nothing was heard. Check the microphone isn't muted, then try again.".into());
        } else {
            let words = self.passages[self.at].text.split_whitespace().count() as f32;
            self.notice = if peak >= 0.995 {
                Some("That was loud enough to distort. Move back a little if you record it again.".into())
            } else if peak < 0.03 {
                Some("That was very quiet. Move closer if you record it again.".into())
            } else if words / secs > 6.0 {
                Some("That was quick. Listen back to check it's all there.".into())
            } else {
                None
            };
            self.close_mic();
            self.clip = Some(Clip::new(self.at, samples, rate));
            self.phase = Phase::Review { saved: false };
        }
        cx.notify();
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Review { .. }) {
            self.stop_playing(cx);
            // One already kept stays on disk until another replaces it.
            (self.clip, self.notice, self.phase) = (None, None, Phase::Ready);
            cx.notify();
        }
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        self.stop_playing(cx);
        let Some(clip) = &self.clip else { return };
        match self.phase {
            Phase::Review { saved: true } => return self.carry_on(cx),
            Phase::Review { saved: false } => {}
            _ => return,
        }
        self.phase = Phase::Busy;
        let (root, n, samples, rate) = (self.root(cx), clip.n, clip.samples.clone(), clip.rate);
        cx.spawn(async move |this, cx| {
            let saved =
                cx.background_executor().spawn(async move { takes::save(&root, &takes::passages(), n, &samples, rate) }).await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(()) => {
                    if let Some(kept) = &mut this.kept {
                        kept[n] = true;
                    }
                    this.bench.update(cx, |b, cx| b.reload(cx));
                    // Unless they went elsewhere while it was saving.
                    if this.step == Step::Read && this.at == n && this.phase == Phase::Busy {
                        this.carry_on(cx);
                    }
                }
                Err(e) => {
                    this.phase = Phase::Review { saved: false };
                    this.notice = Some(format!("It couldn't be saved: {e}"));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    // Listening back.

    fn stop_playing(&mut self, cx: &mut Context<Self>) {
        if let Some(clip) = self.clip.as_mut().filter(|c| c.playing) {
            let player = &self.bench.read(cx).player;
            player.pause();
            (clip.at, clip.playing) = (player.position(), false);
        }
    }

    fn play_or_pause(&mut self, cx: &mut Context<Self>) {
        if self.clip.as_ref().is_some_and(|c| c.playing) {
            self.stop_playing(cx);
            return cx.notify();
        }
        let Some(clip) = &mut self.clip else { return };
        let player = &self.bench.read(cx).player;
        if !player.has_output() {
            self.notice = Some("There are no speakers or headphones to play it on.".into());
            return cx.notify();
        }
        if clip.at >= clip.secs() - 0.05 {
            clip.at = 0.0;
        }
        player.load(clip.samples.clone(), clip.rate);
        player.seek(clip.at);
        player.play();
        clip.playing = true;
        cx.notify();
    }

    /// Play a recording from the result, or pause it.
    fn play_passage(&mut self, n: usize, cx: &mut Context<Self>) {
        if self.clip.as_ref().is_some_and(|c| c.n == n) {
            return self.play_or_pause(cx);
        }
        self.stop_playing(cx);
        let root = self.root(cx);
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { takes::read(&root, n).map(|(s, r)| Clip::new(n, s, r)) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.step != Step::Result || this.deleting {
                    return;
                }
                this.stop_playing(cx);
                match read {
                    Ok(clip) => {
                        this.clip = Some(clip);
                        this.play_or_pause(cx);
                    }
                    Err(e) => {
                        this.notice = Some(format!("That recording couldn't be opened: {e}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    // Models.

    fn open_models(&mut self, cx: &mut Context<Self>) {
        self.stop_playing(cx);
        self.close_mic();
        let root = self.root(cx);
        let was: Vec<(String, bool)> = self.choices.drain(..).map(|c| (c.id, c.on)).collect();
        self.choices = bench_core::models::list()
            .into_iter()
            .map(|m| {
                let here = m.find(&root).is_some() || (self.sample && m.id != "bark-3.0-clean");
                let on = was.iter().find(|w| w.0 == m.id).map_or(here, |w| w.1);
                Choice { here, on, id: m.id, name: m.name, note: m.note }
            })
            // The person's own, unless their files have gone.
            .chain(bench_core::custom::list(&root).into_iter().filter(|c| c.here(&root)).map(|c| {
                let on = was.iter().find(|w| w.0 == c.id).is_none_or(|w| w.1);
                Choice { here: true, on, id: c.id, name: c.name, note: "Added by you".into() }
            }))
            .collect();
        self.choices.sort_by_key(|c| !c.here);
        (self.step, self.clip, self.notice) = (Step::Models, None, None);
        cx.notify();
    }

    fn run_models(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<(String, String)> =
            self.choices.iter().filter(|c| c.on).map(|c| (c.id.clone(), c.name.clone())).collect();
        if chosen.is_empty() || self.count() == 0 {
            return;
        }
        #[cfg(debug_assertions)]
        let start = if self.sample { sample::start } else { runs::start };
        #[cfg(not(debug_assertions))]
        let start = runs::start;
        self.runs = Some(Runs::new(chosen, start));
        (self.step, self.notice) = (Step::Running, None);
        self.run += 1;
        let run = self.run;
        cx.spawn(async move |this, cx| {
            loop {
                let going = this.update(cx, |this, cx| {
                    let Some(runs) = this.runs.as_mut().filter(|_| this.run == run) else { return false };
                    if runs.step() {
                        cx.notify();
                    }
                    if !runs.over() {
                        return true;
                    }
                    if runs.any_done() {
                        this.scored = None;
                        this.scored_from = None;
                        let bench = this.bench.clone();
                        bench.read(cx).player.cue(Cue::Done);
                        bench.update(cx, |b, cx| b.reload(cx));
                        this.step = Step::Result;
                        this.notice = runs_notice(this.runs.as_ref());
                    }
                    cx.notify();
                    false
                });
                if !going.unwrap_or(false) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(60)).await;
            }
        })
        .detach();
        cx.notify();
    }

    fn stop_run(&mut self, cx: &mut Context<Self>) {
        self.run += 1;
        self.runs = None;
        self.open_models(cx);
    }

    // The result.

    fn rescore(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).library.clone();
        if self.scored_from.as_ref().is_some_and(|l| Arc::ptr_eq(l, &library)) {
            return;
        }
        self.scored_from = Some(library.clone());
        cx.spawn(async move |this, cx| {
            let from = library.clone();
            let scored = cx.background_executor().spawn(async move { Scored::of(&library).map(Arc::new) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.scored_from.as_ref().is_some_and(|l| Arc::ptr_eq(l, &from)) {
                    this.scored = Some(scored);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn go_home(&mut self, cx: &mut Context<Self>) {
        self.stop_playing(cx);
        self.close_mic();
        (self.step, self.clip, self.notice, self.deleting) = (Step::Start, None, None, false);
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        // Nothing may be reading them, or holding them in memory to play.
        self.run += 1;
        (self.runs, self.clip) = (None, None);
        self.close_mic();
        self.bench.read(cx).player.load(Arc::new(Vec::new()), 0);
        self.kept = None;
        let root = self.root(cx);
        cx.spawn(async move |this, cx| {
            let gone = cx.background_executor().spawn(async move { takes::delete_all(&root) }).await;
            let _ = this.update(cx, |this, cx| {
                this.go_home(cx);
                this.scored = Some(None);
                this.notice = Some(match gone {
                    Ok(()) => "Your recordings are deleted.".into(),
                    Err(e) => format!("Some recordings couldn't be deleted: {e}"),
                });
                this.find_takes(cx);
                this.bench.update(cx, |b, cx| b.reload(cx));
            });
        })
        .detach();
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &e.keystroke.modifiers;
        if e.is_held || m.control || m.alt || m.platform || self.step != Step::Read || self.deleting {
            return;
        }
        match (e.keystroke.key.as_str(), self.phase) {
            ("space", Phase::Ready) => self.begin(cx),
            ("space", Phase::Recording) => self.finish(cx),
            ("space", Phase::Review { .. }) => self.play_or_pause(cx),
            ("enter", Phase::Review { .. }) => self.keep(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // Drawing.

    fn level(&self) -> gpui::Canvas<()> {
        let (readings, part) = self.recorder.as_ref().map(Recorder::readings).unwrap_or_default();
        draw::live(readings, part)
    }

    /// What stops us hearing them, if anything.
    fn trouble(&self) -> Option<Trouble> {
        let recorder = self.recorder.as_ref()?;
        match recorder.state() {
            State::Failed(t) => Some(t),
            _ => None,
        }
    }

    fn trouble_view(&self, trouble: &Trouble, cx: &mut Context<Self>) -> Div {
        column()
            .gap(px(20.))
            .child(body(trouble.words()).max_w(px(560.)).text_color(rgb(CREAM)))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(button("again", "Try again", true).on_click(cx.listener(|this, _, _, cx| {
                        this.find_mics(cx);
                        this.open_mic(cx)
                    })))
                    .when(cfg!(windows) && *trouble == Trouble::Blocked, |d| {
                        d.child(
                            button("settings", "Open Windows settings", false)
                                .on_click(|_, _, cx| cx.open_url("ms-settings:privacy-microphone")),
                        )
                    })
                    .child(button("other-mic", "Choose another microphone", false).on_click(cx.listener(|this, _, _, cx| {
                        this.go_home(cx);
                        this.find_mics(cx);
                        this.choosing_mic = true;
                    }))),
            )
    }

    fn start_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (count, total) = (self.count(), self.passages.len());
        let finding = self.kept.is_none();
        let has_result = matches!(&self.scored, Some(Some(_))) && count > 0;
        let trouble = self.trouble();
        let main = match count {
            0 => "Start reading",
            c if c == total => "Choose models",
            _ => "Carry on",
        };
        let mic_name = match &self.mic {
            Some(m) => m.name.clone(),
            None => self.default_mic.clone().unwrap_or_else(|| "No microphone found".into()),
        };
        let level: AnyElement = match &trouble {
            Some(t) => self.trouble_view(t, cx).justify_center().h(px(if self.compact { 64. } else { 120. })).into_any_element(),
            None => div().h(px(if self.compact { 64. } else { 120. })).w_full().child(self.level()).into_any_element(),
        };
        let dead = self.recorder.as_ref().is_some_and(Recorder::dead);
        page(self.compact)
            .child(
                column()
                    .gap(px(18.))
                    .child(div().font_family(DISPLAY).text_size(px(40.)).line_height(px(48.)).child("Which model understands you best?"))
                    .child(
                        body(
                            "Read eight short passages aloud, about three minutes in all. Then run the models on your recordings and see which gets the fewest words wrong.",
                        )
                        .text_size(px(17.))
                        .line_height(px(27.))
                        .max_w(px(640.)),
                    )
                    .child(
                        body("Your recordings never leave this computer, and you can delete them whenever you like.")
                            .text_size(px(17.))
                            .line_height(px(27.))
                            .text_color(rgb(CREAM))
                            .max_w(px(640.)),
                    ),
            )
            .when(!self.choosing_mic, |d| d.child(level))
            .child(
                column()
                    .gap(px(14.))
                    .when(trouble.is_none(), |d| {
                        d.child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(14.))
                                .child(label("Microphone"))
                                .child(div().text_size(px(15.)).child(mic_name))
                                .when(self.mics.len() > 1, |d| {
                                    d.child(quiet("change", if self.choosing_mic { "Close" } else { "Change" }).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.choosing_mic = !this.choosing_mic;
                                            cx.notify();
                                        }),
                                    ))
                                })
                                .when(!self.mics.is_empty(), |d| {
                                    d.child(quiet("check", if self.checking { "Stop checking" } else { "Check the level" }).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            if this.checking {
                                                this.close_mic();
                                                cx.notify();
                                            } else {
                                                this.checking = true;
                                                this.open_mic(cx);
                                            }
                                        }),
                                    ))
                                }),
                        )
                    })
                    .when(self.choosing_mic && trouble.is_none(), |d| {
                        let using = self.mic.as_ref().map(|m| &m.name).or(self.default_mic.as_ref()).cloned();
                        d.child(column().gap(px(4.)).children(self.mics.iter().enumerate().map(|(i, m)| {
                            let (on, mic) = (using.as_ref() == Some(&m.name), m.clone());
                            div()
                                .id(("mic", i))
                                .py(px(5.))
                                .text_size(px(15.))
                                .text_color(rgb(if on { CREAM } else { SLATE }))
                                .hover(|d| d.text_color(rgb(CREAM)))
                                .cursor_pointer()
                                .child(m.name.clone())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    (this.mic, this.choosing_mic, this.checking) = (Some(mic.clone()), false, true);
                                    this.open_mic(cx);
                                }))
                        })))
                    })
                    .when(self.checking && trouble.is_none(), |d| {
                        d.child(label(if dead {
                            DEAD
                        } else {
                            "Say something. The line should move with your voice. Nothing is being recorded."
                        }))
                    }),
            )
            .child(
                column()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(big("start", main, true).when(finding, |b| b.opacity(0.5)).on_click(cx.listener(
                                |this, _, _, cx| {
                                    if this.kept.is_some() {
                                        this.carry_on(cx);
                                    }
                                },
                            )))
                            .when(has_result, |d| {
                                d.child(big("result", "See your result", false).on_click(cx.listener(|this, _, _, cx| {
                                    this.close_mic();
                                    (this.step, this.notice) = (Step::Result, None);
                                    cx.notify();
                                })))
                            })
                            .when(count > 0, |d| {
                                d.child(label(if count == total {
                                    format!("All {total} passages recorded")
                                } else {
                                    format!("{count} of {total} passages recorded")
                                }).ml(px(8.)))
                            }),
                    )
                    .when(count > 0, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(20.))
                                .when(count == total, |d| {
                                    d.child(quiet("again", "Go through the recordings").on_click(cx.listener(|this, _, _, cx| {
                                        this.open_passage(0, cx);
                                    })))
                                })
                                .child(self.delete_link(cx)),
                        )
                    })
                    .children(self.notice.clone().map(|n| label(n).text_color(rgb(CREAM)))),
            )
            .into_any_element()
    }

    fn delete_link(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        quiet("delete", "Delete my recordings").on_click(cx.listener(|this, _, _, cx| {
            this.stop_playing(cx);
            this.close_mic();
            this.deleting = true;
            cx.notify();
        }))
    }

    fn delete_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.count();
        let what = if count == 1 { "your recording".to_string() } else { format!("your {count} recordings") };
        page(self.compact)
            .child(
                column()
                    .gap(px(18.))
                    .child(title(format!("Delete {what}?")))
                    .child(
                        body("The recordings and what every model wrote from them are deleted from this computer. They can't be brought back.")
                            .max_w(px(560.)),
                    )
                    .child(
                        div()
                            .pt(px(14.))
                            .flex()
                            .gap(px(12.))
                            .child(big("keep-them", "Keep them", true).on_click(cx.listener(|this, _, _, cx| {
                                this.deleting = false;
                                cx.notify();
                            })))
                            .child(big("really", "Delete them", false).on_click(cx.listener(|this, _, _, cx| this.delete(cx)))),
                    ),
            )
            .into_any_element()
    }

    /// Where you are in the passages; each one a way back to it.
    fn ticks(&self, cx: &mut Context<Self>) -> Div {
        let locked = matches!(self.phase, Phase::Recording | Phase::Busy);
        div().flex().gap(px(6.)).children((0..self.passages.len()).map(|n| {
            let color = if n == self.at { CREAM } else if self.kept(n) { SLATE } else { HAIR };
            div()
                .id(("passage", n))
                .py(px(10.))
                .child(div().w(px(30.)).h(px(3.)).rounded_full().bg(rgb(color)))
                .when(!locked, |d| {
                    d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        if n != this.at {
                            this.open_passage(n, cx)
                        }
                    }))
                })
        }))
    }

    fn read_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.phase == Phase::Ready && self.recorder.is_none() {
            self.open_mic(cx);
        }
        if self.recorder.as_ref().is_some_and(|r| r.seconds() > LONGEST_SECS) {
            self.finish(cx);
        }
        let trouble = self.trouble();
        if trouble.is_some() && self.phase == Phase::Recording {
            // It went mid-take: what there is isn't the whole passage.
            self.phase = Phase::Ready;
        }
        let state = self.recorder.as_ref().map(Recorder::state);
        let dead = self.recorder.as_ref().is_some_and(Recorder::dead);
        let passage = &self.passages[self.at];
        let recording = self.phase == Phase::Recording;

        let middle: AnyElement = match (&self.clip, &trouble) {
            (_, Some(t)) => self.trouble_view(t, cx).into_any_element(),
            (Some(clip), _) => div()
                .size_full()
                .child(draw::take(clip.peaks.clone(), clip.at / clip.secs().max(0.01), clip.playing))
                .into_any_element(),
            _ => div().size_full().child(self.level()).into_any_element(),
        };
        let time = match (&self.clip, &self.recorder) {
            (Some(c), _) if c.at > 0.0 => format!("{} of {}", clock(c.at), clock(c.secs())),
            (Some(c), _) => clock(c.secs()),
            (_, Some(r)) if recording => clock(r.seconds()),
            _ => String::new(),
        };
        let actions = div().flex().items_center().gap(px(12.)).h(px(52.));
        let actions = match self.phase {
            _ if trouble.is_some() => actions,
            Phase::Ready => actions
                .child(
                    big("record", "Record", true)
                        .when(state != Some(State::Live), |b| b.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| this.begin(cx))),
                )
                .child(hint(if state == Some(State::Live) { "or press space, then read it aloud" } else { "Opening the microphone" })),
            Phase::Recording => actions
                .child(big("stop", "Stop", true).on_click(cx.listener(|this, _, _, cx| this.finish(cx))))
                .child(hint("or press space when you've finished")),
            Phase::Review { saved } => actions
                .child(
                    big("keep", if saved { "Next" } else { "Keep it" }, true)
                        .on_click(cx.listener(|this, _, _, cx| this.keep(cx))),
                )
                .child(
                    big("listen", if self.clip.as_ref().is_some_and(|c| c.playing) { "Pause" } else { "Listen back" }, false)
                        .on_click(cx.listener(|this, _, _, cx| this.play_or_pause(cx))),
                )
                .child(big("redo", "Record again", false).on_click(cx.listener(|this, _, _, cx| this.redo(cx))))
                .child(hint(if saved { "Enter for the next, space to listen" } else { "Enter to keep, space to listen" })),
            Phase::Busy => actions.child(hint("One moment")),
        };
        let note = match (&self.notice, dead && !self.phase_has_clip()) {
            (_, true) => Some(DEAD.to_string()),
            (n, _) => n.clone(),
        };
        let few = self.count();
        page(self.compact)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(self.ticks(cx))
                    .child(
                        div()
                            .flex()
                            .gap(px(20.))
                            .when(few > 0 && few < self.passages.len() && !recording, |d| {
                                d.child(quiet("enough", format!("Go on with {few}")).on_click(cx.listener(|this, _, _, cx| {
                                    this.open_models(cx);
                                })))
                            })
                            .when(self.phase != Phase::Busy, |d| {
                                d.child(quiet("leave", "Leave").on_click(cx.listener(|this, _, _, cx| this.go_home(cx))))
                            }),
                    ),
            )
            .child(
                column()
                    .gap(px(22.))
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .items_baseline()
                            .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(passage.title.clone()))
                            .child(label(passage.how.clone()).text_size(px(15.))),
                    )
                    .child(
                        div()
                            .text_size(px(if self.compact { 28. } else { 36. }))
                            .line_height(px(if self.compact { 41. } else { 54. }))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if self.phase_has_clip() { alpha(CREAM, 0.6) } else { alpha(CREAM, 1.0) })
                            .child(passage.text.clone()),
                    ),
            )
            .child(
                column()
                    .gap(px(18.))
                    .child(div().h(px(if self.compact { 64. } else { 110. })).w_full().flex().items_center().child(middle))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(actions)
                            .child(readout(time).text_color(rgb(if recording { GOLD } else { SLATE }))),
                    )
                    // Always there, so nothing jumps when it has something to say.
                    .child(div().h(px(20.)).children(note.map(|n| label(n).text_color(rgb(CREAM))))),
            )
            .into_any_element()
    }

    fn phase_has_clip(&self) -> bool {
        matches!(self.phase, Phase::Review { .. })
    }

    fn models_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (count, total) = (self.count(), self.passages.len());
        let on = self.choices.iter().filter(|c| c.on).count();
        let run = match on {
            0 => "Choose a model".to_string(),
            1 => "Run it".into(),
            n => format!("Run {n} models"),
        };
        let recorded = if count == total { format!("All {total} passages are recorded.") } else { format!("{count} of {total} passages are recorded.") };
        page(self.compact)
            .child(
                column().gap(px(14.)).child(title("Which models should listen?")).child(
                    body(format!("{recorded} Each model runs here, on this computer. Choose two or more to compare them.")).max_w(px(620.)),
                ),
            )
            .child(div().relative().flex().flex_col().min_h_0().child(column().id("models").min_h_0().overflow_y_scroll().pb(px(24.)).children(self.choices.iter().enumerate().map(|(i, c)| {
                let mark = div().size(px(18.)).flex_none().rounded(px(5.)).border_1().flex().items_center().justify_center();
                let mark = if c.on {
                    mark.border_color(rgb(CREAM)).child(div().size(px(8.)).rounded(px(2.)).bg(rgb(CREAM)))
                } else {
                    mark.border_color(rgb(DIM))
                };
                div()
                    .id(("model", i))
                    .py(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    .when(i > 0, |d| d.border_t_1().border_color(alpha(HAIR, 0.6)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choices[i].on = !this.choices[i].on;
                        cx.notify();
                    }))
                    .child(mark)
                    .child(
                        column()
                            .flex_1()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(19.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(if c.on { CREAM } else { SLATE }))
                                    .child(c.name.clone()),
                            )
                            .child(label(c.note.clone())),
                    )
                    .child(label(if c.here { "On this computer" } else { "Downloads first" }))
            })))
            // A list that runs on fades out instead of looking finished.
            .child(div().absolute().bottom_0().left_0().right_0().h(px(32.)).bg(linear_gradient(
                180.,
                linear_color_stop(alpha(GROUND, 0.0), 0.),
                linear_color_stop(rgb(GROUND), 1.),
            ))))
            .child(
                column()
                    .gap(px(18.))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(
                                big("run", run, on > 0)
                                    .when(on == 0 || count == 0, |b| b.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, cx| this.run_models(cx))),
                            )
                            .child(big("back", "Back", false).on_click(cx.listener(|this, _, _, cx| this.go_home(cx)))),
                    )
                    .children(self.notice.clone().map(|n| label(n).text_color(rgb(CREAM)))),
            )
            .into_any_element()
    }

    fn running_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(runs) = &self.runs else { return div().into_any_element() };
        let Some(now) = runs.current() else { return div().into_any_element() };
        let over = runs.over();
        let (doing, part) = match &now.stage {
            Stage::Waiting | Stage::Starting => ("Getting ready".to_string(), None),
            Stage::Downloading(done, Some(total)) => (
                format!("Downloading, {} of {} MB", done / 1_000_000, total / 1_000_000),
                Some(*done as f32 / (*total).max(1) as f32),
            ),
            Stage::Downloading(done, None) => (format!("Downloading, {} MB so far", done / 1_000_000), None),
            Stage::Hearing(done, total) => {
                (format!("Heard {done} of your {total} passages"), Some(*done as f32 / (*total).max(1) as f32))
            }
            Stage::Done => ("Done".into(), Some(1.0)),
            Stage::Failed(_) => ("Didn't finish".into(), None),
        };
        let others = runs.entries.iter().filter(|e| !std::ptr::eq(*e, now)).map(|e| {
            let how = match &e.stage {
                Stage::Done => "done",
                Stage::Failed(_) => "didn't finish",
                _ => "next",
            };
            div().flex().gap(px(8.)).child(label(e.name.clone()).text_color(rgb(CREAM))).child(label(how))
        });
        let head = if over { "No model could run".to_string() } else { now.name.clone() };
        page(self.compact)
            .child(
                column()
                    .gap(px(16.))
                    .child(div().font_family(DISPLAY).text_size(px(40.)).line_height(px(48.)).child(head))
                    .when(!over, |d| {
                        d.child(body(doing).text_size(px(17.))).child(
                            div().h(px(3.)).w_full().rounded_full().bg(rgb(HAIR)).child(
                                div().h_full().rounded_full().bg(rgb(GOLD)).w(relative(part.unwrap_or(0.0))),
                            ),
                        )
                    }),
            )
            .child(
                // Newest first, so the one arriving is always in view.
                div().id("arriving").flex_1().min_h_0().overflow_y_scroll().child(if over {
                    column().gap(px(14.)).children(runs.failed().map(|(e, why)| {
                        column().gap(px(4.)).child(div().text_size(px(17.)).child(e.name.clone())).child(body(why.to_string()))
                    }))
                } else {
                    column().gap(px(26.)).children(now.takes.iter().rev().enumerate().map(|(i, t)| {
                        let title = self.passage_title(&t.file);
                        let text = if t.text.trim().is_empty() { "It wrote nothing for this one.".into() } else { t.text.clone() };
                        column()
                            .gap(px(6.))
                            .child(label(title))
                            .child(
                                div()
                                    .text_size(px(if i == 0 { 22. } else { 16. }))
                                    .line_height(px(if i == 0 { 34. } else { 26. }))
                                    .text_color(rgb(if i == 0 { CREAM } else { SLATE }))
                                    .child(text),
                            )
                    }))
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(24.))
                    .child(if over {
                        big("retry", "Back to the models", true).on_click(cx.listener(|this, _, _, cx| this.stop_run(cx)))
                    } else {
                        big("stop-run", "Stop", false).on_click(cx.listener(|this, _, _, cx| this.stop_run(cx)))
                    })
                    .when(!over, |d| d.children(others)),
            )
            .into_any_element()
    }

    fn passage_title(&self, file: &str) -> String {
        (0..self.passages.len()).find(|n| takes::file(*n) == file).map_or(file.to_string(), |n| self.passages[n].title.clone())
    }

    fn result_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let scored = match &self.scored {
            None => return page(self.compact).justify_center().child(body("Working out your result")).into_any_element(),
            Some(None) => {
                return page(self.compact)
                    .justify_center()
                    .child(
                        column()
                            .gap(px(16.))
                            .child(title("No result yet"))
                            .child(body("Run a model on your recordings and what it heard appears here."))
                            .child(div().pt(px(10.)).flex().child(big("to-models", "Choose models", true).on_click(cx.listener(
                                |this, _, _, cx| if this.count() > 0 { this.open_models(cx) } else { this.go_home(cx) },
                            )))),
                    )
                    .into_any_element();
            }
            Some(Some(scored)) => scored.clone(),
        };
        let (headline, why) = scored.verdict();
        let count = scored.refs.len();
        let ranking = column().children(scored.rows.iter().enumerate().map(|(i, row)| {
            // The gap between those that can't be told apart and the rest.
            let first_behind = i > 0 && !row.level && scored.rows[i - 1].level;
            let line = div()
                .py(px(16.))
                .when(i > 0 && !first_behind, |d| d.border_t_1().border_color(alpha(HAIR, 0.6)))
                .flex()
                .items_center()
                .gap(px(20.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(24.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if row.level { CREAM } else { SLATE }))
                        .child(row.title.clone()),
                )
                .child(label(format!("{} wrong in {} words", row.wrong(), scored.total_words())))
                .child(
                    div()
                        .w(px(110.))
                        .text_right()
                        .font_family(MONO)
                        .text_size(px(24.))
                        .text_color(rgb(if row.level { CREAM } else { SLATE }))
                        .child(format!("{:.1}", scored.rate(row))),
                );
            column().when(first_behind, |d| d.pt(px(26.)).child(label("Clearly behind"))).child(line)
        }));
        let passages = (0..count).map(|k| self.passage_result(&scored, k, cx)).collect::<Vec<_>>();
        div()
            .id("your-result")
            .track_scroll(&self.scroll)
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                sheet()
                    .py(px(56.))
                    .gap(px(48.))
                    .child(
                        column()
                            .gap(px(18.))
                            .child(div().font_family(DISPLAY).text_size(px(40.)).line_height(px(48.)).child(headline))
                            .child(body(why).text_size(px(17.)).line_height(px(27.)).max_w(px(680.)))
                            .children(self.notice.clone().map(|n| body(n).text_color(rgb(CREAM)))),
                    )
                    .child(
                        column()
                            .child(
                                div().flex().justify_between().pb(px(6.)).child(label("On your voice")).child(label("Words wrong in every 100")),
                            )
                            .child(ranking),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(big("more", "Run other models", true).on_click(cx.listener(|this, _, _, cx| this.open_models(cx))))
                            .when(self.count() < self.passages.len(), |d| {
                                d.child(big("read-more", "Read more passages", false).on_click(cx.listener(|this, _, _, cx| this.carry_on(cx))))
                            })
                            .child(big("home", "Back to the start", false).on_click(cx.listener(|this, _, _, cx| this.go_home(cx)))),
                    )
                    .child(
                        column().gap(px(8.)).pt(px(24.)).child(title("What each model heard")).child(
                            div().text_size(px(15.)).line_height(px(23.)).text_color(rgb(SLATE)).child(marked(&key())),
                        ),
                    )
                    .children(passages)
                    .child(div().pt(px(12.)).flex().child(self.delete_link(cx))),
            )
            .into_any_element()
    }

    fn passage_result(&self, scored: &Scored, k: usize, cx: &mut Context<Self>) -> Div {
        let r = &scored.refs[k];
        let n = (0..self.passages.len()).find(|n| takes::file(*n) == r.file);
        let clip = self.clip.as_ref().filter(|c| Some(c.n) == n);
        let playing = clip.is_some_and(|c| c.playing);
        column()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(18.))
                    .child(div().flex_1().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(self.passage_title(&r.file)))
                    .children(clip.map(|c| readout(format!("{} of {}", clock(c.at), clock(c.secs()))).text_color(rgb(SLATE))))
                    .children(n.map(|n| {
                        button(("play", n), if playing { "Pause" } else { "Play" }, false)
                            .on_click(cx.listener(move |this, _, _, cx| this.play_passage(n, cx)))
                    })),
            )
            .children(
                clip.map(|c| div().h(px(56.)).w_full().child(draw::take(c.peaks.clone(), c.at / c.secs().max(0.01), c.playing))),
            )
            .child(div().text_size(px(22.)).line_height(px(34.)).child(r.text.clone()))
            .child(column().gap(px(12.)).pt(px(4.)).children(scored.rows.iter().map(|row| {
                let wrong = row.errors[k];
                div()
                    .flex()
                    .gap(px(24.))
                    .child(
                        column()
                            .w(px(170.))
                            .flex_none()
                            .child(label(row.title.clone()).text_color(rgb(CREAM)).line_height(px(24.)))
                            .child(label(match wrong {
                                0 => "all right".to_string(),
                                1 => "1 word wrong".into(),
                                w => format!("{w} words wrong"),
                            })),
                    )
                    .child(div().flex_1().min_w_0().text_size(px(16.)).line_height(px(25.)).text_color(rgb(SLATE)).child(marked(&row.heard[k])))
            })))
    }
}

const DEAD: &str = "Only silence is coming from this microphone. It may be muted, or blocked in the privacy settings.";

/// If some models finished and some didn't, say which didn't.
fn runs_notice(runs: Option<&Runs>) -> Option<String> {
    let failed: Vec<String> = runs?.failed().map(|(e, why)| format!("{} didn't finish: {why}", e.name)).collect();
    (!failed.is_empty()).then(|| failed.join(" "))
}

fn column() -> Div {
    div().flex().flex_col()
}

/// The width everything here sits in.
fn sheet() -> Div {
    column().w_full().max_w(px(980.)).px(px(48.))
}

/// A page of a few parts, spread top to bottom.
fn page(compact: bool) -> Div {
    let (edge, gap) = if compact { (20., 14.) } else { (40., 28.) };
    sheet().h_full().py(px(edge)).gap(px(gap)).justify_between()
}

fn big(id: &'static str, text: impl Into<SharedString>, primary: bool) -> gpui::Stateful<Div> {
    button(id, text, primary).h(px(46.)).px(px(24.)).text_size(px(16.)).rounded(px(10.))
}

/// Something you can do but needn't notice.
fn quiet(id: &'static str, text: impl Into<SharedString>) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .text_size(px(14.))
        .text_color(rgb(SLATE))
        .hover(|d| d.text_color(rgb(CREAM)))
        .cursor_pointer()
        .child(text.into())
}

fn hint(text: &'static str) -> Div {
    label(text).ml(px(8.)).text_size(px(14.))
}

/// What the marks mean, marked the same way.
fn key() -> Marked {
    let mut key = Marked::default();
    key.push("A word heard wrong or added looks like", None);
    key.push("this.", Some(Mark::Wrong));
    key.push("One left out looks like", None);
    key.push("this.", Some(Mark::Missed));
    key.push("Capitals, punctuation, \"um\" and how a number is written don't count.", None);
    key
}

fn clock(secs: f32) -> String {
    format!("{}:{:02}", secs as u32 / 60, secs as u32 % 60)
}

fn marked(m: &Marked) -> AnyElement {
    if m.text.is_empty() {
        return div().child("It wrote nothing.").into_any_element();
    }
    let wrong = alpha(WRONG, 1.0);
    let style = |mark: &Mark| HighlightStyle {
        color: Some(wrong),
        strikethrough: (*mark == Mark::Missed).then_some(StrikethroughStyle { thickness: px(1.), color: Some(wrong) }),
        ..Default::default()
    };
    let marks: Vec<_> = m.marks.iter().map(|(range, mark)| (range.clone(), style(mark))).collect();
    StyledText::new(m.text.clone()).with_highlights(marks).into_any_element()
}

impl Render for Voice {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn += 1;
        self.compact = window.viewport_size().height < px(780.);
        if !self.focus.is_focused(window) {
            window.focus(&self.focus);
        }
        if let Some(clip) = self.clip.as_mut().filter(|c| c.playing) {
            let player = &self.bench.read(cx).player;
            if player.playing() {
                clip.at = player.position();
            } else {
                // The clip ended, or we were on another screen, where the player may hold something else.
                clip.playing = false;
                if clip.at > clip.secs() - 0.3 {
                    clip.at = 0.0;
                }
            }
        }
        let page = if self.deleting {
            self.delete_page(cx)
        } else {
            match self.step {
                Step::Start => self.start_page(cx),
                Step::Read => self.read_page(cx),
                Step::Models => self.models_page(cx),
                Step::Running => self.running_page(cx),
                Step::Result => self.result_page(cx),
            }
        };
        let playing = self.clip.as_ref().is_some_and(|c| c.playing);
        if playing || self.recorder.is_some() {
            window.request_animation_frame();
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(page)
    }
}
