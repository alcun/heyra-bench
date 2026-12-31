//! The numbers behind the Results screen and the blind test. Slow enough to belong off the
//! UI thread: `Scores::new` lines up every take once, the rest reads from that.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fetch;
use crate::store::{Library, Run, Set};
use crate::marks;
pub use crate::marks::Scorer;
use crate::wer::normalise_meant;
use crate::Meta;

/// Never in the average: DisfluencySpeech has two right answers, and someone's own voice is theirs.
const APART: [&str; 2] = ["disfluency", MY_VOICE];
/// Recordings of the person themselves. Nothing about these leaves the computer.
pub const MY_VOICE: &str = "my-voice";

/// A kind of speech, scored against one of its transcripts.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub set: String,
    pub title: String,
    /// Against the transcript with "um", restarts and repeats taken out.
    pub clean: bool,
    /// Counts toward the average: one of the leaderboard's sets.
    pub board: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clip {
    pub errors: u32,
    /// Out of these. In other languages models can differ here by a word or two: see `multilingual::score`.
    pub words: u32,
    pub secs: f32,
    pub took: f32,
}

/// One model, every clip scored: by column, then in the order of the set's refs.
pub struct Scored {
    pub id: String,
    pub title: String,
    /// The computer and how it ran. Speeds compare only where this is the same.
    pub place: String,
    /// On disk. None when it can't be known.
    pub mb: Option<f32>,
    pub clips: Vec<Vec<Option<Clip>>>,
}

pub struct Scores {
    pub columns: Vec<Column>,
    /// In the order of the library's runs.
    pub runs: Vec<Scored>,
}

/// A model's place among the others, over the clips they all have.
#[derive(Clone, Debug)]
pub struct Standing {
    pub run: usize,
    /// Words wrong in every 100: the mean over the kinds of speech in view.
    pub rate: f32,
    /// The same with all words in one heap, so sets with more words count for more.
    pub pooled: f32,
    /// By column, None for those not in view.
    pub by_column: Vec<Option<f32>>,
    /// Seconds of audio per second of work.
    pub speed: f32,
    /// Not reliably behind the best one here.
    pub near_best: bool,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub columns: Vec<usize>,
    /// Fewest words wrong first.
    pub models: Vec<Standing>,
    /// Models with too few of these clips to stand beside the rest: run, clips it has.
    pub left_out: Vec<(usize, usize)>,
    pub clips: usize,
    pub secs: f32,
    /// How many clips there are in all, for "340 of 700".
    pub of: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Call {
    Better,
    Worse,
    TooClose,
    /// Not enough clips to put a range on it.
    TooFew,
}

/// One model against another on the same clips. `diff` is words wrong per 100, first minus second.
#[derive(Clone, Copy, Debug)]
pub struct Versus {
    pub diff: f32,
    pub low: f32,
    pub high: f32,
    pub clips: usize,
}

impl Versus {
    pub fn call(&self) -> Call {
        match () {
            _ if self.clips < 30 => Call::TooFew,
            _ if self.high < 0.0 => Call::Better,
            _ if self.low > 0.0 => Call::Worse,
            _ => Call::TooClose,
        }
    }
}

/// How a word came out.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Kept(String),
    Wrong { said: String, heard: String },
    Missed(String),
    Added(String),
}

pub struct Mistake {
    pub set: String,
    pub kind: String,
    pub file: String,
    pub secs: f32,
    pub errors: u32,
    pub words: u32,
    pub marks: Vec<Mark>,
}

impl Scores {
    /// The other languages here, a column each. Never mixed with the English sets.
    pub fn languages(library: &Library) -> Scores {
        let column = |s: &Set| Column { set: s.name.clone(), title: s.title.clone(), clean: false, board: false };
        Scores::of(library, library.languages.iter().map(column).collect())
    }

    /// The English sets, and the person's own.
    pub fn new(library: &Library) -> Scores {
        // The examples inside the program are nobody's results.
        if library.examples {
            return Scores { columns: Vec::new(), runs: Vec::new() };
        }
        let mut columns = Vec::new();
        for s in &library.sets {
            let board = !APART.contains(&s.name.as_str()) && fetch::SETS.iter().any(|b| b.name == s.name);
            if s.refs.iter().any(|r| r.clean.is_some()) {
                columns.push(Column { set: s.name.clone(), title: format!("{}, every word", s.title), clean: false, board });
                columns.push(Column { set: s.name.clone(), title: format!("{}, cleaned up", s.title), clean: true, board: false });
            } else {
                columns.push(Column { set: s.name.clone(), title: s.title.clone(), clean: false, board });
            }
        }
        Scores::of(library, columns)
    }

    fn of(library: &Library, columns: Vec<Column>) -> Scores {
        let said: Vec<Vec<(&str, Vec<String>)>> = columns
            .iter()
            .map(|c| {
                let refs = library.set(&c.set).map(|s| s.refs.as_slice()).unwrap_or_default();
                refs.iter()
                    .map(|r| (r.file.as_str(), Scorer::of(&c.set).words(if c.clean { r.clean.as_deref().unwrap_or(&r.text) } else { &r.text })))
                    .collect()
            })
            .collect();
        let score = |run: &Run| Scored {
            id: run.id.clone(),
            title: run.title.clone(),
            place: place(&run.meta),
            mb: size_mb(&run.meta),
            clips: columns
                .iter()
                .zip(&said)
                .map(|(c, said)| {
                    let takes: HashMap<&str, _> =
                        run.takes.get(&c.set).into_iter().flatten().map(|t| (t.file.as_str(), t)).collect();
                    said.iter()
                        .map(|(file, words)| {
                            takes.get(file).map(|t| {
                                let scorer = Scorer::of(&c.set);
                                let (errors, words) = scorer.score(words, &scorer.words(&t.text));
                                Clip { errors: errors as u32, words: words as u32, secs: t.secs, took: t.took }
                            })
                        })
                        .collect()
                })
                .collect(),
        };
        // A few thousand clips by dozens of models: share it out.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
        let share = library.runs.len().div_ceil(threads).max(1);
        let runs = std::thread::scope(|s| {
            let score = &score;
            let parts: Vec<_> =
                library.runs.chunks(share).map(|runs| s.spawn(move || runs.iter().map(score).collect::<Vec<_>>())).collect();
            parts.into_iter().flat_map(|p| p.join().unwrap_or_default()).collect()
        });
        Scores { columns, runs }
    }

    /// The columns the average is taken over.
    pub fn board(&self) -> Vec<usize> {
        (0..self.columns.len()).filter(|&c| self.columns[c].board).collect()
    }

    fn has(&self, run: usize, columns: &[usize]) -> usize {
        columns.iter().map(|&c| self.runs[run].clips[c].iter().flatten().count()).sum()
    }

    /// Which clips of each column all these runs have.
    fn shared(&self, runs: &[usize], columns: &[usize]) -> Vec<Vec<usize>> {
        columns
            .iter()
            .map(|&c| {
                let len = runs.first().map_or(0, |&r| self.runs[r].clips[c].len());
                (0..len).filter(|&i| runs.iter().all(|&r| self.runs[r].clips[c][i].is_some())).collect()
            })
            .collect()
    }

    /// Every model over the same clips. One that has barely started would shrink the clips for
    /// all, so models with less than half as many as the fullest are left out.
    pub fn view(&self, columns: &[usize]) -> View {
        let most = (0..self.runs.len()).map(|r| self.has(r, columns)).max().unwrap_or(0);
        let finished = (0..self.runs.len()).any(|r| self.has(r, columns) == self.total(columns));
        let enough = |n: usize| n > 0 && if finished { n == most } else { n * 2 >= most };
        let (inside, outside): (Vec<_>, Vec<_>) = (0..self.runs.len()).partition(|&r| enough(self.has(r, columns)));
        let mut view = self.among(&inside, columns);
        view.left_out = outside.into_iter().map(|r| (r, self.has(r, columns))).filter(|x| x.1 > 0).collect();
        view
    }

    fn total(&self, columns: &[usize]) -> usize {
        columns.iter().map(|&c| self.runs.first().map_or(0, |r| r.clips[c].len())).sum()
    }

    /// These runs only, over the clips they share.
    pub fn among(&self, runs: &[usize], columns: &[usize]) -> View {
        let shared = self.shared(runs, columns);
        let clips = shared.iter().map(Vec::len).sum();
        let mut view = View { columns: columns.to_vec(), clips, of: self.total(columns), ..Default::default() };
        if clips == 0 {
            return view;
        }
        for &run in runs {
            let mut by_column = vec![None; self.columns.len()];
            let (mut errors, mut words, mut secs, mut took) = (0, 0, 0.0, 0.0);
            for (&c, shared) in columns.iter().zip(&shared) {
                let (mut e, mut w) = (0, 0);
                for clip in shared.iter().filter_map(|&i| self.runs[run].clips[c][i]) {
                    e += clip.errors;
                    w += clip.words;
                    secs += clip.secs;
                    took += clip.took;
                }
                by_column[c] = (w > 0).then(|| 100.0 * e as f32 / w as f32);
                errors += e;
                words += w;
            }
            view.secs = secs;
            let rates: Vec<f32> = by_column.iter().flatten().copied().collect();
            if rates.is_empty() {
                continue;
            }
            view.models.push(Standing {
                run,
                rate: rates.iter().sum::<f32>() / rates.len() as f32,
                pooled: 100.0 * errors as f32 / words as f32,
                by_column,
                speed: secs / took.max(1e-6),
                near_best: false,
            });
        }
        view.models.sort_by(|a, b| a.rate.total_cmp(&b.rate));
        if let Some(best) = view.models.first().map(|m| m.run) {
            for m in &mut view.models {
                m.near_best = m.run != best
                    && self.versus(m.run, best, columns).is_some_and(|v| v.call() != Call::Worse);
            }
        }
        view
    }

    /// `a` against `b` over the clips both have, with the range the difference falls in 95 times in
    /// 100 when the clips are drawn again: drawn within each set, the same clips for both.
    pub fn versus(&self, a: usize, b: usize, columns: &[usize]) -> Option<Versus> {
        let shared = self.shared(&[a, b], columns);
        let clip = |r: usize, c: usize, i: usize| self.runs[r].clips[c][i].unwrap();
        // Per set: errors and words of each clip, a's and b's.
        type Pair = [u32; 4];
        let sets: Vec<Vec<Pair>> = columns
            .iter()
            .zip(&shared)
            .map(|(&c, s)| {
                s.iter().map(|&i| (clip(a, c, i), clip(b, c, i))).map(|(a, b)| [a.errors, a.words, b.errors, b.words]).collect()
            })
            .filter(|s: &Vec<Pair>| s.iter().any(|x| x[1] > 0))
            .collect();
        const DRAWS: usize = 2000;
        if sets.is_empty() {
            return None;
        }
        let add = |t: Pair, x: &Pair| [t[0] + x[0], t[1] + x[1], t[2] + x[2], t[3] + x[3]];
        let rate = |[ea, wa, eb, wb]: Pair| {
            if wa == wb {
                return 100.0 * (ea as f32 - eb as f32) / wa.max(1) as f32;
            }
            100.0 * (ea as f32 / wa.max(1) as f32 - eb as f32 / wb.max(1) as f32)
        };
        let mean = |f: &mut dyn FnMut(&Vec<Pair>) -> f32| sets.iter().map(f).sum::<f32>() / sets.len() as f32;
        let diff = mean(&mut |s| rate(s.iter().fold([0; 4], add)));
        // A fixed seed: the same results always give the same answer.
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        let mut draws: Vec<f32> = (0..DRAWS)
            .map(|_| {
                mean(&mut |s| {
                    let mut t = [0; 4];
                    for _ in 0..s.len() {
                        t = add(t, &s[dice.below(s.len())]);
                    }
                    rate(t)
                })
            })
            .collect();
        draws.sort_by(f32::total_cmp);
        Some(Versus {
            diff,
            low: draws[DRAWS / 40],
            high: draws[DRAWS - 1 - DRAWS / 40],
            clips: sets.iter().map(Vec::len).sum(),
        })
    }

    /// The clips it did worst on: many words wrong, and a large part of what was said.
    pub fn worst(&self, library: &Library, run: usize, columns: &[usize], most: usize) -> Vec<Mistake> {
        let mut found: Vec<(f32, usize, usize)> = Vec::new();
        for &c in columns {
            for (i, clip) in self.runs[run].clips[c].iter().enumerate() {
                if let Some(clip) = clip.filter(|k| k.errors > 0 && k.words > 3) {
                    found.push(((clip.errors * clip.errors) as f32 / clip.words as f32, c, i));
                }
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        found
            .into_iter()
            .take(most)
            .filter_map(|(_, c, i)| {
                let column = &self.columns[c];
                let r = library.set(&column.set)?.refs.get(i)?;
                let take = library.run(&self.runs[run].id)?.take(&column.set, &r.file)?;
                let clip = self.runs[run].clips[c][i]?;
                let said = if column.clean { r.clean.as_deref().unwrap_or(&r.text) } else { &r.text };
                Some(Mistake {
                    set: column.set.clone(),
                    kind: column.title.clone(),
                    file: r.file.clone(),
                    secs: clip.secs,
                    errors: clip.errors,
                    words: clip.words,
                    marks: marks(Scorer::of(&column.set), said, &take.text),
                })
            })
            .collect()
    }

    /// Clips where one of these does much better than the other, the widest gap first.
    pub fn apart(&self, a: usize, b: usize, column: usize) -> Vec<usize> {
        let mut found: Vec<(u32, usize)> = self.runs[a].clips[column]
            .iter()
            .zip(&self.runs[b].clips[column])
            .enumerate()
            .filter_map(|(i, (x, y))| {
                let (x, y) = ((*x)?, (*y)?);
                ((3.0..=14.0).contains(&x.secs) && x.words >= 6 && x.errors != y.errors).then(|| (x.errors.abs_diff(y.errors), i))
            })
            .collect();
        found.sort_by_key(|&(gap, i)| (std::cmp::Reverse(gap), i));
        found.into_iter().map(|x| x.1).collect()
    }
}

/// (errors, words) of each clip, by set, as the mean of the sets' errors in every 100 words, with the
/// range it falls in 95 times in 100 when the clips are drawn again within each set.
pub(crate) fn redraw(sets: &[Vec<(i32, u32)>]) -> Option<(f32, f32, f32)> {
    const DRAWS: usize = 2000;
    if sets.is_empty() {
        return None;
    }
    let rate = |(e, w): (i32, u32)| 100.0 * e as f32 / w.max(1) as f32;
    let mean = |f: &mut dyn FnMut(&Vec<(i32, u32)>) -> f32| sets.iter().map(f).sum::<f32>() / sets.len() as f32;
    let middle = mean(&mut |s| rate(s.iter().fold((0, 0), |t, x| (t.0 + x.0, t.1 + x.1))));
    // A fixed seed: the same results always give the same answer.
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let mut draws: Vec<f32> = (0..DRAWS)
        .map(|_| {
            mean(&mut |s| {
                let mut t = (0, 0);
                for _ in 0..s.len() {
                    let x = s[dice.below(s.len())];
                    t = (t.0 + x.0, t.1 + x.1);
                }
                rate(t)
            })
        })
        .collect();
    draws.sort_by(f32::total_cmp);
    Some((middle, draws[DRAWS / 40], draws[DRAWS - 1 - DRAWS / 40]))
}

/// A transcript against what was said, word by word, with both words where one was swapped.
pub fn marks(scorer: Scorer, said: &str, heard: &str) -> Vec<Mark> {
    marks::mark(scorer, &scorer.words(said), heard)
        .into_iter()
        .map(|p| match p.mark {
            marks::Mark::Right => Mark::Kept(p.text),
            marks::Mark::Missed => Mark::Missed(p.text),
            marks::Mark::Wrong if p.said.is_empty() => Mark::Added(p.text),
            marks::Mark::Wrong => Mark::Wrong { said: p.said, heard: p.text },
        })
        .collect()
}

/// The computer, and anything unusual about how it ran.
fn place(meta: &Meta) -> String {
    let mut place = if meta.machine.is_empty() { "an unnamed computer".to_string() } else { meta.machine.clone() };
    if meta.threads != 4 {
        place += &format!(", {} threads", meta.threads);
    }
    if !["", "cpu"].contains(&meta.provider.as_str()) {
        place += &format!(", {}", meta.provider);
    }
    place
}

/// The model's size on disk. `Meta.mb` misses weights kept beside the graph unless they're called
/// `<graph>.onnx.data` or `encoder.weights`, so `encoder.int8.weights` went uncounted. A graph names
/// its weights file inside itself: look for those here, and add them if they aren't in the number yet.
pub fn size_mb(meta: &Meta) -> Option<f32> {
    let dir = Path::new(&meta.dir);
    let list = |ends: &[&str]| -> Vec<(String, PathBuf, u64)> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path(), e.metadata().ok()?.len())))
            .filter(|(n, ..)| !n.starts_with('.') && ends.iter().any(|e| n.ends_with(e)))
            .collect()
    };
    let mut graphs = list(&[".onnx", ".ort"]);
    if graphs.is_empty() {
        // The folder is gone or on another computer. A real model can be this small, but so
        // is one whose weights went uncounted: say nothing rather than something wrong.
        return (meta.mb >= 150.0).then_some(meta.mb);
    }
    let beside = list(&[".weights", ".data", "_data", ".bin"]);
    let all = beside.iter().map(|b| b.2).sum::<u64>() as f32 / 1e6;
    if beside.is_empty() || meta.mb >= all {
        return Some(meta.mb);
    }
    graphs.retain(|g| g.2 < 200_000_000);
    graphs.sort_by_key(|g| g.2);
    let graphs: Vec<Vec<u8>> = graphs.iter().filter_map(|g| fs::read(&g.1).ok()).collect();
    let named = |name: &str| graphs.iter().any(|g| find(g, name.as_bytes()));
    Some(meta.mb + beside.iter().filter(|b| named(&b.0)).map(|b| b.2).sum::<u64>() as f32 / 1e6)
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    let Some(&first) = needle.first() else { return false };
    let mut at = 0;
    while let Some(i) = hay[at..].iter().position(|&b| b == first) {
        if hay[at + i..].starts_with(needle) {
            return true;
        }
        at += i + 1;
    }
    false
}

/// Small, quick random numbers.
pub struct Dice(pub u64);

impl Dice {
    /// Different every time.
    pub fn new() -> Dice {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        let mut dice = Dice(now | 1);
        (0..8).for_each(|_| _ = dice.next());
        dice
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

impl Default for Dice {
    fn default() -> Self {
        Dice::new()
    }
}

// ---- the chart, laid out once for the window and for the saved page ----

pub struct Point {
    pub speed: f32,
    pub rate: f32,
    pub mb: Option<f32>,
    /// How wide its name is, drawn.
    pub name: f32,
    /// So far behind the rest that it sits on the bottom edge: see `off_scale`.
    pub off: bool,
}

#[derive(Clone, Debug)]
pub struct Dot {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    /// Its name's left edge and middle, None if there was no free room.
    pub name: Option<(f32, f32)>,
    /// Where a line from the dot to its name ends, when the name sits away from it.
    pub leader: Option<(f32, f32)>,
}

#[derive(Clone, Debug, Default)]
pub struct Plot {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    /// Position and number: speed along the bottom, words wrong up the side, fewest at the top.
    pub across: Vec<(f32, f32)>,
    pub up: Vec<(f32, f32)>,
    pub dots: Vec<Dot>,
}

/// Models so much worse than most that showing them to scale would squash the rest together.
pub fn off_scale(rates: &[f32]) -> Vec<bool> {
    let mut sorted = rates.to_vec();
    sorted.sort_by(f32::total_cmp);
    let middle = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
    rates.iter().map(|&r| rates.len() >= 5 && middle > 0.0 && r > middle * 2.0).collect()
}

/// What the chart calls a model: with its number too when it is off the scale.
pub fn named(title: &str, rate: f32, off: bool) -> String {
    if off { format!("{title}, off the chart at {rate:.0}") } else { title.to_string() }
}

/// Dot radius: area follows size.
pub fn radius(mb: Option<f32>) -> f32 {
    mb.map_or(5.0, |mb| (mb.max(0.0).sqrt() * 0.42).clamp(4.0, 24.0))
}

/// Round numbers covering a range, about `want` of them.
fn ticks(low: f32, high: f32, want: f32) -> Vec<f32> {
    let raw = (high - low).max(0.1) / want;
    let ten = 10f32.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * ten).find(|s| *s >= raw * 0.999).unwrap_or(raw);
    ((low / step).floor() as i32..=(high / step).ceil() as i32).map(|i| i as f32 * step).collect()
}

/// Lay the chart out in `w` by `h`, `row` being a name's height.
pub fn plot(points: &[Point], w: f32, h: f32, row: f32) -> Plot {
    let mut p = Plot { left: 46.0, top: 16.0, right: w - 20.0, bottom: h - 54.0, ..Default::default() };
    if points.is_empty() || p.right - p.left < 60.0 || p.bottom - p.top < 60.0 {
        return p;
    }
    let range = |f: fn(&Point) -> f32| {
        let v = || points.iter().filter(|p| !p.off).map(f);
        let (low, high) = (v().fold(f32::MAX, f32::min), v().fold(f32::MIN, f32::max));
        let air = ((high - low) * 0.09).max(high * 0.04).max(0.1);
        ((low - air).max(0.0), high + air)
    };
    let (x, y) = (range(|p| p.speed), range(|p| p.rate));
    let xs = ticks(x.0, x.1, ((w / 110.0).floor()).clamp(3.0, 7.0));
    let ys = ticks(y.0, y.1, 5.0);
    let span = |t: &[f32]| (t[0], t[t.len() - 1]);
    let ((x0, x1), (y0, y1)) = (span(&xs), span(&ys));
    let px = |v: f32| p.left + (v - x0) / (x1 - x0) * (p.right - p.left);
    let py = |v: f32| p.top + (v - y0) / (y1 - y0) * (p.bottom - p.top);
    p.across = xs.iter().map(|&v| (px(v), v)).collect();
    p.up = ys.iter().map(|&v| (py(v), v)).collect();
    let mut dots: Vec<Dot> =
        points.iter().map(|d| Dot { x: px(d.speed), y: if d.off { p.bottom } else { py(d.rate) }, r: radius(d.mb), name: None, leader: None }).collect();

    // Names go where they touch no dot, no other name and no leader, the nearest free place first;
    // the most crowded dots choose first.
    type Box4 = (f32, f32, f32, f32);
    let hits = |a: Box4, b: Box4| a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3;
    let mut taken: Vec<Box4> = Vec::new();
    let mut lines: Vec<((f32, f32), (f32, f32))> = Vec::new();
    let crowd = |i: usize| {
        dots.iter().map(|d| 1.0 / (20.0 + ((d.x - dots[i].x).powi(2) + (d.y - dots[i].y).powi(2)).sqrt())).sum::<f32>()
    };
    let mut order: Vec<usize> = (0..dots.len()).collect();
    order.sort_by(|&a, &b| crowd(b).total_cmp(&crowd(a)));
    let along = |a: (f32, f32), b: (f32, f32)| (0..=16).map(move |k| (a.0 + (b.0 - a.0) * k as f32 / 16.0, a.1 + (b.1 - a.1) * k as f32 / 16.0));
    for i in order {
        let (x, y, r, w) = (dots[i].x, dots[i].y, dots[i].r, points[i].name);
        'place: for out in [5.0, 14.0, 26.0, 40.0, 56.0, 74.0, 94.0f32] {
            for turn in [0.0, 180.0, -90.0, 90.0, -35.0, 35.0, -145.0, 145.0, -62.0, 62.0, -118.0, 118.0f32] {
                let (sin, cos) = turn.to_radians().sin_cos();
                let end = (x + cos * (r + out), y + sin * (r + out));
                // The name hangs off that point on the side away from the dot.
                let left = end.0 + if cos > 0.3 { 0.0 } else if cos < -0.3 { -w } else { -w / 2.0 };
                let mid = end.1 + if cos.abs() > 0.3 { 0.0 } else { sin.signum() * row / 2.0 };
                let area = (left - 3.0, mid - row / 2.0, left + w + 3.0, mid + row / 2.0);
                if area.0 < p.left + 2.0 || area.2 > w_max(p.right) || area.1 < p.top - 6.0 || area.3 > p.bottom - 2.0 {
                    continue;
                }
                let on_dot = dots.iter().any(|d| hits(area, (d.x - d.r - 2.0, d.y - d.r - 2.0, d.x + d.r + 2.0, d.y + d.r + 2.0)));
                let inside = |q: (f32, f32), b: &Box4| q.0 > b.0 && q.0 < b.2 && q.1 > b.1 && q.1 < b.3;
                let on_line = lines.iter().any(|&(a, b)| along(a, b).any(|q| inside(q, &area)));
                if on_dot || on_line || taken.iter().any(|t| hits(area, *t)) {
                    continue;
                }
                let far = out > 6.0;
                let from = (x + cos * r, y + sin * r);
                if far {
                    let blocked = along(from, end).any(|q| {
                        taken.iter().any(|t| inside(q, t))
                            || dots.iter().enumerate().any(|(j, d)| j != i && (q.0 - d.x).hypot(q.1 - d.y) < d.r + 2.0)
                    });
                    if blocked {
                        continue;
                    }
                    lines.push((from, end));
                }
                taken.push(area);
                dots[i].name = Some((left, mid));
                dots[i].leader = far.then_some(end);
                break 'place;
            }
        }
    }
    p.dots = dots;
    p
}

/// Names may run a little past the last gridline.
fn w_max(right: f32) -> f32 {
    right + 18.0
}

// ---- the blind test ----

/// A clip with two takes, shown as A and B.
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    pub a: usize,
    pub b: usize,
    pub set: usize,
    pub clip: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    A,
    B,
    Same,
}

/// One answer, a line of blind.jsonl. `a` and `b` are model ids, as they stood on screen.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Vote {
    pub at: u64,
    pub set: String,
    pub file: String,
    pub a: String,
    pub b: String,
    pub pick: Pick,
}

/// Do these say something different: two words or more, leaving out "um", spacing and how
/// numbers are written.
pub fn differ(a: &str, b: &str) -> bool {
    let plain = |t: &str| normalise_meant(t).join(" ");
    let (mut changed, mut left, mut right) = (0, Vec::new(), Vec::new());
    // Judge each run of changed words as one: "some one" for "someone" is no change.
    let mut close = |left: &mut Vec<String>, right: &mut Vec<String>| {
        let number = left.iter().chain(right.iter()).any(|w| w.chars().any(|c| c.is_ascii_digit()));
        if !number && left.concat() != right.concat() {
            changed += left.len().max(right.len());
        }
        left.clear();
        right.clear();
    };
    for m in marks(Scorer::Own, &plain(a), &plain(b)) {
        match m {
            Mark::Kept(_) => close(&mut left, &mut right),
            Mark::Wrong { said, heard } => {
                left.push(said);
                right.push(heard);
            }
            Mark::Missed(w) => left.push(w),
            Mark::Added(w) => right.push(w),
        }
    }
    close(&mut left, &mut right);
    changed >= 2
}

/// A clip the person hasn't judged for this pair, where the two really differ. `None` for a side
/// means any model. Which one is A is a coin toss every time.
pub fn deal(library: &Library, pair: (Option<usize>, Option<usize>), votes: &[Vote], dice: &mut Dice) -> Option<Trial> {
    if library.runs.len() < 2 || (pair.0.is_some() && pair.0 == pair.1) {
        return None;
    }
    let mut clips: Vec<(usize, usize)> =
        library.sets.iter().enumerate().flat_map(|(s, set)| (0..set.refs.len()).map(move |i| (s, i))).collect();
    clips.retain(|&(s, i)| crate::fetch::fit_to_show(&library.sets[s].refs[i].text));
    for i in (1..clips.len()).rev() {
        clips.swap(i, dice.below(i + 1));
    }
    for (set, clip) in clips {
        let (a, b) = loop {
            let mut side = |s: Option<usize>| s.unwrap_or_else(|| dice.below(library.runs.len()));
            let two = (side(pair.0), side(pair.1));
            if two.0 != two.1 {
                break if dice.below(2) == 0 { two } else { (two.1, two.0) };
            }
        };
        let (name, file) = (&library.sets[set].name, &library.sets[set].refs[clip].file);
        let (x, y) = (&library.runs[a], &library.runs[b]);
        let (Some(p), Some(q)) = (x.take(name, file), y.take(name, file)) else { continue };
        let done = votes.iter().any(|v| {
            v.set == *name && v.file == *file && ((v.a == x.id && v.b == y.id) || (v.a == y.id && v.b == x.id))
        });
        if !done && (2.0..=25.0).contains(&p.secs) && differ(&p.text, &q.text) {
            return Some(Trial { a, b, set, clip });
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lean {
    First,
    Second,
    /// Plenty of answers, and no favourite in them.
    Neither,
    NotYet,
}

/// Answers for one pair: picked the first, picked the second, the same.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub first: u32,
    pub second: u32,
    pub same: u32,
}

impl Tally {
    pub fn of(votes: &[Vote], first: &str, second: &str) -> Tally {
        let mut t = Tally::default();
        for v in votes {
            let swapped = v.a == second && v.b == first;
            if !swapped && !(v.a == first && v.b == second) {
                continue;
            }
            match (v.pick, swapped) {
                (Pick::Same, _) => t.same += 1,
                (Pick::A, false) | (Pick::B, true) => t.first += 1,
                _ => t.second += 1,
            }
        }
        t
    }

    pub fn count(&self) -> u32 {
        self.first + self.second + self.same
    }

    /// A favourite only when a fair coin would land this lopsided less than one time in 20.
    pub fn lean(&self) -> Lean {
        let (n, top) = (self.first + self.second, self.first.max(self.second));
        if self.count() < 10 {
            return Lean::NotYet;
        }
        let mut chance = 0.0f64;
        for k in top..=n {
            chance += (0..k).fold(0.5f64.powi(n as i32), |c, i| c * (n - i) as f64 / (i + 1) as f64);
        }
        match chance * 2.0 < 0.05 {
            true if self.first > self.second => Lean::First,
            true => Lean::Second,
            false if self.count() < 30 => Lean::NotYet,
            false => Lean::Neither,
        }
    }
}

/// How often each model was picked, of how often it was shown, most picked first.
pub fn picked(votes: &[Vote]) -> Vec<(String, u32, u32)> {
    let mut seen: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    for v in votes {
        for (id, won) in [(&v.a, v.pick == Pick::A), (&v.b, v.pick == Pick::B)] {
            let s = seen.entry(id).or_default();
            s.0 += won as u32;
            s.1 += 1;
        }
    }
    let mut list: Vec<_> = seen.into_iter().map(|(id, (won, of))| (id.to_string(), won, of)).collect();
    list.sort_by(|a, b| (b.1 * a.2).cmp(&(a.1 * b.2)).then(b.2.cmp(&a.2)));
    list
}

pub fn votes(root: &Path) -> Vec<Vote> {
    let lines = fs::read_to_string(root.join("blind.jsonl")).unwrap_or_default();
    lines.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Answers go with the clips they're about: those on the examples stay in the examples' folder.
pub fn vote(root: &Path, vote: &Vote) -> Result<(), String> {
    use std::io::Write;
    let line = serde_json::to_string(vote).map_err(|e| e.to_string())? + "\n";
    let file = fs::OpenOptions::new().create(true).append(true).open(root.join("blind.jsonl"));
    file.and_then(|mut f| f.write_all(line.as_bytes())).map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fetch::Ref;
    use crate::store::Set;
    use crate::Take;

    pub fn meta(machine: &str) -> Meta {
        serde_json::from_str(&format!(
            r#"{{"name":"m","dir":"/nowhere/at/all","mb":600,"load_secs":1,"pad":0,"threads":4,"machine":"{machine}"}}"#
        ))
        .unwrap()
    }

    /// Letters stand for words in these tests; loose letters would be joined up by the scorer.
    fn spell(text: &str) -> String {
        const WORDS: [&str; 26] = [
            "lamp", "river", "stone", "cloud", "horse", "table", "glass", "music", "paper", "garden", "window", "bread", "silver",
            "forest", "candle", "bridge", "carpet", "island", "pencil", "orange", "button", "rocket", "saddle", "violin", "walnut", "zebra",
        ];
        let word = |w: &str| match w.as_bytes() {
            [c @ b'a'..=b'z'] => WORDS[(c - b'a') as usize].to_string(),
            _ => w.to_string(),
        };
        text.split(' ').map(word).collect::<Vec<_>>().join(" ")
    }

    /// Sets of (said, cleaned up) and models of (id, machine, per set the texts heard).
    pub fn library(sets: &[(&str, &[&str])], runs: &[(&str, &str, &[&[&str]])]) -> Library {
        let refs = |t: &&str, i: usize, clean: bool| Ref { file: format!("{i}.wav"), text: spell(t), clean: clean.then(|| spell("x y z w")) };
        Library {
            root: "/nowhere".into(),
            examples: false,
            languages: Vec::new(),
            sets: sets
                .iter()
                .map(|(name, said)| Set {
                    name: name.to_string(),
                    title: name.to_string(),
                    dir: "/nowhere".into(),
                    refs: said.iter().enumerate().map(|(i, t)| refs(t, i, *name == "disfluency")).collect(),
                })
                .collect(),
            runs: runs
                .iter()
                .map(|(id, machine, heard)| Run {
                    id: id.to_string(),
                    title: id.to_string(),
                    meta: meta(machine),
                    languages: None,
                    takes: sets
                        .iter()
                        .zip(*heard)
                        .map(|((name, _), texts)| {
                            let take = |(i, t): (usize, &&str)| Take { file: format!("{i}.wav"), text: spell(t), secs: 4.0, took: 0.5, words: None };
                            (name.to_string(), texts.iter().enumerate().map(take).collect())
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn averages_the_boards_sets_and_leaves_disfluency_out() {
        let lib = library(
            &[("ami", &["a b c d"]), ("voxpopuli", &["a b c d e f g h i j"]), ("disfluency", &["um x y z"])],
            &[("one", "here", &[&["a b c x"], &["a b c d e f g h i j"], &["nothing right at all"]])],
        );
        let s = Scores::new(&lib);
        assert_eq!(s.board(), [0, 1]);
        assert_eq!(s.columns.iter().filter(|c| c.set == "disfluency").count(), 2);
        let v = s.view(&s.board());
        assert_eq!(v.models[0].rate, 12.5);
        assert!((v.models[0].pooled - 100.0 / 14.0).abs() < 1e-4);
        assert_eq!(v.models[0].speed, 8.0);
        assert_eq!(v.clips, 2);
    }

    #[test]
    fn other_languages_never_touch_the_english_average() {
        let mut lib = library(
            &[("ami", &["a b c d"]), ("fleurs-de", &["e f g h"])],
            &[("one", "x", &[&["a b c x"], &["all of it wrong"]]), ("two", "x", &[&["a b c d"]])],
        );
        lib.languages = lib.sets.split_off(1);
        let english = Scores::new(&lib);
        assert_eq!(english.columns.iter().map(|c| c.set.as_str()).collect::<Vec<_>>(), ["ami"]);
        assert_eq!(english.view(&english.board()).models.iter().map(|m| m.rate).collect::<Vec<_>>(), [0.0, 25.0]);
        let others = Scores::languages(&lib);
        assert!(others.board().is_empty());
        let german = others.view(&[0]);
        assert_eq!((german.models.len(), german.models[0].rate, german.left_out.len()), (1, 100.0, 0));
        // Nor are they in the blind test.
        assert!((0..50).all(|i| deal(&lib, (None, None), &[], &mut Dice(i + 1)).is_none_or(|t| t.set == 0)));
    }

    #[test]
    fn a_word_joined_up_counts_once_on_each_side() {
        let mut lib = library(&[("fleurs-de", &["die haupt stadt ist"])], &[("one", "x", &[&["die hauptstadt ist"]]), ("two", "x", &[&["die haupt stadt war"]])]);
        lib.languages = std::mem::take(&mut lib.sets);
        let s = Scores::languages(&lib);
        assert_eq!((s.runs[0].clips[0][0].unwrap().words, s.runs[1].clips[0][0].unwrap().words), (3, 4));
        assert_eq!(s.versus(0, 1, &[0]).unwrap().diff, -25.0);
    }

    #[test]
    fn my_voice_stays_out_of_the_average() {
        let lib = library(&[("ami", &["a b"]), (MY_VOICE, &["c d"])], &[("one", "x", &[&["a b"], &["all wrong"]])]);
        let s = Scores::new(&lib);
        assert_eq!(s.board(), [0]);
        assert_eq!(s.view(&s.board()).models[0].rate, 0.0);
        // Still there to look at on its own.
        assert_eq!(s.view(&[1]).models[0].rate, 100.0);
    }

    #[test]
    fn compares_only_clips_everyone_has() {
        let lib = library(
            &[("ami", &["a b", "c d", "e f", "g h"])],
            &[("one", "x", &[&["a b", "c d", "wrong wrong"]]), ("two", "x", &[&["a b", "c x"]]), ("three", "x", &[&["q"]])],
        );
        let s = Scores::new(&lib);
        let v = s.view(&[0]);
        // Three has one clip of the three the fullest has, so it doesn't drag the rest down.
        assert_eq!(v.left_out, [(2, 1)]);
        assert_eq!((v.clips, v.of), (2, 4));
        assert_eq!(v.models.iter().map(|m| (m.run, m.rate)).collect::<Vec<_>>(), [(0, 0.0), (1, 25.0)]);
    }

    #[test]
    fn a_finished_model_is_not_cut_short_by_an_unfinished_one() {
        let lib = library(
            &[("ami", &["a b", "c d", "e f"])],
            &[("one", "x", &[&["a b", "c d", "e f"]]), ("two", "x", &[&["a b", "c d"]])],
        );
        let v = Scores::new(&lib).view(&[0]);
        assert_eq!((v.clips, v.models.len(), v.left_out.len()), (3, 1, 1));
    }

    #[test]
    fn calls_a_clear_win_and_a_close_one() {
        let said = vec!["a b c d e"; 60];
        let good = vec!["a b c d e"; 60];
        let bad: Vec<&str> = (0..60).map(|i| if i % 2 == 0 { "a b c x y" } else { "a b c d e" }).collect();
        // Wrong on as many clips as the last, but different ones.
        let other: Vec<&str> = (0..60).map(|i| if i % 2 == 1 { "a b c x y" } else { "a b c d e" }).collect();
        let lib = library(&[("ami", &said)], &[("good", "x", &[&good]), ("bad", "x", &[&bad]), ("other", "x", &[&other])]);
        let s = Scores::new(&lib);
        let v = s.versus(0, 1, &[0]).unwrap();
        assert_eq!((v.call(), v.diff), (Call::Better, -20.0));
        assert!(v.low < -20.0 && v.high > -20.0);
        assert_eq!(s.versus(1, 0, &[0]).unwrap().call(), Call::Worse);
        assert_eq!(s.versus(1, 2, &[0]).unwrap().call(), Call::TooClose);
        assert_eq!(s.versus(0, 0, &[0]).unwrap().call(), Call::TooClose);
    }

    #[test]
    fn machines_stay_apart() {
        let mut m = meta("desk");
        assert_eq!(place(&m), "desk");
        m.provider = "cuda".into();
        assert_ne!(place(&m), place(&meta("desk")));
    }

    #[test]
    fn marks_both_words_of_a_swap() {
        let m = marks(Scorer::Own, "The cat sat down.", "the hat sat right down");
        let w = |s: &str| s.to_string();
        assert_eq!(
            m,
            [
                Mark::Kept(w("the")),
                Mark::Wrong { said: w("cat"), heard: w("hat") },
                Mark::Kept(w("sat")),
                Mark::Added(w("right")),
                Mark::Kept(w("down"))
            ]
        );
        assert_eq!(marks(Scorer::Own, "a b", "b"), [Mark::Missed(w("a")), Mark::Kept(w("b"))]);
    }

    #[test]
    fn counts_weights_kept_beside_the_graph() {
        let dir = std::env::temp_dir().join(format!("heyra-bench-size-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("encoder.int8.onnx"), b"...location\x12\x14encoder.int8.weights...").unwrap();
        fs::write(dir.join("encoder.int8.weights"), vec![0u8; 2_000_000]).unwrap();
        fs::write(dir.join("unused.weights"), vec![0u8; 9_000_000]).unwrap();
        let mut m = meta("x");
        (m.dir, m.mb) = (dir.display().to_string(), 1.0);
        assert_eq!(size_mb(&m), Some(3.0));
        // Counted already.
        m.mb = 12.0;
        assert_eq!(size_mb(&m), Some(12.0));
        fs::remove_dir_all(&dir).unwrap();
        // Gone: a big number stands, a small one can't be trusted.
        assert_eq!(size_mb(&m), None);
        m.mb = 661.0;
        assert_eq!(size_mb(&m), Some(661.0));
    }

    #[test]
    fn names_never_touch() {
        let at = [(20.2, 6.9), (27.4, 6.8), (27.1, 6.9), (19.7, 6.1), (19.7, 6.2), (20.6, 6.1), (17.0, 6.9), (18.1, 7.1), (6.5, 9.0), (4.3, 6.0), (4.3, 6.4)];
        for (w, h) in [(760.0, 440.0), (1000.0, 460.0)] {
            let points: Vec<Point> = at.iter().map(|&(speed, rate)| Point { speed, rate, mb: Some(660.0), name: 130.0, off: false }).collect();
            let p = plot(&points, w, h, 18.0);
            let named: Vec<(f32, f32)> = p.dots.iter().filter_map(|d| d.name).collect();
            assert_eq!(named.len(), at.len());
            for (i, a) in named.iter().enumerate() {
                for b in &named[i + 1..] {
                    assert!((a.0 - b.0).abs() >= 130.0 || (a.1 - b.1).abs() >= 18.0, "{a:?} {b:?}");
                }
                for d in &p.dots {
                    assert!(a.0 > d.x + d.r || a.0 + 130.0 < d.x - d.r || (a.1 - d.y).abs() > d.r + 9.0);
                }
            }
            // Fewer mistakes is higher, faster is further right.
            assert_eq!(off_scale(&[6.0, 7.0, 8.0, 9.0, 23.0]), [false, false, false, false, true]);
            assert!(p.dots[9].y < p.dots[8].y && p.dots[1].x > p.dots[0].x);
        }
    }

    #[test]
    fn deals_only_real_differences_and_not_twice() {
        assert!(!differ("um, some one came at 20", "someone came at twenty"));
        assert!(!differ("the cat sat", "the hat sat"));
        assert!(differ("the cat sat here", "the hat spat here"));
        let lib = library(
            &[("ami", &["the cat sat here", "same for both"])],
            &[("one", "x", &[&["the cat sat here", "same for both"]]), ("two", "x", &[&["the hat spat here", "same for both"]])],
        );
        let mut dice = Dice(7);
        let (mut first, mut votes) = (0, Vec::new());
        for _ in 0..400 {
            let t = deal(&lib, (Some(0), Some(1)), &votes, &mut dice).unwrap();
            assert_eq!(t.clip, 0);
            first += (t.a == 0) as u32;
        }
        assert!((150..250).contains(&first), "A is one model {first} of 400 times");
        votes.push(Vote { at: 0, set: "ami".into(), file: "0.wav".into(), a: "two".into(), b: "one".into(), pick: Pick::A });
        assert_eq!(deal(&lib, (None, None), &votes, &mut dice), None);
        assert_eq!(deal(&lib, (Some(1), Some(1)), &[], &mut dice), None);
    }

    #[test]
    fn a_tally_waits_until_it_means_something() {
        let v = |a: &str, b: &str, pick| Vote { at: 0, set: String::new(), file: String::new(), a: a.into(), b: b.into(), pick };
        let votes = [v("x", "y", Pick::A), v("y", "x", Pick::B), v("y", "x", Pick::A), v("x", "y", Pick::Same), v("x", "z", Pick::A)];
        let t = Tally::of(&votes, "x", "y");
        assert_eq!(t, Tally { first: 2, second: 1, same: 1 });
        assert_eq!(t.lean(), Lean::NotYet);
        assert_eq!(Tally { first: 9, second: 1, same: 0 }.lean(), Lean::First);
        assert_eq!(Tally { first: 2, second: 8, same: 0 }.lean(), Lean::NotYet);
        assert_eq!(Tally { first: 2, second: 14, same: 3 }.lean(), Lean::Second);
        assert_eq!(Tally { first: 20, second: 18, same: 3 }.lean(), Lean::Neither);
        assert_eq!(Tally { first: 0, second: 0, same: 40 }.lean(), Lean::Neither);
        assert_eq!(picked(&votes)[0], ("x".into(), 3, 5));
    }
}
