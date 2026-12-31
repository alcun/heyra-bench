//! The same clip with noise behind it. One hand on the noise changes the sound, the waveform,
//! what each model wrote and where you are on the chart, all at once.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use bench_core::compare::Call;
use bench_core::job::{Event, Job};
use bench_core::marks::{self, Mark, Scorer};
use bench_core::noise::{self, Board, Kind, LEVELS, Runnable, Test};
use bench_core::store::Library;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Div, Entity, FocusHandle, FontWeight, Hsla, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Render, ShapedLine, SharedString, Stateful, TextRun, Window,
    canvas, div, fill, font, point, prelude::*, px, relative, rgb, size,
};

use crate::bench::Bench;
use crate::player::Cue;
use crate::theme::*;

/// Lines on the chart to begin with; more can be put on by hand.
const FIRST: usize = 6;
/// Where 20 dB sits along the control. Before it the noise fades in from nothing, which no number
/// of dB can say; after it the scale is even in dB.
const FAINTEST: f32 = 0.2;
/// Close enough to a level that was tested to mean it.
const PULL: f32 = 0.014;
/// Room for the names at the ends of the lines.
const NAMES: f32 = 172.0;

/// Where a stop sits along the control: 0 is no noise, then each of `LEVELS`.
fn place(stop: usize) -> f32 {
    match stop {
        0 => 0.0,
        n => FAINTEST + (1.0 - FAINTEST) * (LEVELS[0] - LEVELS[n - 1]) as f32 / (LEVELS[0] - LEVELS[LEVELS.len() - 1]) as f32,
    }
}

fn nearest(at: f32) -> usize {
    (0..=LEVELS.len()).min_by(|&a, &b| (place(a) - at).abs().total_cmp(&(place(b) - at).abs())).unwrap_or(0)
}

/// How far the voice is above the noise there; None where the noise is still fading in.
fn db(at: f32) -> Option<f32> {
    let span = (LEVELS[0] - LEVELS[LEVELS.len() - 1]) as f32;
    (at >= FAINTEST - 1e-4).then(|| LEVELS[0] as f32 - span * (at - FAINTEST) / (1.0 - FAINTEST))
}

fn gain(at: f32) -> f32 {
    db(at).map_or_else(|| noise::gain(LEVELS[0] as f32) * at / FAINTEST, noise::gain)
}

fn in_words(stop: usize) -> &'static str {
    ["Quiet room", "Faint", "Noticeable", "Loud", "As loud as the voice", "Louder than the voice"][stop]
}

/// The same where there's little room.
fn briefly(stop: usize) -> &'static str {
    ["Quiet room", "Faint", "Noticeable", "Loud", "As loud", "Louder"][stop]
}

/// The small print for a number of dB.
fn exactly(db: f32) -> String {
    match db.round() as i32 {
        0 => "voice and noise level, 0 dB".into(),
        d if d > 0 => format!("noise {d} dB below the voice"),
        d => format!("noise {} dB above the voice", -d),
    }
}

fn test(kind: Kind, stop: usize) -> Test {
    if stop == 0 { Test::Clean } else { Test::In(kind, LEVELS[stop - 1]) }
}

fn list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

struct Clip {
    speech: Arc<Vec<f32>>,
    bed: Arc<Vec<f32>>,
    secs: f32,
    /// Loudest moment of each slice, voice and noise, against the most the wave can hold.
    peaks: Vec<(f32, f32)>,
}

struct Running {
    title: String,
    doing: String,
    part: Option<f32>,
    heard: String,
    job: Job,
}

/// Where the chart last drew itself, for the mouse.
#[derive(Default)]
struct Drawn {
    left: f32,
    right: f32,
    /// Each line's model, its corners, and its name's height.
    lines: Vec<(usize, Vec<(f32, f32)>, f32)>,
}

pub struct Noise {
    bench: Entity<Bench>,
    focus: FocusHandle,
    /// Read when the screen is first opened: it takes a moment.
    board: Option<Result<Arc<Board>, SharedString>>,
    library: Option<Arc<Library>>,
    reads: usize,
    models: Vec<Runnable>,
    kind: Kind,
    clip: usize,
    /// How far along the control, 0 to 1.
    at: f32,
    dragging: bool,
    loaded: Option<Clip>,
    failed: Option<SharedString>,
    /// Counts loads, so a slow one that's been overtaken is dropped.
    loads: usize,
    /// Models on the chart once chosen by hand.
    shown: Option<Vec<String>>,
    lit: Option<String>,
    hover: Option<String>,
    choosing: bool,
    running: Option<Running>,
    trouble: Option<(String, SharedString)>,
    verdict: Option<(Test, Vec<usize>, SharedString)>,
    slider: Rc<Cell<Bounds<Pixels>>>,
    wave: Rc<Cell<Bounds<Pixels>>>,
    chart: Rc<Cell<Bounds<Pixels>>>,
    drawn: Rc<RefCell<Drawn>>,
}

impl Noise {
    pub fn new(bench: Entity<Bench>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&bench, |this, bench, cx| {
            let library = &bench.read(cx).library;
            if this.library.as_ref().is_some_and(|l| !Arc::ptr_eq(l, library)) {
                this.read(cx);
            }
        })
        .detach();
        // For screenshots: "cafe,0.84,3" is the noise, how far along and the clip.
        let wanted = std::env::var("HEYRA_BENCH_NOISE").unwrap_or_default();
        let mut wanted = wanted.split(',');
        let kind = match wanted.next() {
            Some("rumble") => Kind::Rumble,
            Some("hiss") => Kind::Hiss,
            _ => Kind::Cafe,
        };
        Noise {
            focus: cx.focus_handle(),
            board: None,
            library: None,
            reads: 0,
            models: Vec::new(),
            kind,
            at: wanted.next().and_then(|a| a.parse().ok()).map_or(place(3), |a: f32| a.clamp(0.0, 1.0)),
            clip: wanted.next().and_then(|c| c.parse().ok()).unwrap_or(0),
            dragging: false,
            loaded: None,
            failed: None,
            loads: 0,
            shown: None,
            lit: None,
            hover: None,
            choosing: false,
            running: None,
            trouble: None,
            verdict: None,
            slider: Rc::default(),
            wave: Rc::default(),
            chart: Rc::default(),
            drawn: Rc::default(),
            bench,
        }
    }

    /// The clips and results on disk, and what could be run, away from the window's thread.
    fn read(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).library.clone();
        self.library = Some(library.clone());
        self.reads += 1;
        let read = self.reads;
        cx.spawn(async move |this, cx| {
            let work = async move { (Board::load(&library.root), noise::runnable(&library)) };
            let (board, models) = cx.background_executor().spawn(work).await;
            let _ = this.update(cx, |this, cx| {
                if this.reads != read {
                    return;
                }
                this.models = models;
                this.verdict = None;
                let clips = |b: &Board| b.plan.clips.len();
                let before = this.board.as_ref().and_then(|b| b.as_ref().ok()).map(|b| b.plan.print.clone());
                match board {
                    Ok(board) => {
                        this.clip %= clips(&board).max(1);
                        let same = before.as_ref() == Some(&board.plan.print);
                        this.board = Some(Ok(Arc::new(board)));
                        if !same || this.loaded.is_none() {
                            this.open(false, None, cx);
                        }
                    }
                    Err(e) => this.board = Some(Err(e.into())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn here(&self) -> Option<Arc<Board>> {
        self.board.as_ref()?.as_ref().ok().cloned()
    }

    /// Put the clip and its noise together, and play from `from`.
    fn open(&mut self, play: bool, from: Option<f32>, cx: &mut Context<Self>) {
        let Some(board) = self.here() else { return };
        self.loads += 1;
        let (load, clip, kind) = (self.loads, self.clip, self.kind);
        cx.spawn(async move |this, cx| {
            let work = async move { board.plan.mix(clip, kind).map(ready) };
            let mixed = cx.background_executor().spawn(work).await;
            let _ = this.update(cx, |this, cx| {
                if this.loads != load {
                    return;
                }
                match mixed {
                    Ok(clip) => {
                        let player = &this.bench.read(cx).player;
                        // Another screen may have started something meanwhile: leave it be.
                        if play || !player.playing() || this.on(cx) {
                            player.load(clip.speech.clone(), noise::RATE);
                            player.set_bed(clip.bed.clone(), gain(this.at));
                            let wanted = || std::env::var("HEYRA_BENCH_SEEK").ok().and_then(|s| s.parse().ok());
                            if let Some(secs) = from.or_else(wanted) {
                                player.seek(secs);
                            }
                            if play {
                                player.play();
                            }
                        }
                        (this.loaded, this.failed) = (Some(clip), None);
                    }
                    Err(e) => (this.loaded, this.failed) = (None, Some(e.into())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Is this screen's clip the one that's on?
    fn on(&self, cx: &App) -> bool {
        self.loaded.as_ref().is_some_and(|c| self.bench.read(cx).player.holds(&c.speech))
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        let player = &self.bench.read(cx).player;
        if !self.on(cx) {
            return self.open(true, None, cx);
        }
        if player.playing() { player.pause() } else { player.play() }
        cx.notify();
    }

    fn next(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(board) = self.here() {
            let playing = self.on(cx) && self.bench.read(cx).player.playing();
            self.bench.read(cx).player.pause();
            // On to another kind of speech each time.
            let all = board.plan.clips.len() as isize;
            let (each, sets) = (noise::PER_SET as isize, all / noise::PER_SET as isize);
            let now = self.clip as isize;
            let turn = (now % each * sets + now / each + by).rem_euclid(all);
            self.clip = (turn % sets * each + turn / sets) as usize;
            self.open(playing, None, cx);
        }
    }

    fn choose(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.kind != kind {
            self.kind = kind;
            // Carry on from the same word.
            let player = &self.bench.read(cx).player;
            let (playing, now) = (self.on(cx) && player.playing(), player.position());
            let from = self.on(cx).then_some(now);
            self.open(playing, from, cx);
            cx.notify();
        }
    }

    fn turn(&mut self, at: f32, cx: &mut Context<Self>) {
        let at = at.clamp(0.0, 1.0);
        let stop = place(nearest(at));
        self.at = if (stop - at).abs() < PULL { stop } else { at };
        if self.on(cx) {
            self.bench.read(cx).player.set_bed_gain(gain(self.at));
        }
        cx.notify();
    }

    fn drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let b = self.slider.get();
        self.turn((x - b.left()) / b.size.width.max(px(1.)), cx);
    }

    fn moved(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            if e.pressed_button == Some(MouseButton::Left) { self.drag(e.position.x, cx) } else { self.dragging = false }
        }
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let step = |at: f32, by: isize| place((nearest(at) as isize + by).clamp(0, LEVELS.len() as isize) as usize);
        match e.keystroke.key.as_str() {
            "space" => self.toggle(cx),
            "right" | "up" => self.turn(step(self.at, 1), cx),
            "left" | "down" => self.turn(step(self.at, -1), cx),
            "n" => self.next(1, cx),
            "escape" => {
                self.choosing = false;
                cx.notify();
            }
            _ => {}
        }
    }

    fn seek(&mut self, e: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (b, Some(clip)) = (self.wave.get(), &self.loaded) else { return };
        let to = ((e.position.x - b.left()) / b.size.width).clamp(0.0, 1.0) * clip.secs;
        if self.on(cx) {
            self.bench.read(cx).player.seek(to);
            cx.notify();
        } else {
            self.open(false, Some(to), cx);
        }
    }

    // ---- running a model ----

    fn run(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(model) = self.models.iter().find(|m| m.id == id).filter(|_| self.running.is_none()).cloned() else { return };
        (self.trouble, self.choosing) = (None, false);
        match Job::noise(&id, model.dir.as_deref()) {
            Ok((job, events)) => {
                self.running = Some(Running { title: model.title, doing: "Starting".into(), part: None, heard: String::new(), job });
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(80)).await;
                        let over = this.update(cx, |this, cx| {
                            loop {
                                let event = match events.try_recv() {
                                    Ok(event) => Some(event),
                                    Err(TryRecvError::Disconnected) => None,
                                    Err(TryRecvError::Empty) => return false,
                                };
                                if this.event(event, cx) {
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
            Err(e) => self.trouble = Some((model.title, e.into())),
        }
        cx.notify();
    }

    /// True once that's all there is to hear.
    fn event(&mut self, event: Option<Event>, cx: &mut Context<Self>) -> bool {
        let clips = self.here().map_or(1, |b| b.plan.clips.len());
        let Some(run) = &mut self.running else { return true };
        cx.notify();
        match event {
            Some(Event::Downloading { done, total, .. }) => {
                (run.doing, run.part) = ("Downloading the model".into(), total.map(|t| done as f32 / t.max(1) as f32));
            }
            Some(Event::Loading { .. }) => (run.doing, run.part) = ("Loading the model".into(), None),
            Some(Event::Clip { done, total, take, .. }) => {
                let stops = LEVELS.len() * clips;
                run.doing = match (done - 1).checked_sub(clips) {
                    None => "Listening with no noise added".into(),
                    Some(n) if n / stops < noise::KINDS.len() => {
                        format!("{}, {}", noise::KINDS[n / stops].title(), in_words(n % stops / clips + 1).to_lowercase())
                    }
                    _ => "Noise with nobody talking".into(),
                };
                run.part = Some(done as f32 / total.max(1) as f32);
                run.heard = take.text;
                // Another point for the chart.
                if done % clips == 0 {
                    self.read(cx);
                }
            }
            ended => {
                let title = std::mem::take(&mut run.title);
                match ended {
                    Some(Event::Failed { message, .. }) => self.trouble = Some((title, message.into())),
                    Some(Event::Finished { .. }) => self.bench.read(cx).player.cue(Cue::Done),
                    _ => {}
                }
                self.running = None;
                self.read(cx);
                return true;
            }
        }
        false
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &mut self.running {
            run.doing = "Stopping".into();
            run.job.stop();
            cx.notify();
        }
    }

    /// The models on the chart, by their place on the board.
    fn lines(&self, board: &Board) -> Vec<usize> {
        match &self.shown {
            Some(ids) => (0..board.runs.len()).filter(|&r| ids.contains(&board.runs[r].id)).collect(),
            None => (0..board.runs.len().min(FIRST)).collect(),
        }
    }

    fn show(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(board) = self.here() else { return };
        let mut ids: Vec<String> = self.lines(&board).into_iter().map(|r| board.runs[r].id.clone()).collect();
        match ids.iter().position(|i| i == id) {
            Some(i) => _ = ids.remove(i),
            None => ids.push(id.into()),
        }
        self.shown = Some(ids);
        cx.notify();
    }

    /// The one picked out: under the mouse, or clicked, or the best.
    fn picked(&self, board: &Board, lines: &[usize]) -> Option<usize> {
        let find = |id: &Option<String>| lines.iter().copied().find(|&r| Some(&board.runs[r].id) == id.as_ref());
        find(&self.hover).or_else(|| find(&self.lit)).or(lines.first().copied())
    }

    /// Who does best here, and who can't be told apart from it.
    fn say(&mut self, board: &Board, lines: &[usize], test: Test) -> SharedString {
        if let Some((t, l, said)) = &self.verdict
            && *t == test
            && l == lines
        {
            return said.clone();
        }
        let mut here: Vec<(usize, f32)> = lines.iter().filter_map(|&r| Some((r, board.runs[r].point(test)?.rate))).collect();
        here.sort_by(|a, b| a.1.total_cmp(&b.1));
        let name = |r: usize| board.runs[r].title.as_str();
        let said = match &here[..] {
            [] | [_] => String::new(),
            [(best, _), rest @ ..] => {
                let close = |r: usize| board.versus(r, *best, test).is_some_and(|v| v.call() != Call::Worse);
                let close: Vec<&str> = rest.iter().filter(|x| close(x.0)).map(|x| name(x.0)).collect();
                let all = close.len() == rest.len() && rest.len() > 1;
                match &close[..] {
                    [] => format!("{} gets the fewest words wrong here, by more than chance.", name(*best)),
                    _ if all => "Too close to call between any of them here.".into(),
                    _ => format!("{} gets the fewest words wrong here, but {} {} too close to call.", name(*best), list(&close), if close.len() == 1 { "is" } else { "are" }),
                }
            }
        };
        let said = SharedString::from(said);
        self.verdict = Some((test, lines.to_vec(), said.clone()));
        said
    }

    // ---- the pieces of the screen ----

    fn head(&self, stop: usize, tall: f32, cx: &mut Context<Self>) -> Div {
        let exact = (self.at - place(stop)).abs() < 1e-4;
        let small = match db(self.at) {
            _ if self.at < 1e-4 => "no noise added".to_string(),
            Some(db) => exactly(db),
            None => "noise more than 20 dB below the voice".into(),
        };
        let kinds = noise::KINDS.map(|k| {
            let on = self.kind == k;
            div()
                .id(k.title())
                .py(px(4.))
                .border_b_1()
                .border_color(if on { rgb(CREAM).into() } else { gpui::transparent_black() })
                .text_size(px(17.))
                .text_color(rgb(if on { CREAM } else { SLATE }))
                .hover(|d| d.text_color(rgb(CREAM)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.choose(k, cx)))
                .child(k.title())
        });
        let near = (!exact).then(|| format!(". Words below are from the nearest level tested: {}", in_words(stop).to_lowercase()));
        div()
            .flex_none()
            .pt(px(20.))
            .flex()
            .justify_between()
            .items_start()
            .gap(px(32.))
            .child(
                div()
                    .child(div().font_family(DISPLAY).text_size(px(tall)).line_height(px(48.)).child(in_words(stop)))
                    .child(label(small + near.as_deref().unwrap_or_default())),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(7.))
                    .pt(px(8.))
                    .child(div().flex().gap(px(24.)).children(kinds))
                    .child(label(self.kind.about())),
            )
    }

    /// The voice in cream and gold, with the noise rising round it.
    fn waveform(&self, now: f32, tall: f32, cx: &mut Context<Self>) -> AnyElement {
        let base = div().id("wave").flex_none().h(px(tall)).mt(px(14.));
        if let Some(e) = &self.failed {
            return base.flex().items_center().child(body(format!("This clip wouldn't open. {e}"))).into_any_element();
        }
        let Some(clip) = &self.loaded else { return base.into_any_element() };
        let (peaks, g) = (clip.peaks.clone(), gain(self.at));
        let (share, bounds) = ((now / clip.secs.max(0.01)).min(1.0), self.wave.clone());
        let draw = canvas(
            move |b, _, _| bounds.set(b),
            move |b, _, window, _| {
                let step = b.size.width / peaks.len() as f32;
                let mut bar = |i: usize, tall: f32, wide: f32, color: Hsla| {
                    let h = (b.size.height * tall.powf(0.75)).max(px(2.));
                    let at = point(b.left() + step * (i as f32 + (1.0 - wide) / 2.0), b.center().y - h / 2.);
                    window.paint_quad(fill(Bounds::new(at, size(step * wide, h)), color).corner_radii(step * 0.2));
                };
                for (i, p) in peaks.iter().enumerate() {
                    if g > 0.0 {
                        bar(i, p.1 * g, 0.86, alpha(SLATE, 0.42));
                    }
                    let played = (i as f32 + 0.5) / peaks.len() as f32 <= share && share > 0.0;
                    bar(i, p.0, 0.42, rgb(if played { GOLD } else { CREAM }).into());
                }
            },
        );
        base.cursor_pointer().on_mouse_down(MouseButton::Left, cx.listener(Self::seek)).child(draw.size_full()).into_any_element()
    }

    /// The noise, from none to more than the voice.
    fn control(&self, stop: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let (at, bounds) = (self.at, self.slider.clone());
        let track = canvas(
            move |b, _, _| bounds.set(b),
            move |b, _, window, _| {
                let mid = b.top() + px(20.);
                let x = |at: f32| b.left() + b.size.width * at;
                let mut round = |cx: Pixels, r: f32, color: Hsla| {
                    window.paint_quad(fill(Bounds::new(point(cx - px(r), mid - px(r)), size(px(r * 2.), px(r * 2.))), color).corner_radii(px(r)));
                };
                for s in 0..=LEVELS.len() {
                    round(x(place(s)), 4., rgb(if place(s) <= at { GOLD } else { DIM }).into());
                }
                let mut line = |from: f32, to: f32, color: u32| {
                    let b = Bounds::new(point(x(from), mid - px(1.5)), size(b.size.width * (to - from), px(3.)));
                    window.paint_quad(fill(b, rgb(color)).corner_radii(px(1.5)));
                };
                line(at, 1.0, HAIR);
                line(0.0, at, GOLD);
                let mut round = |r: f32, color: Hsla| {
                    window.paint_quad(fill(Bounds::new(point(x(at) - px(r), mid - px(r)), size(px(r * 2.), px(r * 2.))), color).corner_radii(px(r)));
                };
                round(18., rgb(GROUND).into());
                round(14., rgb(GOLD).into());
            },
        );
        let names = (0..=LEVELS.len()).map(|s| {
            // The first and last keep inside the page.
            let wide = 180.0;
            let spot = div().absolute().top(px(42.)).w(px(wide)).flex().flex_col();
            let spot = match s {
                0 => spot.left(px(0.)),
                n if n == LEVELS.len() => spot.right(px(0.)).items_end(),
                _ => spot.left(relative(place(s))).ml(px(-wide / 2.)).items_center(),
            };
            let level = if s == 0 { "no noise added".to_string() } else { format!("{} dB", LEVELS[s - 1]).replace('-', "−") };
            spot.child(div().text_size(px(13.)).line_height(px(18.)).text_color(rgb(if s == stop { CREAM } else { SLATE })).child(briefly(s)))
                .child(div().font_family(MONO).text_size(px(10.)).line_height(px(15.)).text_color(rgb(DIM)).child(level))
        });
        div()
            .id("noise-level")
            .flex_none()
            .relative()
            .h(px(82.))
            .mt(px(6.))
            .cursor(CursorStyle::PointingHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.dragging = true;
                    this.drag(e.position.x, cx);
                }),
            )
            .child(track.size_full())
            .children(names)
    }

    fn wrote(&self, board: &Board, r: usize, test: Test, lit: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let run = &board.runs[r];
        let clip = &board.plan.clips[self.clip];
        let said = Scorer::Board.words(&clip.text);
        let score = match run.errors(test, self.clip) {
            None => "Not tested yet".to_string(),
            Some((0, _)) => "Every word right".into(),
            Some((n, of)) => format!("{n} wrong of {of}"),
        };
        let line = div().flex().flex_wrap().gap_x(px(5.)).text_size(px(16.)).line_height(px(24.));
        let line = match run.text(test, self.clip) {
            None => line,
            Some(text) => {
                let nothing = text.trim().is_empty();
                line.when(nothing, |d| d.child(div().text_color(rgb(WRONG)).child("Wrote nothing"))).when(!nothing, |d| {
                    d.children(marks::mark(Scorer::Board, &said, text).into_iter().map(|p| {
                        div()
                            .when(p.mark != Mark::Right, |d| d.text_color(rgb(WRONG)))
                            .when(p.mark == Mark::Missed, |d| d.line_through().opacity(0.55))
                            .child(SharedString::from(p.text))
                    }))
                })
            }
        };
        let (id, over) = (run.id.clone(), run.id.clone());
        div()
            .id(("wrote", r))
            .py(px(11.))
            .border_t_1()
            .border_color(rgb(HAIR))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                this.hover = on.then(|| over.clone());
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.lit = Some(id.clone());
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(16.))
                    .mb(px(2.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if lit { CREAM } else { SLATE }))
                            .child(SharedString::from(run.title.clone())),
                    )
                    .child(label(score)),
            )
            .child(line)
    }

    fn plot(&self, board: Arc<Board>, lines: Vec<usize>, picked: Option<usize>, stop: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let (kind, at, drawn, chart) = (self.kind, self.at, self.drawn.clone(), self.chart.clone());
        let draw = canvas(move |b, _, _| chart.set(b), move |b, _, window, cx| {
            *drawn.borrow_mut() = draw_chart(&board, &lines, picked, kind, at, stop, b, window, cx);
        });
        // The model whose line or name is under the mouse.
        let under = |this: &Self, at: gpui::Point<Pixels>| -> Option<usize> {
            let (b, d) = (this.chart.get(), this.drawn.borrow());
            let (x, y) = (f32::from(at.x - b.left()), f32::from(at.y - b.top()));
            let height = |l: &(usize, Vec<(f32, f32)>, f32)| {
                if x > d.right + 6.0 {
                    return l.1.last().filter(|end| end.0 >= d.right - 1.0).map(|_| l.2);
                }
                let pair = l.1.windows(2).find(|p| (p[0].0..=p[1].0).contains(&x))?;
                Some(pair[0].1 + (pair[1].1 - pair[0].1) * (x - pair[0].0) / (pair[1].0 - pair[0].0).max(1.0))
            };
            let near = d.lines.iter().filter_map(|l| Some((l.0, (height(l)? - y).abs()))).min_by(|a, b| a.1.total_cmp(&b.1))?;
            (near.1 < 14.0).then_some(near.0)
        };
        let id = |this: &Self, r: usize| this.here().and_then(|b| b.runs.get(r).map(|r| r.id.clone()));
        div()
            .id("noise-chart")
            .flex_1()
            .min_h(px(170.))
            .cursor_pointer()
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                let now = if this.dragging { None } else { under(this, e.position).and_then(|r| id(this, r)) };
                if !this.dragging && this.hover != now {
                    this.hover = now;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over && this.hover.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if let Some(r) = under(this, e.position) {
                        this.lit = id(this, r);
                    }
                    let x = f32::from(e.position.x - this.chart.get().left());
                    let (left, right) = (this.drawn.borrow().left, this.drawn.borrow().right);
                    if x <= right + 6.0 && right > left {
                        this.turn(place(nearest((x - left) / (right - left))), cx);
                    }
                    cx.notify();
                }),
            )
            .child(draw.size_full())
    }

    /// How the one picked out does here, and with nobody talking.
    fn about(&self, board: &Board, picked: Option<usize>, test: Test) -> Div {
        let Some(run) = picked.map(|r| &board.runs[r]) else { return div() };
        let rate = match run.point(test) {
            Some(p) => {
                let (n, low, high) = (short(p.rate), short(p.low), short(p.high));
                format!("{}: {n} words wrong in every 100 here. On other clips like these, likely {low} to {high}.", run.title)
            }
            None => format!("{}: not tested at this level yet.", run.title),
        };
        let alone = run.invented.map(|i| match (i.words, i.secs / 60.0) {
            (0, mins) => format!("Given {mins:.0} minutes of noise with nobody talking, it rightly wrote nothing."),
            (1, mins) => format!("Given {mins:.0} minutes of noise with nobody talking, it made up 1 word."),
            (n, mins) => format!("Given {mins:.0} minutes of noise with nobody talking, it made up {n} words."),
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(label(rate).text_color(rgb(CREAM)).line_height(px(19.)))
            .children(alone.map(|a| label(a).line_height(px(19.))))
    }

    /// A model with what can be done about it: put it on the chart, or run it.
    fn row(&self, board: Option<&Board>, model: &Runnable, first: bool, cx: &mut Context<Self>) -> Div {
        let run = board.and_then(|b| b.runs.iter().find(|r| r.id == model.id));
        let done = run.map_or(0, |r| r.done);
        let of = board.map_or(1, |b| b.of);
        let on = board.is_some_and(|b| self.lines(b).iter().any(|&r| b.runs[r].id == model.id));
        let left = board.zip(model.speed).map(|(b, s)| b.plan.secs() / s / 60.0 * (1.0 - done as f32 / of as f32));
        let state = match (done, left) {
            (d, _) if d >= of => "Tested".to_string(),
            (d, _) if d > 0 => format!("{} of 100 done", 100 * d / of),
            (_, Some(mins)) if mins < 1.5 => "About a minute on this computer".into(),
            (_, Some(mins)) => format!("About {mins:.0} minutes on this computer"),
            _ => "Not tested yet".into(),
        };
        let known = self.models.iter().any(|m| m.id == model.id);
        let (id, to_show) = (model.id.clone(), model.id.clone());
        let act = |b: Stateful<Div>| if self.running.is_some() { b.opacity(0.4).cursor_default() } else { b };
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(12.))
            .border_t_1()
            .border_color(rgb(HAIR))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(SharedString::from(model.title.clone())))
                    .child(label(state)),
            )
            .when(done > 0, |d| {
                d.child(
                    button(SharedString::from(format!("show-{to_show}")), if on { "Hide" } else { "Show" }, false)
                        .on_click(cx.listener(move |this, _, _, cx| this.show(&to_show, cx))),
                )
            })
            .when(done < of && known, |d| {
                let b = button(SharedString::from(format!("run-{id}")), if done > 0 { "Carry on" } else { "Run" }, first);
                d.child(act(b).on_click(cx.listener(move |this, _, _, cx| this.run(id.clone(), cx))))
            })
    }

    /// Everything tested or ready to be, the tested ones first.
    fn all(&self, board: Option<&Board>) -> Vec<Runnable> {
        let tested = board.into_iter().flat_map(|b| &b.runs);
        let mut all: Vec<Runnable> = tested
            .map(|r| {
                let known = self.models.iter().find(|m| m.id == r.id).cloned();
                known.unwrap_or_else(|| Runnable { id: r.id.clone(), title: r.title.clone(), dir: None, speed: None })
            })
            .collect();
        let rest: Vec<_> = self.models.iter().filter(|m| !all.iter().any(|a| a.id == m.id)).cloned().collect();
        all.extend(rest);
        all
    }

    fn picker(&self, board: &Board, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("noise-models")
            .occlude()
            .absolute()
            .left(px(56.))
            .bottom(px(76.))
            .w(px(440.))
            .max_h(px(460.))
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(8.))
            .rounded(px(12.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(HAIR))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.choosing = false;
                cx.notify();
            }))
            .child(label("Each hears the same 56 clips at every level. You can stop and carry on later.").py(px(10.)))
            .children(self.all(Some(board)).iter().map(|m| self.row(Some(board), m, false, cx)))
    }

    /// The model at work: what it's on, how far, and a way to stop.
    fn progress(&self, run: &Running, cx: &mut Context<Self>) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(label(format!("{}. {}", run.title, run.doing)).truncate())
                    .child(
                        div().h(px(3.)).w_full().rounded_full().bg(rgb(HAIR)).child(
                            div().h_full().rounded_full().bg(rgb(GOLD)).w(relative(run.part.unwrap_or(0.0))),
                        ),
                    ),
            )
            .child(button("noise-stop", "Stop", false).on_click(cx.listener(|this, _, _, cx| this.stop(cx))))
    }

    /// Before there's anything to show: what this is, and models to start with.
    fn start(&self, board: &Board, cx: &mut Context<Self>) -> AnyElement {
        let page = div().size_full().flex().flex_col().justify_center().gap(px(16.));
        let words = div().max_w(px(680.)).flex().flex_col().gap(px(14.));
        let wide = |d: Div| d.max_w(px(560.));
        if let Some(run) = &self.running {
            return page
                .child(words.child(title(run.title.clone())).child(body("The first line appears on the chart as soon as a level is done.")))
                .child(wide(div()).flex().child(self.progress(run, cx)))
                .child(div().max_w(px(680.)).min_h(px(66.)).text_size(px(21.)).line_height(px(32.)).child(SharedString::from(run.heard.clone())))
                .into_any_element();
        }
        let old = (board.outdated > 0).then(|| body("There are older noise results here, but from other clips or an older method, so they aren't shown."));
        let none = self.models.is_empty();
        let intro = if none {
            "The same speech with a café, a rumble or hiss getting louder behind it. Get a model in Models first, then run it here."
        } else {
            "The same speech with a café, a rumble or hiss getting louder behind it. Run a model to see how long it keeps up, and hear it for yourself."
        };
        page.child(words.child(title("Who still hears you in a noisy room?")).child(body(intro).text_size(px(17.)).line_height(px(27.))).children(old))
            .children(self.trouble(cx))
            .child(
                div()
                    .id("noise-start")
                    .max_w(px(560.))
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .children(self.all(Some(board)).iter().enumerate().map(|(i, m)| self.row(Some(board), m, i == 0, cx))),
            )
            .into_any_element()
    }

    fn trouble(&self, _: &mut Context<Self>) -> Option<Div> {
        let (title, why) = self.trouble.as_ref()?;
        Some(label(format!("{title} didn't finish. {why}")).text_color(rgb(CREAM)).max_w(px(680.)))
    }
}

/// One decimal below ten, none above: the ranges are far wider than that.
fn short(v: f32) -> String {
    if v < 9.95 { format!("{v:.1}") } else { format!("{v:.0}") }
}

/// The speech and its noise at a comfortable volume, and their outline.
fn ready(mix: noise::Mix) -> Clip {
    const SLICES: usize = 210;
    let volume = mix.volume();
    let turned = |s: Vec<f32>| s.into_iter().map(|x| x * volume).collect::<Vec<f32>>();
    let (speech, bed) = (turned(mix.speech), turned(mix.noise));
    let slice = speech.len().div_ceil(SLICES).max(1);
    let loudest = |s: &[f32]| s.chunks(slice).map(|c| c.iter().fold(0.0f32, |m, x| m.max(x.abs()))).collect::<Vec<_>>();
    let (voice, noise) = (loudest(&speech), loudest(&bed));
    let most = gain(1.0);
    let top = voice.iter().copied().chain(noise.iter().map(|n| n * most)).fold(1e-6, f32::max);
    let peaks = voice.iter().zip(&noise).map(|(v, n)| (v / top, n / top)).collect();
    Clip { secs: speech.len() as f32 / noise::RATE as f32, speech: Arc::new(speech), bed: Arc::new(bed), peaks }
}

fn shape(text: &str, family: &'static str, height: f32, color: u32, window: &Window) -> ShapedLine {
    let run = TextRun { len: text.len(), font: font(family), color: rgb(color).into(), background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_line(text.to_string().into(), px(height), &[run], None)
}

/// Names spread so none overlap, each as near as it can be to where it belongs. `at` runs downwards.
fn spread(at: &[f32], apart: f32, top: f32, bottom: f32) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::new();
    for &y in at {
        out.push(y.max(out.last().map_or(top, |l| l + apart)));
    }
    let mut under = bottom;
    for y in out.iter_mut().rev() {
        *y = y.min(under);
        under = *y - apart;
    }
    out
}

fn draw_chart(board: &Board, lines: &[usize], picked: Option<usize>, kind: Kind, at: f32, stop: usize, b: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Drawn {
    let (wide, high) = (f32::from(b.size.width), f32::from(b.size.height));
    let (left, right, top, bottom) = (34.0, wide - NAMES, 8.0, high - 42.0);
    if right - left < 80.0 || bottom - top < 60.0 {
        return Drawn::default();
    }
    let points: Vec<(usize, Vec<(usize, noise::Point)>)> = lines
        .iter()
        .map(|&r| (r, (0..=LEVELS.len()).filter_map(|s| Some((s, board.runs[r].point(test(kind, s))?))).collect::<Vec<_>>()))
        .filter(|l| !l.1.is_empty())
        .collect();
    let most = points.iter().flat_map(|l| l.1.iter().map(|p| if Some(l.0) == picked { p.1.high } else { p.1.rate })).fold(10.0f32, f32::max);
    let step = [5.0, 10.0, 20.0, 25.0, 50.0, 100.0f32].into_iter().find(|s| most / s <= 5.0).unwrap_or(200.0);
    let most = (most / step).ceil() * step;
    let x = |s: f32| left + (right - left) * s;
    let y = |v: f32| bottom - (bottom - top) * v / most;
    let on = |x: f32, y: f32| b.origin + point(px(x), px(y));
    let write = |line: ShapedLine, x: f32, y: f32, window: &mut Window, cx: &mut App| {
        let _ = line.paint(on(x, y - 9.0), px(18.), window, cx);
    };
    let block = |x: f32, y: f32, w: f32, h: f32, color: Hsla, round: f32, window: &mut Window| {
        window.paint_quad(fill(Bounds::new(on(x, y), size(px(w), px(h))), color).corner_radii(px(round)));
    };
    let mut v = 0.0;
    while v <= most + 0.1 {
        block(left, y(v).round(), right - left, 1.0, rgb(HAIR).into(), 0.0, window);
        let n = shape(&format!("{v:.0}"), MONO, 11., SLATE, window);
        let w = f32::from(n.width);
        write(n, left - 10.0 - w, y(v), window, cx);
        v += step;
    }
    for s in 0..=LEVELS.len() {
        let text = if s == 0 { "none".to_string() } else { LEVELS[s - 1].to_string().replace('-', "−") };
        let n = shape(&text, MONO, 11., if s == stop { CREAM } else { SLATE }, window);
        let w = f32::from(n.width);
        write(n, x(place(s)) - w / 2.0, bottom + 15.0, window, cx);
    }
    write(shape("Quiet room", SANS, 13., SLATE, window), left - 10.0, bottom + 34.0, window, cx);
    let end = shape("Louder than the voice", SANS, 13., SLATE, window);
    let w = f32::from(end.width);
    write(end, right + 10.0 - w, bottom + 34.0, window, cx);
    write(shape("dB, voice over noise", SANS, 11., DIM, window), right + 24.0, bottom + 15.0, window, cx);

    // Where you are.
    block(x(at) - 1.0, top - 4.0, 2.0, bottom - top + 4.0, rgb(GOLD).into(), 0.0, window);

    let stroke = |corners: &[(f32, f32)], thick: f32, color: Hsla, window: &mut Window| {
        let mut path = PathBuilder::stroke(px(thick));
        for (i, c) in corners.iter().enumerate() {
            if i == 0 { path.move_to(on(c.0, c.1)) } else { path.line_to(on(c.0, c.1)) }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    // The one picked out goes last, on top.
    let mut order: Vec<&(usize, Vec<(usize, noise::Point)>)> = points.iter().collect();
    order.sort_by_key(|l| Some(l.0) == picked);
    let mut drawn: Vec<(usize, Vec<(f32, f32)>, f32)> = Vec::new();
    for (r, line) in order {
        let lit = Some(*r) == picked;
        let corners: Vec<(f32, f32)> = line.iter().map(|(s, p)| (x(place(*s)), y(p.rate))).collect();
        if lit && corners.len() > 1 {
            let edge = |f: fn(&noise::Point) -> f32| line.iter().map(move |(s, p)| on(x(place(*s)), y(f(p))));
            let round: Vec<_> = edge(|p| p.high).chain(edge(|p| p.low).rev()).collect();
            let mut path = PathBuilder::fill();
            path.add_polygon(&round, true);
            if let Ok(path) = path.build() {
                window.paint_path(path, alpha(CREAM, 0.09));
            }
        }
        let color: Hsla = rgb(if lit { CREAM } else { SLATE }).into();
        if corners.len() > 1 {
            stroke(&corners, if lit { 2.6 } else { 1.8 }, if lit { color } else { alpha(SLATE, 0.75) }, window);
        }
        for ((s, _), c) in line.iter().zip(&corners) {
            let r = if *s == stop { 5.0 } else if lit { 3.5 } else { 2.5 };
            block(c.0 - r - 1.5, c.1 - r - 1.5, r * 2.0 + 3.0, r * 2.0 + 3.0, rgb(GROUND).into(), r + 1.5, window);
            block(c.0 - r, c.1 - r, r * 2.0, r * 2.0, color, r, window);
        }
        drawn.push((*r, corners, 0.0));
    }
    // Names where the lines end, in the order they end.
    drawn.sort_by(|a, b| a.1[a.1.len() - 1].1.total_cmp(&b.1[b.1.len() - 1].1));
    drawn.sort_by_key(|l| l.1[l.1.len() - 1].0 < right - 1.0);
    let ends: Vec<f32> = drawn.iter().filter(|l| l.1[l.1.len() - 1].0 >= right - 1.0).map(|l| l.1[l.1.len() - 1].1).collect();
    for (line, to) in drawn.iter_mut().zip(spread(&ends, 19.0, top + 4.0, bottom - 2.0).into_iter().chain(std::iter::repeat(0.0))) {
        let (end, lit) = (line.1[line.1.len() - 1], Some(line.0) == picked);
        let name = shape(&board.runs[line.0].title, SANS, 13., if lit { CREAM } else { SLATE }, window);
        // One still going keeps its name beside it: a line out to the edge would look like results.
        if end.0 < right - 1.0 {
            line.2 = end.1;
            write(name, end.0 + 10.0, end.1 - 14.0, window, cx);
            continue;
        }
        line.2 = to;
        stroke(&[(end.0 + 7.0, end.1), (right + 18.0, to)], 1.0, rgb(if lit { SLATE } else { DIM }).into(), window);
        write(name, right + 24.0, to, window, cx);
    }
    Drawn { left, right, lines: drawn }
}

impl Render for Noise {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.library.is_none() {
            self.read(cx);
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus);
        }
        let page = div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(Self::moved))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.dragging = false))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .px(px(56.));
        let board = match &self.board {
            None => return page.justify_center().child(body("Reading the clips and results")),
            Some(Err(e)) => {
                return page.justify_center().gap(px(12.)).child(title("No clips to add noise to")).child(body(e.clone())).child(body("Get the test clips in Models, then come back."));
            }
            Some(Ok(board)) => board.clone(),
        };
        // A chart needs one level finished by someone.
        if board.runs.iter().all(|r| r.point(Test::Clean).is_none()) {
            return page.child(self.start(&board, cx));
        }

        let on = self.on(cx);
        let player = &self.bench.read(cx).player;
        let (now, playing, sound) = if on { (player.position(), player.playing(), player.has_output()) } else { (0.0, false, player.has_output()) };
        if playing {
            window.request_animation_frame();
        }
        let short = window.viewport_size().height < px(740.);
        let stop = nearest(self.at);
        let test = test(self.kind, stop);
        let lines = self.lines(&board);
        let picked = self.picked(&board, &lines);
        let verdict = self.say(&board, &lines, test);
        let clip = &board.plan.clips[self.clip];
        let rows: Vec<_> = lines.iter().map(|&r| self.wrote(&board, r, test, Some(r) == picked, cx).into_any_element()).collect();

        page.child(self.head(stop, if window.viewport_size().width < px(1160.) { 28. } else { 40. }, cx))
            .child(self.waveform(now, if short { 56. } else { 112. }, cx))
            .child(self.control(stop, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .mt(px(10.))
                    .flex()
                    .gap(px(48.))
                    .child(
                        div()
                            .id("noise-wrote")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .pb(px(12.))
                                    .child(label(format!("What was said. {}", clip.title)))
                                    .child(div().text_size(px(16.)).line_height(px(24.)).text_color(rgb(SLATE)).child(SharedString::from(clip.text.clone()))),
                            )
                            .children(rows),
                    )
                    .child(
                        div()
                            .id("noise-numbers")
                            .w(relative(0.52))
                            .flex_none()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .pb(px(12.))
                            .child(label("Words wrong in every 100"))
                            .child(self.plot(board.clone(), lines.clone(), picked, stop, cx))
                            .child(self.about(&board, picked, test))
                            .when(!verdict.is_empty(), |d| d.child(label(verdict).flex_none().line_height(px(19.)))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(68.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(rgb(HAIR))
                    .child(button("noise-play", if playing { "Pause" } else { "Play" }, true).on_click(cx.listener(|this, _, _, cx| this.toggle(cx))))
                    .child(button("noise-next", "Next clip", false).on_click(cx.listener(|this, _, _, cx| this.next(1, cx))))
                    .child(button("noise-choose", "Models", false).on_click(cx.listener(|this, _, _, cx| {
                        this.choosing = !this.choosing;
                        cx.notify();
                    })))
                    .child(match &self.running {
                        Some(run) => div().flex_1().min_w_0().ml(px(18.)).flex().child(self.progress(run, cx)),
                        None => div().flex_1().min_w_0().ml(px(18.)).child(self.trouble(cx).unwrap_or_else(|| {
                            label(format!("{} clips, {} from each of seven kinds of speech, the same for every model", board.plan.clips.len(), noise::PER_SET))
                        })),
                    })
                    .when(!sound, |d| d.child(label("No speakers found").flex_none().text_color(rgb(CREAM)))),
            )
            .when(self.choosing, |d| d.child(self.picker(&board, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_and_the_levels_agree() {
        for (i, l) in LEVELS.iter().enumerate() {
            let at = place(i + 1);
            assert!((db(at).unwrap() - *l as f32).abs() < 0.01 && nearest(at) == i + 1);
            assert!((gain(at) - noise::gain(*l as f32)).abs() < 1e-4);
        }
        assert_eq!((gain(0.0), nearest(0.0), db(0.1)), (0.0, 0, None));
        // Louder all the way along, with no jump where the fade meets the scale.
        let all: Vec<f32> = (0..=1000).map(|i| gain(i as f32 / 1000.0)).collect();
        assert!(all.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 0.01));
    }

    #[test]
    fn names_never_overlap_or_leave_the_chart() {
        let out = spread(&[10.0, 12.0, 95.0, 99.0, 99.5], 19.0, 0.0, 100.0);
        assert!(out.windows(2).all(|w| w[1] - w[0] >= 18.99) && out[0] >= 0.0 && out[4] <= 100.0);
        assert_eq!(list(&["a", "b", "c"]), "a, b and c");
    }
}
