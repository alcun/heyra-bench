//! The same speech with more and more noise behind it, and how each model holds up.
//!
//! The method, version 1. Change anything that changes the audio or the clips and `VERSION` goes
//! up, so old results are set aside rather than compared.
//!
//! Clips: from each of the leaderboard's seven kinds of speech, those 4 to 10 seconds long with 8
//! words or more, in the order they were fetched, and 8 of them evenly spaced: 56 clips. No model
//! has a say in it.
//!
//! Sound: everything is brought to 16 kHz, what every model here listens at, so noise a model would
//! never hear isn't counted. How loud the speech is comes from ITU-T P.56 method B, which leaves out
//! the silences. How loud the noise is, is its plain RMS over the clip, unweighted. The speech stays
//! as recorded and the noise is set against it; a mix that would clip is turned down whole.
//! "Clean" is the recording as it is, with whatever noise it already had.
//!
//! Noise: café is twelve voices, two from each of the other six kinds of speech, each at the same
//! loudness. The data doesn't name its speakers, but the kinds are separate collections and the
//! clip's own is never used. Rumble is brown noise (6 dB down per octave above 100 Hz, little below
//! 30 Hz) and hiss is white. A clip's noise is the same at every level, only louder, and seeded by
//! the clip, so every model hears the same samples.
//!
//! Nobody talking: 24 pieces of rumble and hiss, 10 seconds each, half as loud as speech and half
//! barely there. Any word is an invented one. Café is left out: those are real words.
//!
//! Scores: as the leaderboard counts, a rate for each kind of speech and the mean of the seven. The
//! range comes from drawing the clips again 2000 times within each kind; two models are compared on
//! the same draws.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::compare::{self, Dice, Versus};
use crate::job::Event;
use crate::marks::Scorer;
use crate::store::Library;
use crate::{JSON, MY_VOICE, Meta, Opts, Take, custom, die, fetch, models, store, tell};

pub const VERSION: u32 = 1;
pub const RATE: u32 = 16_000;
/// How far the voice is above the noise, in dB, quietest noise first.
pub const LEVELS: [i32; 5] = [20, 10, 5, 0, -5];
pub const KINDS: [Kind; 3] = [Kind::Cafe, Kind::Rumble, Kind::Hiss];
/// Named here, so that adding sets to the bench doesn't change the method.
const SETS: [&str; 7] = ["librispeech-clean", "librispeech-other", "ami", "earnings22", "gigaspeech", "spgispeech", "voxpopuli"];
/// Clips from each kind of speech.
pub const PER_SET: usize = 8;
/// The loudness speech is usually held to in listening tests, in dB below full scale.
const SPEECH_DB: f32 = -26.0;
const FAINT_DB: f32 = -56.0;
const ALONE_SECS: usize = 10;
const ALONE_EACH: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Cafe,
    Rumble,
    Hiss,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Cafe => "Café",
            Kind::Rumble => "Rumble",
            Kind::Hiss => "Hiss",
        }
    }

    /// What it's made of, said straight.
    pub fn about(self) -> &'static str {
        match self {
            Kind::Cafe => "Twelve other voices at once, from the test clips",
            Kind::Rumble => "A low, steady rumble, made by the app",
            Kind::Hiss => "Plain hiss, made by the app",
        }
    }
}

/// One thing a model is given.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Test {
    Clean,
    /// With the voice this many dB above the noise.
    In(Kind, i32),
    /// Noise and nobody talking, at a speaking loudness or barely there.
    Alone(Kind, bool),
}

/// Every test over the clips, in the order they run.
fn tests() -> Vec<Test> {
    let noisy = KINDS.iter().flat_map(|&k| LEVELS.iter().map(move |&l| Test::In(k, l)));
    std::iter::once(Test::Clean).chain(noisy).collect()
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub set: String,
    pub title: String,
    pub file: String,
    pub path: PathBuf,
    pub text: String,
    pub secs: f32,
}

/// The clips, and the voices the café is made from.
pub struct Plan {
    pub clips: Vec<Clip>,
    voices: Vec<(String, Vec<PathBuf>)>,
    /// Stands for exactly these recordings and transcripts: results compare only where it's the same.
    pub print: String,
}

impl Plan {
    pub fn new(data: &Path) -> Result<Plan, String> {
        let (mut clips, mut voices, mut hash) = (Vec::new(), Vec::new(), Sha256::new());
        for set in SETS.iter().filter_map(|n| fetch::SETS.iter().find(|s| s.name == *n)) {
            let dir = data.join(set.name);
            let refs = fetch::load_refs(&dir);
            if refs.is_empty() {
                return Err("The noise test uses the public test clips, all seven kinds of speech, and they aren't all here yet.".into());
            }
            let mut fit = Vec::new();
            for r in &refs {
                let path = dir.join(&r.file);
                let bytes = fs::metadata(&path).map_err(|e| format!("Couldn't read {}: {e}.", path.display()))?.len();
                hash.update(format!("{}\t{}\t{bytes}\t{}\n", set.name, r.file, r.text));
                let secs = secs_of(&path)?;
                if (4.0..=10.0).contains(&secs) && Scorer::Board.words(&r.text).len() >= 8 {
                    let title = set.title.to_string();
                    fit.push(Clip { set: set.name.into(), title, file: r.file.clone(), path, text: r.text.clone(), secs });
                }
            }
            if fit.len() < PER_SET {
                return Err(format!("There aren't enough test clips of {} here for the noise test.", set.title.to_lowercase()));
            }
            clips.extend((0..PER_SET).map(|i| fit[(2 * i + 1) * fit.len() / (2 * PER_SET)].clone()));
            voices.push((set.name.to_string(), refs.iter().map(|r| dir.join(&r.file)).collect()));
        }
        let print = hash.finalize().iter().take(5).map(|b| format!("{b:02x}")).collect();
        Ok(Plan { clips, voices, print })
    }

    /// Everything a model is given: each test over the clips, then noise with nobody talking.
    fn items(&self) -> Vec<(Test, usize)> {
        let spoken = tests().into_iter().flat_map(|t| (0..self.clips.len()).map(move |c| (t, c)));
        let alone = [Kind::Rumble, Kind::Hiss].into_iter().flat_map(|k| [false, true].map(|faint| Test::Alone(k, faint)));
        spoken.chain(alone.flat_map(|t| (0..ALONE_EACH).map(move |n| (t, n)))).collect()
    }

    /// Seconds of audio one model gets through.
    pub fn secs(&self) -> f32 {
        let once: f32 = self.clips.iter().map(|c| c.secs).sum();
        once * tests().len() as f32 + (4 * ALONE_EACH * ALONE_SECS) as f32
    }

    /// The clip and its noise, ready to put together at any level.
    pub fn mix(&self, clip: usize, kind: Kind) -> Result<Mix, String> {
        let speech = self.speech(clip)?;
        let c = &self.clips[clip];
        let mut dice = Dice(seed(&format!("{}/{}/{kind:?}", c.set, c.file)));
        let mut noise = match kind {
            Kind::Cafe => self.babble(&c.set, speech.len(), &mut dice)?,
            _ => made(kind, speech.len(), &mut dice),
        };
        set_rms(&mut noise, active_level(&speech, RATE));
        Ok(Mix { speech, noise })
    }

    fn speech(&self, clip: usize) -> Result<Vec<f32>, String> {
        let (samples, rate) = crate::read_audio(&self.clips[clip].path)?;
        Ok(to_rate(samples, rate))
    }

    /// Two voices from every kind of speech but this one, half its clips apart. When a voice's clip
    /// runs out the next follows on.
    fn babble(&self, not: &str, len: usize, dice: &mut Dice) -> Result<Vec<f32>, String> {
        let mut out = vec![0.0f32; len];
        for (_, files) in self.voices.iter().filter(|(set, _)| set != not) {
            let first = dice.below(files.len());
            for start in [first, first + files.len() / 2] {
                let (mut voice, mut next) = (Vec::new(), start);
                let mut skip = None;
                while voice.len() < len + skip.unwrap_or(0) {
                    let (samples, rate) = crate::read_audio(&files[next % files.len()])?;
                    let samples = to_rate(samples, rate);
                    // Start part way in, so they don't all draw breath together.
                    skip.get_or_insert_with(|| dice.below(samples.len() / 2));
                    let level = active_level(&samples, RATE);
                    voice.extend(samples.iter().map(|x| x / level.max(1e-6)));
                    next += 1;
                }
                let skip = skip.unwrap_or(0);
                out.iter_mut().zip(&voice[skip..]).for_each(|(o, v)| *o += v);
            }
        }
        Ok(out)
    }

    /// The samples a model is given.
    fn samples(&self, test: Test, n: usize) -> Result<Vec<f32>, String> {
        match test {
            Test::Clean => self.speech(n),
            Test::In(kind, level) => Ok(self.mix(n, kind)?.at(level as f32)),
            Test::Alone(kind, faint) => {
                let mut dice = Dice(seed(&format!("alone/{kind:?}/{faint}/{n}")));
                let mut noise = made(kind, ALONE_SECS * RATE as usize, &mut dice);
                set_rms(&mut noise, 10f32.powf(if faint { FAINT_DB } else { SPEECH_DB } / 20.0));
                Ok(noise)
            }
        }
    }
}

/// Speech and its noise at the same loudness, both at `RATE`.
pub struct Mix {
    pub speech: Vec<f32>,
    pub noise: Vec<f32>,
}

/// What to turn the noise by to put the voice `db` above it.
pub fn gain(db: f32) -> f32 {
    10f32.powf(-db / 20.0)
}

const FULL: f32 = 0.999;

impl Mix {
    pub fn at(&self, db: f32) -> Vec<f32> {
        let g = gain(db);
        let mut out: Vec<f32> = self.speech.iter().zip(&self.noise).map(|(s, n)| s + n * g).collect();
        let top = peak(&out);
        if top > FULL {
            out.iter_mut().for_each(|x| *x *= FULL / top);
        }
        out
    }

    /// One volume for listening, the same however loud the noise, that never clips. Being no louder
    /// than full scale at both ends is enough: in between, no sample is louder than at its louder end.
    pub fn volume(&self) -> f32 {
        let g = gain(LEVELS[LEVELS.len() - 1] as f32);
        let top = self.speech.iter().zip(&self.noise).fold(1e-6f32, |m, (s, n)| m.max(s.abs()).max((s + n * g).abs()));
        let usual = 10f32.powf(SPEECH_DB / 20.0) / active_level(&self.speech, RATE).max(1e-6);
        usual.min(0.97 / top)
    }
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |m, x| m.max(x.abs()))
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|&x| x as f64 * x as f64).sum::<f64>() / samples.len().max(1) as f64).sqrt() as f32
}

fn set_rms(samples: &mut [f32], to: f32) {
    let g = to / rms(samples).max(1e-9);
    samples.iter_mut().for_each(|x| *x *= g);
}

fn seed(of: &str) -> u64 {
    let hash = Sha256::digest(format!("heyra-bench noise {VERSION}/{of}"));
    u64::from_le_bytes(hash[..8].try_into().unwrap()) | 1
}

/// Rumble or hiss. Bell-shaped samples from sums alone, which come out the same on any computer.
fn made(kind: Kind, len: usize, dice: &mut Dice) -> Vec<f32> {
    let mut white = || (0..12).map(|_| dice.below(1 << 24) as f64 / (1 << 24) as f64).sum::<f64>() - 6.0;
    if kind != Kind::Rumble {
        return (0..len).map(|_| white() as f32).collect();
    }
    // One-pole filters: down above 100 Hz, and little below 30 Hz.
    let (fall, slow) = (2.0 * std::f64::consts::PI * 100.0 / RATE as f64, 2.0 * std::f64::consts::PI * 30.0 / RATE as f64);
    let (mut low, mut drift) = (0.0, 0.0);
    let mut next = || {
        low += fall * (white() - low);
        drift += slow * (low - drift);
        (low - drift) as f32
    };
    // Let the filters settle first.
    (0..RATE / 4).for_each(|_| _ = next());
    (0..len).map(|_| next()).collect()
}

/// How loud the speech is while someone is speaking, as an RMS: ITU-T P.56 method B.
pub fn active_level(samples: &[f32], rate: u32) -> f32 {
    const STEPS: usize = 15;
    const MARGIN_DB: f64 = 15.9;
    let ease = (-1.0 / (rate as f64 * 0.03)).exp();
    let hang = (rate as f64 * 0.2).ceil() as usize;
    let step = |j: usize| 0.5f64.powi((STEPS - j) as i32);
    let (mut p, mut q, mut energy) = (0.0f64, 0.0f64, 0.0f64);
    let (mut active, mut quiet) = ([0usize; STEPS], [hang; STEPS]);
    for &x in samples {
        let x = x as f64;
        energy += x * x;
        p = ease * p + (1.0 - ease) * x.abs();
        q = ease * q + (1.0 - ease) * p;
        for j in 0..STEPS {
            if q >= step(j) {
                quiet[j] = 0;
            } else if quiet[j] < hang {
                quiet[j] += 1;
            } else {
                break;
            }
            active[j] += 1;
        }
    }
    // The level counted over the time above each threshold; the right threshold sits 15.9 dB below it.
    let level = |j: usize| 10.0 * (energy / active[j] as f64).log10();
    let over = |j: usize| level(j) - 20.0 * step(j).log10() - MARGIN_DB;
    for j in 0..STEPS {
        if active[j] == 0 {
            break;
        }
        if over(j) <= 0.0 {
            let db = if j == 0 {
                level(0)
            } else {
                let (a, b) = (over(j - 1), over(j));
                level(j - 1) + (level(j) - level(j - 1)) * a / (a - b)
            };
            return 10f64.powf(db / 20.0) as f32;
        }
    }
    rms(samples)
}

/// To `RATE`, through a windowed sinc 32 zero crossings wide each side.
fn to_rate(samples: Vec<f32>, rate: u32) -> Vec<f32> {
    if rate == RATE || rate == 0 {
        return samples;
    }
    let (mut a, mut b) = (RATE, rate);
    while b > 0 {
        (a, b) = (b, a % b);
    }
    let (up, down) = ((RATE / a) as usize, (rate / a) as usize);
    // Just under half the lower rate, in cycles a sample.
    let cut = 0.475 * (up as f64 / down as f64).min(1.0);
    let half = (32.0 / (2.0 * cut)).ceil() as isize;
    let shapes: Vec<Vec<f32>> = (0..up)
        .map(|phase| {
            let taps: Vec<f64> = (-half..=half)
                .map(|k| {
                    let t = k as f64 - phase as f64 / up as f64;
                    let x = 2.0 * std::f64::consts::PI * cut * t;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    let window = 0.5 + 0.5 * (std::f64::consts::PI * (t / (half as f64 + 1.0)).clamp(-1.0, 1.0)).cos();
                    sinc * window
                })
                .collect();
            let sum: f64 = taps.iter().sum();
            taps.iter().map(|t| (t / sum) as f32).collect()
        })
        .collect();
    (0..samples.len() * up / down)
        .map(|i| {
            let (at, phase) = ((i * down / up) as isize, i * down % up);
            let first = at - half;
            shapes[phase].iter().enumerate().map(|(k, t)| t * samples.get((first + k as isize) as usize).copied().unwrap_or(0.0)).sum()
        })
        .collect()
}

/// A recording's length without reading all of it.
fn secs_of(path: &Path) -> Result<f32, String> {
    let bad = |e: String| format!("Couldn't read {}: {e}.", path.display());
    let mut start = [0u8; 4];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut start)).map_err(|e| bad(e.to_string()))?;
    if &start == b"fLaC" {
        let info = claxon::FlacReader::open(path).map_err(|e| bad(e.to_string()))?.streaminfo();
        if let Some(n) = info.samples {
            return Ok(n as f32 / info.sample_rate as f32);
        }
        return crate::read_audio(path).map(|(s, r)| s.len() as f32 / r as f32);
    }
    let file = fs::File::open(path).map_err(|e| bad(e.to_string()))?;
    let wav = hound::WavReader::new(BufReader::new(file)).map_err(|e| bad(e.to_string()))?;
    Ok(wav.duration() as f32 / wav.spec().sample_rate as f32)
}

// ---- on disk: results/<model>/noise/, a folder nothing else reads ----

/// A line of the results.
#[derive(Clone, Serialize, Deserialize)]
struct Line {
    test: Test,
    set: String,
    #[serde(flatten)]
    take: Take,
}

/// Results by one method over one lot of clips. Another method or other clips are another file.
fn file(results: &Path, id: &str, print: &str) -> PathBuf {
    results.join(id).join("noise").join(format!("v{VERSION}-{print}.jsonl"))
}

/// The lines that follow the plan, up to the first that doesn't.
fn read(plan: &Plan, items: &[(Test, usize)], path: &Path) -> Vec<Line> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let lines = text.lines().map_while(|l| serde_json::from_str::<Line>(l).ok());
    lines.zip(items).take_while(|(l, i)| l.test == i.0 && (l.set.as_str(), l.take.file.as_str()) == named(plan, i)).map(|x| x.0).collect()
}

fn named<'a>(plan: &'a Plan, &(test, n): &(Test, usize)) -> (&'a str, &'a str) {
    const NUMBERS: [&str; ALONE_EACH] = ["1", "2", "3", "4", "5", "6"];
    match test {
        Test::Alone(..) => ("nobody talking", NUMBERS[n]),
        _ => (&plan.clips[n].set, &plan.clips[n].file),
    }
}

/// Every test for one model. Stops and resumes where it left off.
pub(crate) fn run(root: &Path, name: &str, dir: &Path, opts: &Opts) {
    let plan = Plan::new(&root.join("data")).unwrap_or_else(|e| die(&e));
    let items = plan.items();
    let path = file(&root.join("results"), name, &plan.print);
    let (about, aside) = (path.with_extension("json"), path.with_extension("new"));
    let json = JSON.get().is_some();
    let model = || name.to_string();
    let failed = |e: std::io::Error| -> ! { die(&format!("couldn't write the results: {e}")) };

    let mut kept = if opts.again { Vec::new() } else { read(&plan, &items, &path) };
    if kept.len() == items.len() {
        if json { tell(Event::Finished { model: model() }) } else { eprintln!("{name}: the noise test is done") }
        return;
    }
    if json {
        tell(Event::Loading { model: model() });
    }
    crate::one_at_a_time();
    let started = Instant::now();
    let (recognizer, mb, _) = crate::load(dir, opts, "");
    let meta = Meta {
        name: model(),
        dir: dir.display().to_string(),
        mb,
        load_secs: started.elapsed().as_secs_f32(),
        pad: 0.0,
        tail: 0.0,
        threads: opts.threads,
        provider: opts.provider.clone(),
        hotwords: None,
        languages: None,
        machine: crate::machine(),
        as_app: true,
    };
    // Half a run of another model that went by the same name isn't this one's.
    let before: Option<Meta> = fs::read_to_string(&about).ok().and_then(|m| serde_json::from_str(&m).ok());
    if before.is_none_or(|b| (b.mb - mb).abs() > mb * 0.01) {
        kept.clear();
    }
    fs::create_dir_all(path.parent().unwrap()).unwrap_or_else(|e| failed(e));
    // Whatever was cut off mid-line goes. Doing it again leaves the old results until the end.
    let lines: String = kept.iter().map(|l| serde_json::to_string(l).unwrap() + "\n").collect();
    fs::write(&aside, lines).unwrap_or_else(|e| failed(e));
    let to = if opts.again { &aside } else { &path };
    if !opts.again {
        fs::rename(&aside, &path).unwrap_or_else(|e| failed(e));
    }
    fs::write(&about, serde_json::to_string_pretty(&meta).unwrap()).unwrap_or_else(|e| failed(e));
    let mut out = fs::OpenOptions::new().append(true).open(to).unwrap_or_else(|e| failed(e));

    let mut silent = kept.is_empty();
    for (i, item) in items.iter().enumerate().skip(kept.len()) {
        let samples = plan.samples(item.0, item.1).unwrap_or_else(|e| die(&e));
        let started = Instant::now();
        let heard = crate::as_app(&recognizer, RATE, &samples);
        let took = started.elapsed().as_secs_f32();
        let secs = samples.len() as f32 / RATE as f32;
        let (set, file) = named(&plan, item);
        let words = heard.words.map(|w| w.into_iter().map(|(w, t)| (w, (t.clamp(0.0, secs) * 1000.0).round() / 1000.0)).collect());
        silent &= heard.text.is_empty();
        let line = Line { test: item.0, set: set.into(), take: Take { file: file.into(), text: heard.text, secs, took, words } };
        out.write_all((serde_json::to_string(&line).unwrap() + "\n").as_bytes()).unwrap_or_else(|e| failed(e));
        if silent && i == 4 {
            drop(out);
            let _ = fs::remove_file(to);
            if !opts.again {
                let _ = fs::remove_file(&about);
                let _ = fs::remove_dir(path.parent().unwrap());
            }
            die("The model loads but writes nothing, so nothing was kept. It may need a newer version of sherpa-onnx.");
        }
        if json {
            tell(Event::Clip { model: model(), set: "noise".into(), done: i + 1, total: items.len(), take: line.take });
        } else {
            eprint!("\r{name}: noise, {} of {}   ", i + 1, items.len());
        }
    }
    drop(out);
    if opts.again {
        fs::rename(&aside, &path).unwrap_or_else(|e| failed(e));
    }
    if json { tell(Event::Finished { model: model() }) } else { eprintln!() }
}

// ---- the numbers ----

/// Words wrong in every 100, and the range it falls in 95 times in 100 when the clips are drawn again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub rate: f32,
    pub low: f32,
    pub high: f32,
}

/// Words written with nobody talking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Invented {
    pub words: usize,
    /// Pieces it wrote anything for, of how many.
    pub pieces: usize,
    pub of: usize,
    pub secs: f32,
}

pub struct Scored {
    pub id: String,
    pub title: String,
    pub done: usize,
    lines: Vec<Line>,
    /// By test then clip: errors, and words said.
    errors: Vec<Vec<(u32, u32)>>,
    points: Vec<Option<Point>>,
    pub invented: Option<Invented>,
}

impl Scored {
    pub fn point(&self, test: Test) -> Option<Point> {
        self.points[index(test)?]
    }

    /// What it wrote for a clip.
    pub fn text(&self, test: Test, clip: usize) -> Option<&str> {
        let i = index(test)? * (PER_SET * SETS.len()) + clip;
        self.lines.get(i).map(|l| l.take.text.as_str())
    }

    pub fn errors(&self, test: Test, clip: usize) -> Option<(u32, u32)> {
        self.errors.get(index(test)?)?.get(clip).copied()
    }
}

fn index(test: Test) -> Option<usize> {
    tests().iter().position(|t| *t == test)
}

/// Every model's noise results over the clips that are here.
pub struct Board {
    pub plan: Plan,
    /// Fewest words wrong first, over every test; then those not finished, the furthest on first.
    pub runs: Vec<Scored>,
    /// How many things a model is given in all.
    pub of: usize,
    /// Models whose only results are from other clips or an older method.
    pub outdated: usize,
}

impl Board {
    pub fn load(root: &Path) -> Result<Board, String> {
        let plan = Plan::new(&root.join("data"))?;
        let items = plan.items();
        let said: Vec<Vec<String>> = plan.clips.iter().map(|c| Scorer::Board.words(&c.text)).collect();
        let results = root.join("results");
        let (mut runs, mut outdated) = (Vec::new(), 0);
        for entry in fs::read_dir(&results).into_iter().flatten().flatten() {
            let Ok(id) = entry.file_name().into_string() else { continue };
            let lines = read(&plan, &items, &file(&results, &id, &plan.print));
            if lines.is_empty() {
                let any = fs::read_dir(entry.path().join("noise")).into_iter().flatten().flatten();
                outdated += any.into_iter().any(|e| e.path().extension().is_some_and(|x| x == "jsonl")) as usize;
                continue;
            }
            runs.push(score(&said, id, lines, items.len()));
        }
        // One that has only done the easy levels would lead, so those still going come after.
        let sum = |r: &Scored| r.points.iter().map(|p| p.map(|p| p.rate)).sum::<Option<f32>>();
        let rank = |r: &Scored| (sum(r).is_none(), std::cmp::Reverse(if sum(r).is_none() { r.done } else { 0 }));
        runs.sort_by(|a: &Scored, b: &Scored| rank(a).cmp(&rank(b)).then(sum(a).unwrap_or(0.0).total_cmp(&sum(b).unwrap_or(0.0))).then(a.title.cmp(&b.title)));
        Ok(Board { plan, runs, of: items.len(), outdated })
    }

    /// One model against another in the same test, on the same clips.
    pub fn versus(&self, a: usize, b: usize, test: Test) -> Option<Versus> {
        let t = index(test)?;
        let (a, b) = (&self.runs[a], &self.runs[b]);
        if a.points[t].is_none() || b.points[t].is_none() {
            return None;
        }
        let pairs: Vec<(i32, u32)> = a.errors[t].iter().zip(&b.errors[t]).map(|(x, y)| (x.0 as i32 - y.0 as i32, x.1)).collect();
        let (diff, low, high) = compare::redraw(&by_set(&pairs))?;
        Some(Versus { diff, low, high, clips: pairs.len() })
    }
}

fn by_set(clips: &[(i32, u32)]) -> Vec<Vec<(i32, u32)>> {
    clips.chunks(PER_SET).map(<[_]>::to_vec).collect()
}

fn score(said: &[Vec<String>], id: String, lines: Vec<Line>, of: usize) -> Scored {
    let spoken = tests().len() * said.len();
    let errors: Vec<Vec<(u32, u32)>> = (0..tests().len())
        .map(|t| {
            let lines = lines.iter().skip(t * said.len()).take(said.len());
            lines.zip(said).map(|(l, s)| (Scorer::Board.errors(s, &Scorer::Board.words(&l.take.text)) as u32, s.len() as u32)).collect()
        })
        .collect();
    let points = errors
        .iter()
        .map(|e: &Vec<(u32, u32)>| {
            // Part of a test would be some kinds of speech passing for all.
            let clips: Vec<(i32, u32)> = (e.len() == said.len()).then(|| e.iter().map(|x| (x.0 as i32, x.1)).collect())?;
            compare::redraw(&by_set(&clips)).map(|(rate, low, high)| Point { rate, low, high })
        })
        .collect();
    let invented = (lines.len() == of).then(|| {
        let alone = &lines[spoken..];
        // As written, "um" included: any of it would be typed.
        let words = |l: &Line| l.take.text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count();
        Invented {
            words: alone.iter().map(words).sum(),
            pieces: alone.iter().filter(|l| words(l) > 0).count(),
            of: alone.len(),
            secs: alone.iter().map(|l| l.take.secs).sum(),
        }
    });
    let title = models::by_id(&id).map_or_else(|| store::pretty(&id), |m| m.name);
    Scored { id, title, done: lines.len(), lines, errors, points, invented }
}

/// A model on this computer the noise test can run.
#[derive(Clone, Debug)]
pub struct Runnable {
    pub id: String,
    pub title: String,
    /// Where it is, when it isn't on either list.
    pub dir: Option<PathBuf>,
    /// Seconds of audio a second, if it has been measured on this computer.
    pub speed: Option<f32>,
}

pub fn runnable(library: &Library) -> Vec<Runnable> {
    let me = crate::machine().to_lowercase();
    let speed = |id: &str| {
        let run = library.run(id).filter(|r| r.meta.machine.to_lowercase() == me)?;
        let takes = run.takes.iter().filter(|(set, _)| *set != MY_VOICE).flat_map(|t| t.1);
        let (secs, took) = takes.fold((0.0, 0.0), |s, t| (s.0 + t.secs, s.1 + t.took));
        (took > 0.0).then(|| secs / took)
    };
    let root = &library.root;
    let mut all: BTreeMap<String, (String, Option<PathBuf>)> = BTreeMap::new();
    for r in library.runs.iter().filter(|r| Path::new(&r.meta.dir).is_dir()) {
        all.insert(r.id.clone(), (r.title.clone(), Some(r.meta.dir.clone().into())));
    }
    for c in custom::list(root).into_iter().filter(|c| c.here(root)) {
        all.insert(c.id, (c.name, None));
    }
    for m in models::list().into_iter().filter(|m| m.find(root).is_some()) {
        all.insert(m.id, (m.name, None));
    }
    all.into_iter().map(|(id, (title, dir))| Runnable { speed: speed(&id), id, title, dir }).collect()
}

/// The numbers on the command line.
pub(crate) fn report(root: &Path) {
    let board = Board::load(root).unwrap_or_else(|e| die(&e));
    println!("Words wrong in every 100 with noise, method {VERSION}, clips {}: {} clips, 95% range in brackets.", board.plan.print, board.plan.clips.len());
    for kind in KINDS {
        println!("\n{:<28}{:>18}{}", kind.title(), "clean", LEVELS.map(|l| format!("{:>18}", format!("{l} dB"))).concat());
        for r in &board.runs {
            let cell = |t| r.point(t).map_or("-".into(), |p| format!("{:.1} ({:.1}-{:.1})", p.rate, p.low, p.high));
            println!("{:<28}{:>18}{}", r.title, cell(Test::Clean), LEVELS.map(|l| format!("{:>18}", cell(Test::In(kind, l)))).concat());
        }
    }
    println!("\nNobody talking");
    for r in &board.runs {
        if let Some(i) = r.invented {
            println!("{:<28}{} words invented in {:.0} minutes of noise, in {} of {} pieces", r.title, i.words, i.secs / 60.0, i.pieces, i.of);
        }
    }
    if board.outdated > 0 {
        println!("\n{} left out: other clips or an older method.", board.outdated);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32, hz: f32, loud: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin() * loud).collect()
    }

    fn db(x: f32) -> f32 {
        20.0 * x.log10()
    }

    /// Seven sets of bursts of tone, a different pitch for each.
    fn data(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("heyra-bench-noise-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (s, set) in fetch::SETS.iter().filter(|s| SETS.contains(&s.name)).enumerate() {
            let dir = root.join("data").join(set.name);
            fs::create_dir_all(&dir).unwrap();
            let mut refs = String::new();
            for i in 0..9 {
                let spec = hound::WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
                let mut w = hound::WavWriter::create(dir.join(format!("{i:04}.wav")), spec).unwrap();
                let burst = tone(4.1 + i as f32 * 0.02, 200.0 + 150.0 * s as f32 + i as f32, 0.9);
                for (n, x) in burst.iter().enumerate() {
                    let on = (n / 8000) % 3 != 2;
                    w.write_sample(if on { (x * 32000.0) as i16 } else { 0 }).unwrap();
                }
                w.finalize().unwrap();
                refs += &format!("{{\"file\":\"{i:04}.wav\",\"text\":\"the old dog slept beside the warm stove\"}}\n");
            }
            fs::write(dir.join("refs.jsonl"), refs).unwrap();
        }
        root
    }

    #[test]
    fn speech_is_measured_without_its_silences() {
        let steady = tone(4.0, 440.0, 0.3);
        assert!((db(active_level(&steady, RATE)) - db(rms(&steady))).abs() < 0.3);
        // As much silence again would take 3 dB off a plain average.
        let gaps: Vec<f32> = steady.iter().copied().chain(vec![0.0; steady.len()]).collect();
        assert!(db(rms(&steady)) - db(rms(&gaps)) > 2.9);
        assert!((db(active_level(&gaps, RATE)) - db(rms(&steady))).abs() < 0.4);
        // Ten times quieter is 20 dB down.
        let quiet: Vec<f32> = gaps.iter().map(|x| x * 0.1).collect();
        assert!((db(active_level(&gaps, RATE)) - db(active_level(&quiet, RATE)) - 20.0).abs() < 0.2);
        assert_eq!(active_level(&[], RATE), 0.0);
        assert_eq!(active_level(&[0.0; 100], RATE), 0.0);
    }

    #[test]
    fn noise_sits_where_it_should_and_never_clips() {
        let root = data("mix");
        let plan = Plan::new(&root.join("data")).unwrap();
        assert_eq!(plan.clips.len(), 56);
        for kind in KINDS {
            let mix = plan.mix(3, kind).unwrap();
            let speech = active_level(&mix.speech, RATE);
            for level in LEVELS {
                let g = gain(level as f32);
                let noise: Vec<f32> = mix.noise.iter().map(|n| n * g).collect();
                assert!((db(speech) - db(rms(&noise)) - level as f32).abs() < 0.01);
                let out = mix.at(level as f32);
                assert!(peak(&out) <= 1.0);
                // Turned down whole: every sample by the same amount.
                let raw: Vec<f32> = mix.speech.iter().zip(&noise).map(|(s, n)| s + n).collect();
                let turned = peak(&out) / peak(&raw);
                assert!(out.iter().zip(&raw).all(|(o, r)| (o - r * turned).abs() < 1e-5));
            }
            let v = mix.volume();
            for step in 0..=20 {
                let g = gain(-5.0) * step as f32 / 20.0;
                assert!(mix.speech.iter().zip(&mix.noise).all(|(s, n)| ((s + n * g) * v).abs() <= 0.971));
            }
            assert_eq!(plan.mix(3, kind).unwrap().noise, mix.noise);
            assert_ne!(plan.mix(4, kind).unwrap().noise[..1000], mix.noise[..1000]);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_cafe_never_holds_the_clips_own_kind_of_speech() {
        let root = data("cafe");
        // Silence every other kind: nothing should be left to hear.
        let mut plan = Plan::new(&root.join("data")).unwrap();
        let own = plan.clips[0].set.clone();
        plan.voices.retain(|(set, _)| *set == own);
        assert!(plan.babble(&own, 1000, &mut Dice(1)).unwrap().iter().all(|x| *x == 0.0));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn made_noise_is_what_it_says() {
        let (rumble, hiss) = (made(Kind::Rumble, 160_000, &mut Dice(5)), made(Kind::Hiss, 160_000, &mut Dice(5)));
        // Sample to sample change against loudness: small for rumble, about 1.4 for white noise.
        let rough = |s: &[f32]| rms(&s.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>()) / rms(s);
        assert!(rough(&rumble) < 0.4 && (rough(&hiss) - 2f32.sqrt()).abs() < 0.03);
        assert!((hiss.iter().sum::<f32>() / 160_000.0).abs() < 0.02);
    }

    #[test]
    fn changing_rate_keeps_the_sound() {
        for rate in [22_050u32, 24_000, 48_000, 8_000] {
            let from: Vec<f32> = (0..rate).map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / rate as f32).sin() * 0.5).collect();
            let to = to_rate(from, rate);
            assert_eq!(to.len(), RATE as usize);
            let want = tone(1.0, 1000.0, 0.5);
            assert!(to[500..15_500].iter().zip(&want[500..]).all(|(a, b)| (a - b).abs() < 0.005), "{rate}");
        }
        // 10 kHz can't be held at 16 kHz, and must not come back as something else.
        let high: Vec<f32> = (0..48_000).map(|i| (std::f32::consts::TAU * 10_000.0 * i as f32 / 48_000.0).sin()).collect();
        assert!(rms(&to_rate(high, 48_000)[500..15_500]) < 0.003);
    }

    #[test]
    fn results_read_back_and_never_reach_the_usual_ones() {
        let root = data("read");
        let plan = Plan::new(&root.join("data")).unwrap();
        let items = plan.items();
        assert_eq!(items.len(), 56 * 16 + 24);
        let write = |id: &str, count: usize, text: &dyn Fn(Test) -> &'static str| {
            let path = file(&root.join("results"), id, &plan.print);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let lines: String = items[..count]
                .iter()
                .map(|i| {
                    let (set, file) = named(&plan, i);
                    let take = Take { file: file.into(), text: text(i.0).into(), secs: 10.0, took: 0.1, words: None };
                    serde_json::to_string(&Line { test: i.0, set: set.into(), take }).unwrap() + "\n"
                })
                .collect();
            // Cut off mid-line, as a stopped run can be.
            fs::write(path, lines + "{\"test\":").unwrap();
        };
        write("good", items.len(), &|t| match t {
            Test::Alone(_, false) => "Um, yeah.",
            Test::Alone(..) => "",
            _ => "The old dog slept beside the warm stove.",
        });
        write("poor", 56 * 3 + 5, &|t| if t == Test::Clean { "the old dog slept beside the warm stove" } else { "the old dog slept" });
        let old = root.join("results/old/noise");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("v0-0000000000.jsonl"), "").unwrap();

        let board = Board::load(&root).unwrap();
        assert_eq!((board.runs.len(), board.outdated), (2, 1));
        let (good, poor) = (&board.runs[0], &board.runs[1]);
        assert_eq!((good.id.as_str(), good.done), ("good", items.len()));
        assert_eq!(good.invented, Some(Invented { words: 24, pieces: 12, of: 24, secs: 240.0 }));
        assert_eq!(poor.point(Test::In(Kind::Cafe, 20)), Some(Point { rate: 50.0, low: 50.0, high: 50.0 }));
        // Three tests done and part of a fourth: the fourth has no number.
        assert_eq!((poor.done, poor.point(Test::In(Kind::Cafe, 5)), poor.invented), (56 * 3 + 5, None, None));
        assert_eq!(poor.text(Test::In(Kind::Cafe, 5), 4), Some("the old dog slept"));
        assert_eq!(poor.text(Test::In(Kind::Cafe, 5), 5), None);
        assert_eq!(board.versus(1, 0, Test::In(Kind::Cafe, 10)).unwrap().diff, 50.0);
        assert!(board.versus(1, 0, Test::In(Kind::Hiss, 0)).is_none());
        assert!(Library::load(&root).runs.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
