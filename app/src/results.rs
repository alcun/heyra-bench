//! Accuracy against speed, and each model's worst mistakes.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use bench_core::compare::{self, Call, Mark, Mistake, Plot, Point, Scores, Standing, Versus, View};
use bench_core::share;
use bench_core::store::Library;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Div, Entity, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, Pixels, Render, ShapedLine, SharedString, Stateful, TextRun, Window, canvas, div, font, point,
    prelude::*, px, quad, rgb, size,
};

use crate::bench::{Bench, Go};
use crate::languages::Languages;
use crate::shell::Screen;
use crate::theme::*;

/// Everything the screen shows, worked out once for a library.
struct Data {
    library: Arc<Library>,
    scores: Scores,
    /// The average first, then each kind of speech on its own.
    views: Vec<(String, View)>,
    /// Computers that ran something, this one first.
    places: Vec<String>,
}

struct Detail {
    versus: Option<Versus>,
    worst: Vec<Mistake>,
}

pub struct Results {
    bench: Entity<Bench>,
    /// The other languages, and whether they're what's open.
    languages: Entity<Languages>,
    abroad: bool,
    sound: Entity<Sound>,
    data: Option<Arc<Data>>,
    /// The library being counted.
    counting: Option<Arc<Library>>,
    view: usize,
    place: usize,
    chosen: Option<usize>,
    other: Option<usize>,
    /// Picking the second model.
    choosing: bool,
    hover: Option<usize>,
    plot: Rc<RefCell<(Bounds<Pixels>, Plot)>>,
    detail: Option<Detail>,
    /// Drops answers to a question no longer asked.
    asked: usize,
    more: bool,
    with_clips: bool,
    saved: Option<Result<PathBuf, String>>,
    saving: bool,
}

impl Results {
    pub fn new(bench: Entity<Bench>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&bench, |_, _, cx| cx.notify()).detach();
        let sound = cx.new(|_| Sound::new(bench.clone()));
        cx.observe(&sound, |_, _, cx| cx.notify()).detach();
        Results {
            languages: cx.new(|cx| Languages::new(bench.clone(), cx)),
            abroad: false,
            bench,
            sound,
            data: None,
            counting: None,
            view: 0,
            place: 0,
            chosen: None,
            other: None,
            choosing: false,
            hover: None,
            plot: Default::default(),
            detail: None,
            asked: 0,
            more: false,
            with_clips: true,
            saved: None,
            saving: false,
        }
    }

    /// Count the words of a library not counted yet.
    fn count(&mut self, cx: &mut Context<Self>) {
        let library = self.bench.read(cx).library.clone();
        if self.counting.as_ref().is_some_and(|l| Arc::ptr_eq(l, &library)) {
            return;
        }
        self.counting = Some(library.clone());
        cx.spawn(async move |this, cx| {
            let counted = library.clone();
            let data = cx.background_executor().spawn(async move { Arc::new(read(counted)) }).await;
            let _ = this.update(cx, |r, cx| {
                if r.counting.as_ref().is_some_and(|l| Arc::ptr_eq(l, &library)) {
                    r.take(data, cx);
                }
            });
        })
        .detach();
    }

    /// New numbers in, keeping the models and view that were open.
    fn take(&mut self, data: Arc<Data>, cx: &mut Context<Self>) {
        if let Some(old) = &self.data {
            let id = |run: Option<usize>| run.and_then(|r| data.scores.runs.iter().position(|n| n.id == old.scores.runs[r].id));
            (self.chosen, self.other) = (id(self.chosen), id(self.other));
            let (view, place) = (&old.views[self.view].0, old.places.get(self.place));
            self.view = data.views.iter().position(|v| v.0 == *view).unwrap_or(0);
            self.place = data.places.iter().position(|p| Some(p) == place).unwrap_or(0);
        }
        self.data = Some(data);
        self.hover = None;
        self.settle(cx);
    }

    /// The models on the chart: in this view, run on this computer.
    fn here<'a>(&self, data: &'a Data) -> Vec<&'a Standing> {
        let place = data.places.get(self.place);
        data.views[self.view].1.models.iter().filter(|m| Some(&data.scores.runs[m.run].place) == place).collect()
    }

    /// After any change: make sure a model in view is chosen, and work out its details.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else { return };
        let there = |run: Option<usize>| run.filter(|r| data.views[self.view].1.models.iter().any(|m| m.run == *r));
        let chosen = there(self.chosen).or_else(|| self.here(&data).first().map(|m| m.run));
        let other = there(self.other).filter(|r| Some(*r) != chosen);
        (self.chosen, self.other) = (chosen, other);
        self.asked += 1;
        self.more = false;
        cx.notify();
        let Some(run) = chosen else {
            self.detail = None;
            return;
        };
        let (asked, view) = (self.asked, self.view);
        cx.spawn(async move |this, cx| {
            let detail = cx
                .background_executor()
                .spawn(async move {
                    let columns = &data.views[view].1.columns;
                    Detail {
                        versus: other.and_then(|o| data.scores.versus(run, o, columns)),
                        worst: data.scores.worst(&data.library, run, columns, 12),
                    }
                })
                .await;
            let _ = this.update(cx, |r, cx| {
                if r.asked == asked {
                    r.detail = Some(detail);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose(&mut self, run: usize, cx: &mut Context<Self>) {
        if self.choosing {
            (self.other, self.choosing) = (Some(run), false);
        } else {
            if self.other == Some(run) {
                self.other = self.chosen;
            }
            self.chosen = Some(run);
        }
        self.settle(cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else { return };
        let Some(place) = data.places.get(self.place).cloned() else { return };
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let folder = Some(home.join("Documents")).filter(|d| d.is_dir()).unwrap_or(home);
        let (pair, clips) = ((self.chosen, self.other), self.with_clips);
        let asked = cx.prompt_for_new_path(&folder, Some("Heyra Bench results.html"));
        self.saved = None;
        cx.spawn(async move |this, cx| {
            let to = match asked.await {
                Ok(Ok(Some(path))) => path,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |r, cx| {
                        r.saved = Some(Err(format!("Couldn't open the save window: {e}")));
                        cx.notify();
                    });
                    return;
                }
                _ => return,
            };
            let to = if to.extension().is_some() { to } else { to.with_extension("html") };
            let _ = this.update(cx, |r, cx| {
                r.saving = true;
                cx.notify();
            });
            let path = to.clone();
            let done = cx
                .background_executor()
                .spawn(async move {
                    share::save(&share::Page { library: &data.library, scores: &data.scores, place: &place, pair, clips }, &path)
                })
                .await;
            let _ = this.update(cx, |r, cx| {
                (r.saving, r.saved) = (false, Some(done.map(|_| to)));
                cx.notify();
            });
        })
        .detach();
    }
}

fn read(library: Arc<Library>) -> Data {
    let scores = Scores::new(&library);
    let board = scores.board();
    let mut views = Vec::new();
    if board.len() > 1 {
        views.push((if board.len() == 7 { "All seven kinds" } else { "All kinds" }.to_string(), scores.view(&board)));
    }
    for (c, column) in scores.columns.iter().enumerate() {
        views.push((column.title.clone(), scores.view(&[c])));
    }
    if views.is_empty() {
        views.push((String::new(), View::default()));
    }
    let mut places: Vec<(usize, String)> = Vec::new();
    for run in scores.runs.iter().filter(|r| r.clips.iter().flatten().any(Option::is_some)) {
        match places.iter_mut().find(|p| p.1 == run.place) {
            Some(p) => p.0 += 1,
            None => places.push((1, run.place.clone())),
        }
    }
    let me = bench_core::machine().to_lowercase();
    places.sort_by_key(|p| (me.is_empty() || !p.1.to_lowercase().starts_with(&me), std::cmp::Reverse(p.0)));
    Data { library, scores, views, places: places.into_iter().map(|p| p.1).collect() }
}

pub fn megabytes(mb: Option<f32>) -> String {
    match mb {
        Some(mb) if mb >= 1000.0 => format!("{:.1} GB", mb / 1000.0),
        Some(mb) => format!("{mb:.0} MB"),
        None => "size not known".into(),
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One of a row of plain words, the open one in cream.
fn choice(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .py(px(5.))
        .border_b_1()
        .border_color(if on { rgb(CREAM).into() } else { gpui::transparent_black() })
        .text_size(px(14.))
        .text_color(rgb(if on { CREAM } else { SLATE }))
        .hover(|d| d.text_color(rgb(CREAM)))
        .cursor_pointer()
        .child(text.into())
}

pub fn heading(text: impl Into<SharedString>) -> Div {
    div().text_size(px(20.)).line_height(px(26.)).font_weight(FontWeight::MEDIUM).child(text.into())
}

fn shape(text: &str, family: &'static str, height: f32, color: Hsla, window: &Window) -> ShapedLine {
    let run = TextRun { len: text.len(), font: font(family), color, background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_line(text.to_string().into(), px(height), &[run], None)
}

struct Named {
    run: usize,
    title: String,
    speed: f32,
    rate: f32,
    mb: Option<f32>,
    off: bool,
}

/// The chart itself. Leaves its layout in `kept` for the mouse.
fn chart(list: Vec<Named>, kept: Rc<RefCell<(Bounds<Pixels>, Plot)>>, chosen: Option<usize>, other: Option<usize>, hover: Option<usize>) -> impl IntoElement {
    const ROW: f32 = 18.0;
    canvas(
        move |bounds, window, _| {
            let points: Vec<Point> = list
                .iter()
                .map(|n| Point {
                    speed: n.speed,
                    rate: n.rate,
                    mb: n.mb,
                    name: f32::from(shape(&n.title, SANS, 13., rgb(CREAM).into(), window).width),
                    off: n.off,
                })
                .collect();
            let plot = compare::plot(&points, bounds.size.width.into(), bounds.size.height.into(), ROW);
            *kept.borrow_mut() = (bounds, plot.clone());
            (list, plot)
        },
        move |bounds, (list, plot), window, cx| {
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let write = |line: ShapedLine, x: f32, y: f32, window: &mut Window, cx: &mut App| {
                let _ = line.paint(at(x, y - ROW / 2.0), px(ROW), window, cx);
            };
            for &(y, v) in &plot.up {
                window.paint_quad(gpui::fill(Bounds::new(at(plot.left, y.round()), size(px(plot.right - plot.left), px(1.))), rgb(HAIR)));
                let n = shape(&share::number(v), MONO, 11., rgb(SLATE).into(), window);
                let w = f32::from(n.width);
                write(n, plot.left - 12.0 - w, y, window, cx);
            }
            for &(x, v) in &plot.across {
                let n = shape(&format!("{}×", share::number(v)), MONO, 11., rgb(SLATE).into(), window);
                let w = f32::from(n.width);
                write(n, x - w / 2.0, plot.bottom + 18.0, window, cx);
            }
            let bottom = shape("Times faster than real time", SANS, 13., rgb(SLATE).into(), window);
            let w = f32::from(bottom.width);
            write(bottom, plot.right - w, plot.bottom + 42.0, window, cx);

            let lit = |run: usize| Some(run) == chosen || Some(run) == other || Some(run) == hover;
            for (d, n) in plot.dots.iter().zip(&list) {
                if let Some((x, y)) = d.leader {
                    let mut path = PathBuilder::stroke(px(1.));
                    path.move_to(at(d.x, d.y));
                    path.line_to(at(x, y));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(if lit(n.run) { SLATE } else { DIM }));
                    }
                }
            }
            // The chosen ones last, so nothing covers them.
            let mut order: Vec<usize> = (0..plot.dots.len()).collect();
            order.sort_by_key(|&i| lit(list[i].run));
            for i in order {
                let (d, n) = (&plot.dots[i], &list[i]);
                let ground: Hsla = rgb(GROUND).into();
                if n.mb.is_none() {
                    // No size to draw: a small diamond, not a small dot.
                    let mut path = PathBuilder::stroke(px(1.6));
                    path.add_polygon(&[at(d.x, d.y - 6.), at(d.x + 6., d.y), at(d.x, d.y + 6.), at(d.x - 6., d.y)], true);
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(if lit(n.run) { CREAM } else { SLATE }));
                    }
                } else {
                    let mut circle = |r: f32, fill: Hsla, border: f32, line: Hsla| {
                        let b = Bounds::new(at(d.x - r, d.y - r), size(px(r * 2.), px(r * 2.)));
                        window.paint_quad(quad(b, px(r), fill, px(border), line, Default::default()));
                    };
                    // A ring of ground keeps dots that overlap apart.
                    circle(d.r + 2.0, ground, 0.0, ground);
                    match () {
                        _ if Some(n.run) == chosen => circle(d.r, rgb(CREAM).into(), 0.0, ground),
                        _ if Some(n.run) == other => circle(d.r, rgb(GROUND).into(), 2.5, rgb(CREAM).into()),
                        _ if Some(n.run) == hover => circle(d.r, rgb(SLATE).into(), 0.0, ground),
                        _ => circle(d.r, rgb(DIM).into(), 0.0, ground),
                    }
                }
                if let Some((x, y)) = d.name {
                    let name = shape(&n.title, SANS, 13., rgb(if lit(n.run) { CREAM } else { SLATE }).into(), window);
                    write(name, x, y, window, cx);
                }
            }
        },
    )
    .size_full()
}

impl Results {
    /// The screen's name, and which half of it is open.
    fn top(&self, cx: &mut Context<Self>) -> Div {
        let half = |id: &'static str, text: &'static str, abroad: bool| {
            choice(id, text, self.abroad == abroad).on_click(cx.listener(move |r, _, _, cx| {
                r.bench.read(cx).player.pause();
                r.abroad = abroad;
                cx.notify();
            }))
        };
        let halves = div().flex().gap(px(22.)).child(half("english", "English", false)).child(half("abroad", "Other languages", true));
        div().flex().items_end().gap(px(32.)).child(title("Results")).child(halves)
    }

    fn header(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let view = &data.views[self.view].1;
        let kinds = if view.columns.len() > 1 { format!(", {} kinds of speech", view.columns.len()) } else { String::new() };
        let ran = data.places.get(self.place).map(|p| format!(", run on {p}")).unwrap_or_default();
        let of = if view.clips < view.of { format!(" of {}", view.of) } else { String::new() };
        let hint = match &self.saved {
            Some(Err(e)) => label(e.clone()).text_color(rgb(WRONG)).into_any_element(),
            Some(Ok(path)) => {
                let shown = path.clone();
                div()
                    .flex()
                    .gap(px(12.))
                    .child(label("Saved"))
                    .child(
                        label("Show it")
                            .id("show-page")
                            .text_color(rgb(CREAM))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| cx.reveal_path(&shown)),
                    )
                    .into_any_element()
            }
            None => {
                let on = self.with_clips;
                div()
                    .id("with-clips")
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .cursor_pointer()
                    .on_click(cx.listener(|r, _, _, cx| {
                        r.with_clips = !r.with_clips;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(14.))
                            .p(px(3.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(if on { CREAM } else { DIM }))
                            .when(on, |d| d.child(div().size_full().rounded(px(1.)).bg(rgb(CREAM)))),
                    )
                    .child(label("Include clips to play"))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .items_end()
            .justify_between()
            .gap(px(32.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(self.top(cx))
                    .child(body(format!("{}{of}{kinds}{ran}.", plural(view.clips, "clip", "clips")))),
            )
            .child(
                div().flex_none().flex().items_center().gap(px(20.)).child(hint).child(
                    button("save-page", if self.saving { "Saving" } else { "Save results page" }, false).on_click(cx.listener(|r, _, _, cx| {
                        if !r.saving {
                            r.save(cx);
                        }
                    })),
                ),
            )
    }

    fn filters(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let mut kinds = [Vec::new(), Vec::new()];
        for (i, (name, v)) in data.views.iter().enumerate().filter(|(_, v)| !v.1.models.is_empty()) {
            let apart = v.columns.iter().any(|&c| !data.scores.columns[c].board);
            kinds[apart as usize].push(choice(("kind", i), name.clone(), i == self.view).on_click(cx.listener(move |r, _, _, cx| {
                r.view = i;
                r.settle(cx);
            })));
        }
        let [board, apart] = kinds;
        let row = || div().flex().flex_wrap().gap_x(px(22.)).gap_y(px(4.));
        let places = data.places.iter().enumerate().map(|(i, name)| {
            choice(("place", i), name.clone(), i == self.place).on_click(cx.listener(move |r, _, _, cx| {
                if r.place != i {
                    (r.place, r.chosen, r.other) = (i, None, None);
                    r.settle(cx);
                }
            }))
        });
        div().flex().flex_col().gap(px(6.)).when(!board.is_empty(), |d| d.child(row().children(board)))
            .when(!apart.is_empty(), |d| d.child(row().items_center().child(label("Not in the average:")).children(apart)))
            .when(data.places.len() > 1, |d| {
            d.child(row().items_center().child(label("Speeds only compare on one computer:")).children(places))
        })
    }

    fn chart(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let here = self.here(data);
        let off = compare::off_scale(&here.iter().map(|m| m.rate).collect::<Vec<_>>());
        let list: Vec<Named> = here
            .iter()
            .zip(off)
            .map(|(m, off)| {
                let run = &data.scores.runs[m.run];
                Named { run: m.run, title: compare::named(&run.title, m.rate, off), speed: m.speed, rate: m.rate, mb: run.mb, off }
            })
            .collect();
        let runs: Rc<Vec<usize>> = Rc::new(list.iter().map(|n| n.run).collect());
        let under = {
            let (plot, runs) = (self.plot.clone(), runs.clone());
            move |at: gpui::Point<Pixels>| -> Option<usize> {
                let kept = plot.borrow();
                let (x, y) = (f32::from(at.x - kept.0.origin.x), f32::from(at.y - kept.0.origin.y));
                let far = |d: &compare::Dot| (d.x - x).hypot(d.y - y) - d.r;
                let (i, d) = kept.1.dots.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1)))?;
                (far(d) < 10.0).then(|| runs.get(i).copied()).flatten()
            }
        };
        let clicked = under.clone();
        let tip = self.hover.and_then(|run| {
            let i = runs.iter().position(|r| *r == run)?;
            let kept = self.plot.borrow();
            let (dot, wide) = (kept.1.dots.get(i)?, f32::from(kept.0.size.width));
            let run = &data.scores.runs[run];
            let line = |n: String, what: &'static str| div().flex().items_baseline().gap(px(8.)).child(readout(n)).child(label(what));
            let left = if dot.x + dot.r + 270.0 > wide { dot.x - dot.r - 262.0 } else { dot.x + dot.r + 12.0 };
            Some(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px((dot.y - 60.0).clamp(0.0, 280.0)))
                    .w(px(250.))
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .rounded(px(10.))
                    .bg(rgb(PANEL))
                    .shadow_lg()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).child(run.title.clone()))
                    .child(line(format!("{:.1}", here[i].rate), "words wrong in every 100"))
                    .child(line(format!("{:.0}×", here[i].speed), "faster than real time"))
                    .child(match run.mb {
                        Some(_) => line(megabytes(run.mb), "on disk"),
                        None => label("Size not known"),
                    }),
            )
        });
        let unsized_ones = list.iter().any(|n| n.mb.is_none());
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(label("Words wrong in every 100"))
            .child(
                div()
                    .id("chart")
                    .relative()
                    .h(px(420.))
                    .w_full()
                    .when(self.hover.is_some(), |d| d.cursor(CursorStyle::PointingHand))
                    .on_mouse_move(cx.listener(move |r, e: &MouseMoveEvent, _, cx| {
                        let now = under(e.position);
                        if r.hover != now {
                            r.hover = now;
                            cx.notify();
                        }
                    }))
                    .on_hover(cx.listener(|r, over: &bool, _, cx| {
                        if !over && r.hover.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |r, e: &MouseDownEvent, _, cx| {
                            if let Some(run) = clicked(e.position) {
                                r.choose(run, cx);
                            }
                        }),
                    )
                    .child(chart(list, self.plot.clone(), self.chosen, self.other, self.hover))
                    .children(tip),
            )
            .child(label(if unsized_ones {
                "Higher is more accurate. A bigger dot is a bigger model on disk, a diamond is one whose size isn't known."
            } else {
                "Higher is more accurate. A bigger dot is a bigger model on disk."
            }))
    }

    /// The chosen model in large type, and how it does against a second one.
    fn side(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let panel = div().w(px(300.)).flex_none().flex().flex_col();
        let view = &data.views[self.view].1;
        if self.choosing {
            let rows = view.models.iter().filter(|m| Some(m.run) != self.chosen).map(|m| {
                let run = m.run;
                div()
                    .id(("other", run))
                    .flex()
                    .justify_between()
                    .items_baseline()
                    .gap(px(12.))
                    .py(px(7.))
                    .text_color(rgb(SLATE))
                    .hover(|d| d.text_color(rgb(CREAM)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |r, _, _, cx| r.choose(run, cx)))
                    .child(div().text_size(px(15.)).child(data.scores.runs[run].title.clone()))
                    .child(readout(format!("{:.1}", m.rate)).text_color(rgb(SLATE)))
            });
            return panel
                .gap(px(14.))
                .child(
                    div().flex().justify_between().items_baseline().child(heading("Compare with")).child(
                        label("Cancel").id("cancel").cursor_pointer().hover(|d| d.text_color(rgb(CREAM))).on_click(cx.listener(|r, _, _, cx| {
                            r.choosing = false;
                            cx.notify();
                        })),
                    ),
                )
                .child(div().id("others").max_h(px(440.)).overflow_y_scroll().pr(px(10.)).children(rows));
        }
        let find = |run: Option<usize>| view.models.iter().enumerate().find(|(_, m)| Some(m.run) == run);
        let Some((rank, m)) = find(self.chosen) else { return panel };
        let run = &data.scores.runs[m.run];
        let fact = |n: String, what: String| div().flex().flex_col().gap(px(2.)).child(readout(n).text_size(px(17.))).child(label(what));
        let away = data.places.get(self.place) != Some(&run.place);
        let standing = match () {
            _ if view.models.len() < 2 => None,
            _ if rank == 0 => Some("The fewest mistakes of all"),
            _ if m.near_best => Some("Too close to the best to call"),
            _ => None,
        };
        let panel = panel
            .gap(px(22.))
            .child(
                div().flex().flex_col().gap(px(4.)).child(heading(run.title.clone()).text_size(px(22.))).children(standing.map(label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().font_family(MONO).text_size(px(52.)).line_height(px(56.)).child(format!("{:.1}", m.rate)))
                    .child(label("words wrong in every 100")),
            )
            .child(
                div()
                    .flex()
                    .gap(px(32.))
                    .child(fact(
                        format!("{:.0}×", m.speed),
                        if away { format!("real time on {}", run.place) } else { "faster than real time".into() },
                    ))
                    .children(run.mb.map(|_| fact(megabytes(run.mb), "on disk".into()))),
            );
        let compare = |text: &'static str| {
            button("compare", text, false).on_click(cx.listener(|r, _, _, cx| {
                r.choosing = true;
                cx.notify();
            }))
        };
        let Some((_, o)) = find(self.other) else {
            return panel.when(view.models.len() > 1, |p| p.child(div().flex().child(compare("Compare with another"))));
        };
        let name = data.scores.runs[o.run].title.clone();
        let versus = self.detail.as_ref().and_then(|d| d.versus);
        let verdict = versus.map(|v| {
            let range = |a: f32, b: f32| format!("The gap is likely between {:.1} and {:.1} words in every 100.", a.abs().min(b.abs()), a.abs().max(b.abs()));
            match v.call() {
                Call::Better => (format!("{} makes fewer mistakes", run.title), range(v.low, v.high)),
                Call::Worse => (format!("{name} makes fewer mistakes"), range(v.low, v.high)),
                Call::TooClose => (
                    "Too close to call".to_string(),
                    format!("They're {:.1} apart in every 100 words. Other clips could turn it round.", v.diff.abs()),
                ),
                Call::TooFew => ("Too few clips to say".to_string(), format!("Only {} they both have.", plural(v.clips, "clip", "clips"))),
            }
        });
        panel
            .child(div().h(px(1.)).bg(rgb(HAIR)))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_baseline()
                    .child(div().text_size(px(15.)).child(format!("Against {name}")))
                    .child(readout(format!("{:.1}", o.rate)).text_size(px(17.))),
            )
            .children(verdict.map(|(what, why)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(17.)).line_height(px(23.)).font_weight(FontWeight::MEDIUM).child(what))
                    .child(label(why).line_height(px(19.)))
            }))
            .child(
                div().flex().gap(px(10.)).child(compare("Change")).child(button("alone", "Stop comparing", false).on_click(cx.listener(
                    |r, _, _, cx| {
                        r.other = None;
                        r.settle(cx);
                    },
                ))),
            )
    }

    /// The chosen model on each kind of speech, and the second one under it.
    fn kinds(&self, data: &Data) -> Div {
        let one = |run: Option<usize>, c: usize| -> Option<f32> {
            let run = run?;
            // The number the average is made of, or for the rest that column's own view.
            data.views
                .iter()
                .find(|v| v.1.columns.contains(&c) && v.1.models.iter().any(|m| m.run == run))
                .and_then(|v| v.1.models.iter().find(|m| m.run == run)?.by_column[c])
        };
        let columns = &data.scores.columns;
        let most = (0..columns.len()).flat_map(|c| [one(self.chosen, c), one(self.other, c)]).flatten().fold(1.0f32, f32::max);
        let bar = |rate: Option<f32>, color: u32| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().h(px(4.)).child(
                    div().h_full().rounded_r(px(2.)).bg(rgb(color)).w(gpui::relative(rate.map_or(0.0, |r| (r / most).max(0.004)))),
                ))
                .child(
                    readout(rate.map_or("–".into(), |r| format!("{r:.1}")))
                        .w(px(44.))
                        .flex()
                        .justify_end()
                        .text_color(rgb(if color == CREAM { CREAM } else { SLATE })),
                )
        };
        let row = |c: usize| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label(columns[c].title.clone()))
                .child(bar(one(self.chosen, c), CREAM))
                .when(self.other.is_some(), |d| d.child(bar(one(self.other, c), DIM)))
        };
        let (board, rest): (Vec<_>, Vec<_>) = (0..columns.len()).filter(|&c| one(self.chosen, c).is_some()).partition(|&c| columns[c].board);
        let name = |run: Option<usize>, color: u32| {
            run.map(|r| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(div().w(px(14.)).h(px(4.)).rounded_r(px(2.)).bg(rgb(color)))
                    .child(label(data.scores.runs[r].title.clone()))
            })
        };
        div()
            .w(px(340.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(heading("By kind of speech"))
                    .child(label("Words wrong in every 100, so shorter is better")),
            )
            .when(self.other.is_some(), |d| {
                d.child(div().flex().flex_wrap().gap_x(px(20.)).gap_y(px(4.)).children(name(self.chosen, CREAM)).children(name(self.other, DIM)))
            })
            .children(board.into_iter().map(row))
            .when(!rest.is_empty(), |d| {
                d.child(div().pt(px(10.)).border_t_1().border_color(rgb(HAIR)).child(label("Not part of the average"))).children(rest.into_iter().map(row))
            })
    }

    fn mistakes(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let list = div().flex_1().min_w_0().flex().flex_col().gap(px(18.)).child(
            div().flex().flex_col().gap(px(6.)).child(heading("Worst mistakes")).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(5.))
                    .text_size(px(13.))
                    .text_color(rgb(SLATE))
                    .child(div().text_color(rgb(WRONG)).child("Wrong words"))
                    .child("have what was said above them,")
                    .child(div().text_color(rgb(WRONG)).line_through().child("struck out"))
                    .child("is a word left out and")
                    .child(div().text_color(rgb(WRONG)).underline().child("underlined"))
                    .child("one nobody said."),
            ),
        );
        let Some(detail) = &self.detail else { return list.child(body("Looking for them.")) };
        if detail.worst.is_empty() {
            return list.child(body("None on these clips."));
        }
        let shown = if self.more { detail.worst.len() } else { 5 };
        let (sound, other) = (&self.sound, self.other.and_then(|o| data.library.runs.get(o)));
        list.children(detail.worst.iter().take(shown).enumerate().map(|(i, m)| {
            let path = data.library.set(&m.set).map(|s| s.dir.join(&m.file)).unwrap_or_default();
            let state = sound.read(cx).state(&path, cx);
            // How the second model did on the same clip.
            let theirs = other.and_then(|run| {
                let c = data.scores.columns.iter().position(|c| c.set == m.set && c.title == m.kind)?;
                let set = data.library.set(&m.set)?;
                let k = data.scores.runs[self.other?].clips[c][set.refs.iter().position(|r| r.file == m.file)?]?;
                Some(label(format!("{} got {} wrong", run.title, k.errors)))
            });
            div()
                .flex()
                .gap(px(18.))
                .pt(px(18.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .child(play_button(("play", i), state, 36.).on_click({
                    let (sound, path) = (sound.clone(), path.clone());
                    move |_, _, cx| sound.update(cx, |s, cx| s.toggle(&path, cx))
                }))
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
                                .flex_wrap()
                                .gap_x(px(16.))
                                .child(label(m.kind.clone()))
                                .child(label(format!("{} wrong in {}", m.errors, plural(m.words as usize, "word", "words"))))
                                .children(theirs)
                                .when(state == Playing::Failed, |d| d.child(label("Couldn't play this clip").text_color(rgb(WRONG)))),
                        )
                        .child(progress(state))
                        .child(words(&m.marks, 18.)),
                )
        }))
        .when(!self.more && detail.worst.len() > shown, |d| {
            d.child(div().flex().pl(px(54.)).child(button("more", "Show more", false).on_click(cx.listener(|r, _, _, cx| {
                r.more = true;
                cx.notify();
            }))))
        })
    }

    /// Every number on the chart as a table, with models run elsewhere too.
    fn table(&self, data: &Data, cx: &mut Context<Self>) -> Div {
        let view = &data.views[self.view].1;
        let place = data.places.get(self.place);
        let cell = |w: f32| div().w(px(w)).flex_none().flex().justify_end();
        let head = div()
            .flex()
            .gap(px(16.))
            .pb(px(8.))
            .child(div().flex_1().child(label("Model")))
            .child(cell(150.).child(label("Words wrong in 100")))
            .child(cell(130.).child(label("Speed")))
            .child(cell(110.).child(label("On disk")));
        let rows = view.models.iter().enumerate().map(|(i, m)| {
            let (index, run) = (m.run, &data.scores.runs[m.run]);
            let on = Some(m.run) == self.chosen || Some(m.run) == self.other;
            let note = if i == 0 { Some("fewest mistakes") } else if m.near_best { Some("too close to the best to call") } else { None };
            div()
                .id(("row", m.run))
                .flex()
                .items_baseline()
                .gap(px(16.))
                .py(px(11.))
                .border_t_1()
                .border_color(rgb(HAIR))
                .text_color(rgb(if on { CREAM } else { SLATE }))
                .hover(|d| d.text_color(rgb(CREAM)))
                .cursor_pointer()
                .on_click(cx.listener(move |r, _, _, cx| r.choose(index, cx)))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_baseline()
                        .gap(px(14.))
                        .child(div().text_size(px(15.)).child(run.title.clone()))
                        .children(note.map(|n| label(n).text_color(rgb(DIM)))),
                )
                .child(cell(150.).child(readout(format!("{:.1}", m.rate))))
                .child(cell(130.).child(if Some(&run.place) == place {
                    readout(format!("{:.0}×", m.speed))
                } else {
                    label("another computer").text_color(rgb(DIM))
                }))
                .child(cell(110.).child(match run.mb {
                    Some(_) => readout(megabytes(run.mb)).text_color(rgb(SLATE)),
                    None => label("not known").text_color(rgb(DIM)),
                }))
        });
        let waiting = view.left_out.iter().map(|&(run, has)| {
            label(format!("{} has {has} of {} clips so far, so it isn't here yet.", data.scores.runs[run].title, view.of)).pt(px(10.))
        });
        div().flex().flex_col().child(heading("Every model").pb(px(16.))).child(head).children(rows).children(waiting)
    }
}

impl Render for Results {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.abroad {
            return div()
                .id("abroad-page")
                .size_full()
                .overflow_y_scroll()
                .child(div().px(px(48.)).pt(px(36.)).pb(px(72.)).flex().flex_col().gap(px(44.)).child(self.top(cx)).child(self.languages.clone()))
                .into_any_element();
        }
        self.count(cx);
        if self.bench.read(cx).player.playing() {
            window.request_animation_frame();
        }
        let nothing = div()
            .size_full()
            .px(px(48.))
            .py(px(36.))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(10.))
            .child(self.top(cx))
            .child(
                body("Nothing here yet. Run a model on the test clips and this shows how many words it got wrong, how fast it was and where it slipped. Run a second to compare them.")
                    .max_w(px(560.)),
            )
            .child(button("to-models", "Go to Models", true).mt(px(14.)).on_click(cx.listener(|r, _, _, cx| r.bench.update(cx, |_, cx| cx.emit(Go(Screen::Models))))))
            .into_any_element();
        let top = self.top(cx);
        let empty = |text: &str| -> AnyElement {
            div().size_full().px(px(48.)).py(px(36.)).flex().flex_col().gap(px(10.)).child(top).child(body(text.to_string())).into_any_element()
        };
        let Some(data) = self.data.clone() else {
            return if !self.bench.read(cx).ready {
                div().into_any_element()
            } else if self.bench.read(cx).library.runs.is_empty() {
                nothing
            } else {
                empty("Counting the words.")
            };
        };
        if data.places.is_empty() {
            return if data.library.sets.is_empty() && !data.library.runs.is_empty() {
                empty("There are no clips on this computer, so nothing to score against. Get them from Models.")
            } else {
                nothing
            };
        }
        let nobody = self.here(&data).is_empty();
        div()
            .id("results")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .px(px(48.))
                    .pt(px(36.))
                    .pb(px(72.))
                    .flex()
                    .flex_col()
                    .gap(px(28.))
                    .child(self.header(&data, cx))
                    .child(self.filters(&data, cx))
                    .child(
                        div()
                            .flex()
                            .gap(px(48.))
                            .pt(px(8.))
                            .child(if nobody {
                                div().flex_1().h(px(460.)).child(body("No model on this computer has finished these clips."))
                            } else {
                                self.chart(&data, cx)
                            })
                            .child(self.side(&data, cx)),
                    )
                    .when(self.chosen.is_some(), |d| {
                        d.child(div().flex().gap(px(64.)).pt(px(28.)).child(self.kinds(&data)).child(self.mistakes(&data, cx)))
                    })
                    .child(div().pt(px(28.)).child(self.table(&data, cx))),
            )
            .into_any_element()
    }
}

// ---- shared with the blind test ----

/// A take word by word, what was really said in small type over each mistake.
pub fn words(marks: &[Mark], height: f32) -> Div {
    const MOST: usize = 160;
    let small = height * 0.66;
    let over = small + 2.0;
    let stack = |said: &str, word: Div| {
        div()
            .flex()
            .flex_col()
            .child(div().h(px(over)).text_size(px(small)).line_height(px(over)).text_color(rgb(SLATE)).child(said.to_string()))
            .child(word.text_color(rgb(WRONG)))
    };
    let row = div().flex().flex_wrap().gap_x(px(height * 0.32)).gap_y(px(2.)).text_size(px(height)).line_height(px(height * 1.4));
    let row = row.children(marks.iter().take(MOST).map(|m| match m {
        Mark::Kept(w) => div().pt(px(over)).child(w.clone()),
        Mark::Wrong { said, heard } => stack(said, div().child(heard.clone())),
        Mark::Missed(w) => stack("", div().line_through().child(w.clone())),
        Mark::Added(w) => stack("", div().underline().child(w.clone())),
    }));
    row.when(marks.len() > MOST, |d| d.child(label(format!("and {} more words", marks.len() - MOST)).pt(px(over + 4.))))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Playing {
    No,
    Loading,
    /// How far through, 0 to 1.
    Yes(f32),
    Paused(f32),
    Failed,
}

/// One clip at a time through the shared player.
pub struct Sound {
    bench: Entity<Bench>,
    on: Option<(PathBuf, Arc<Vec<f32>>)>,
    /// The loudest moment of each slice of the clip, 0 to 1, for drawing it.
    pub peaks: Arc<Vec<f32>>,
    loading: Option<PathBuf>,
    failed: Option<PathBuf>,
}

impl Sound {
    pub fn new(bench: Entity<Bench>) -> Sound {
        Sound { bench, on: None, peaks: Default::default(), loading: None, failed: None }
    }

    /// Is this clip the one in the player? Another screen may have put its own on since: then
    /// the player has let go of ours.
    fn holds(&self, path: &PathBuf) -> bool {
        self.on.as_ref().is_some_and(|(p, samples)| p == path && Arc::strong_count(samples) > 1)
    }

    pub fn state(&self, path: &PathBuf, cx: &App) -> Playing {
        if self.loading.as_ref() == Some(path) {
            return Playing::Loading;
        }
        if self.failed.as_ref() == Some(path) {
            return Playing::Failed;
        }
        let player = &self.bench.read(cx).player;
        if !self.holds(path) {
            return Playing::No;
        }
        let through = (player.position() / player.duration().max(0.01)).min(1.0);
        match player.playing() {
            true => Playing::Yes(through),
            false if through >= 1.0 || through == 0.0 => Playing::No,
            false => Playing::Paused(through),
        }
    }

    pub fn toggle(&mut self, path: &PathBuf, cx: &mut Context<Self>) {
        if self.holds(path) {
            let player = &self.bench.read(cx).player;
            if player.playing() { player.pause() } else { player.play() }
            cx.notify();
        } else {
            self.load(path, true, cx);
        }
    }

    pub fn seek(&mut self, through: f32, cx: &mut Context<Self>) {
        let player = &self.bench.read(cx).player;
        if self.on.as_ref().is_some_and(|(p, _)| self.holds(p)) {
            player.seek(through.clamp(0.0, 1.0) * player.duration());
            cx.notify();
        }
    }

    pub fn load(&mut self, path: &PathBuf, play: bool, cx: &mut Context<Self>) {
        self.bench.read(cx).player.pause();
        (self.loading, self.failed) = (Some(path.clone()), None);
        cx.notify();
        let path = path.clone();
        cx.spawn(async move |this, cx| {
            let from = path.clone();
            let read = cx
                .background_executor()
                .spawn(async move {
                    let (samples, rate) = bench_core::read_audio(&from)?;
                    let slice = samples.len().div_ceil(180).max(1);
                    let peaks: Vec<f32> = samples.chunks(slice).map(|c| c.iter().fold(0.0f32, |m, s| m.max(s.abs()))).collect();
                    let top = peaks.iter().fold(0.01f32, |m, p| m.max(*p));
                    Ok::<_, String>((samples, rate, peaks.into_iter().map(|p| p / top).collect::<Vec<_>>()))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                // Another clip was asked for meanwhile.
                if s.loading.as_ref() != Some(&path) {
                    return;
                }
                s.loading = None;
                match read {
                    Ok((samples, rate, peaks)) => {
                        let samples = Arc::new(samples);
                        let player = &s.bench.read(cx).player;
                        player.load(samples.clone(), rate);
                        if play {
                            player.play();
                        }
                        (s.on, s.peaks) = (Some((path, samples)), Arc::new(peaks));
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        s.failed = Some(path);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Play or pause, drawn. Gold while it sounds.
pub fn play_button(id: impl Into<gpui::ElementId>, state: Playing, across: f32) -> Stateful<Div> {
    let playing = matches!(state, Playing::Yes(_));
    let color = if playing { GOLD } else { CREAM };
    div()
        .id(id)
        .flex_none()
        .size(px(across))
        .rounded_full()
        .border_1()
        .border_color(rgb(if playing { GOLD } else { HAIR }))
        .hover(|d| d.bg(rgb(PANEL)))
        .cursor_pointer()
        .when(state == Playing::Loading, |d| d.opacity(0.5))
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, window, _| {
                    let c = b.center();
                    let u = b.size.width / 36.;
                    if playing {
                        for x in [-4.5, 1.5] {
                            window.paint_quad(gpui::fill(Bounds::new(c + point(u * x, u * -5.5), size(u * 3., u * 11.)), rgb(color)));
                        }
                    } else {
                        let mut path = PathBuilder::fill();
                        path.add_polygon(&[c + point(u * -3.5, u * -6.), c + point(u * 6., u * 0.), c + point(u * -3.5, u * 6.)], true);
                        if let Ok(path) = path.build() {
                            window.paint_path(path, rgb(color));
                        }
                    }
                },
            )
            .size_full(),
        )
}

pub fn progress(state: Playing) -> Div {
    let through = match state {
        Playing::Yes(t) | Playing::Paused(t) => t,
        _ => 0.0,
    };
    div().h(px(2.)).w_full().child(div().h_full().w(gpui::relative(through)).bg(rgb(GOLD)))
}
