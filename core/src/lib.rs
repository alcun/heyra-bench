//! heyra-bench: how many words a speech model gets wrong, and how fast, on public
//! test sets and on your own clips. Models run through sherpa-onnx, exactly as
//! Heyra runs them.
//!
//!   heyra-bench all                               everything below, for every listed model
//!   heyra-bench models                            the models Heyra offers
//!   heyra-bench get <model>                       download one (or find Heyra's copy)
//!   heyra-bench add <folder> | <link>             bring your own model
//!   heyra-bench fetch [--per-set 100] [set ...]   download test clips into data/
//!   heyra-bench fetch --language de               100 clips of another language
//!   heyra-bench fetch --full [set ...]            every clip of today's leaderboard sets, 20 GB
//!   heyra-bench run <model> | <name> <folder>     transcribe every clip (--standard: the full sets)
//!   heyra-bench run <model> --noise               the same clips with more and more noise behind them
//!   heyra-bench report                            table, and results/report.html
//!   heyra-bench export <file.json> [--per-set 3]  everything the site's bench page shows

pub mod compare;
pub mod custom;
pub mod export;
pub mod fetch;
pub mod job;
pub mod kind;
pub mod languages;
pub mod leaderboard;
pub mod marks;
pub mod models;
pub mod multilingual;
pub mod noise;
pub mod numbers;
pub mod report;
pub mod share;
pub mod standard;
pub mod starter;
pub mod store;
pub mod wer;

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig, OnlineRecognizer, OnlineRecognizerConfig,
    OnlineTransducerModelConfig,
};

use job::Event;
use kind::{Found, Kind};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Take {
    pub file: String,
    pub text: String,
    /// Seconds of audio.
    pub secs: f32,
    /// Seconds to transcribe it.
    pub took: f32,
    /// Each word as written and the second it starts, when the model reports times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<(String, f32)>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Meta {
    pub name: String,
    pub dir: String,
    pub mb: f32,
    pub load_secs: f32,
    pub pad: f32,
    #[serde(default)]
    pub tail: f32,
    pub threads: i32,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub hotwords: Option<String>,
    /// Which computer ran it: word errors compare across machines, speed doesn't.
    #[serde(default)]
    pub machine: String,
    /// Fed as Heyra feeds a take: 15-second pieces, 0.3 s of silence around each.
    #[serde(default)]
    pub as_app: bool,
    /// What it said it speaks when it ran, if it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
}

/// How a model is run: as in Heyra by default.
pub struct Opts {
    pub pad: f32,
    pub tail: f32,
    pub threads: i32,
    pub provider: String,
    pub hotwords: Option<String>,
    pub hotwords_score: f32,
    /// sentencepiece vocabulary, so sherpa-onnx can split plain-text hotwords itself.
    pub bpe_vocab: Option<String>,
    /// Feed each clip whole instead of as Heyra does.
    pub whole: bool,
    /// Only these sets; every English set if empty.
    pub sets: Vec<String>,
    /// The languages the person says this model speaks, when nothing with it does.
    pub speaks: Vec<String>,
    /// Transcribe clips already done again, replacing the old takes once every one is finished.
    pub again: bool,
}

/// With --json, the model being run: events go to standard output instead of the usual lines.
static JSON: OnceLock<String> = OnceLock::new();

fn tell(event: Event) {
    // Fails when whoever was listening has gone, and there's then nothing to run for.
    if writeln!(std::io::stdout(), "{}", serde_json::to_string(&event).unwrap()).is_err() {
        std::process::exit(1)
    }
}

/// Bytes of test clips so far, for the app.
pub(crate) fn downloaded(done: u64, total: u64) {
    if let Some(model) = JSON.get() {
        tell(Event::Downloading { model: model.clone(), done, total: Some(total) });
    }
}

fn arg<T: std::str::FromStr>(args: &mut Vec<String>, flag: &str, default: T) -> T {
    match args.iter().position(|a| a == flag) {
        Some(i) if i + 1 < args.len() => {
            let value = args.remove(i + 1);
            args.remove(i);
            value.parse().unwrap_or_else(|_| die(&format!("bad value for {flag}: {value}")))
        }
        _ => default,
    }
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    args.iter().position(|a| a == name).map(|i| args.remove(i)).is_some()
}

/// Where the full sets and their results live, under the root.
pub fn full_dirs(root: &Path) -> (PathBuf, PathBuf) {
    (root.join("data-full"), root.join("results-full"))
}

fn die(message: &str) -> ! {
    if let Some(model) = JSON.get() {
        tell(Event::Failed { model: model.clone(), message: message.into() });
    }
    eprintln!("{message}");
    std::process::exit(1)
}

/// The command line, also what the app starts as a separate process to run models.
pub fn main(mut args: Vec<String>) {
    let json = flag(&mut args, "--json");
    let root = PathBuf::from(arg(&mut args, "--root", ".".to_string()));
    // The whole sets, each clip in one piece, kept apart from the quick sample.
    let standard = flag(&mut args, "--standard");
    if standard && !matches!(args.first().map(String::as_str), Some("fetch" | "run" | "report")) {
        die("--standard goes with fetch, run and report");
    }
    // The same speech with noise behind it: see noise.rs.
    let noisy = flag(&mut args, "--noise");
    if noisy && (standard || !matches!(args.first().map(String::as_str), Some("run" | "report"))) {
        die("--noise goes with run and report, and not with --standard");
    }
    let (data, results) = if standard { full_dirs(&root) } else { (root.join("data"), root.join("results")) };
    let list = |text: String| -> Vec<String> { text.split(',').filter(|s| !s.is_empty()).map(String::from).collect() };
    let language = arg(&mut args, "--language", String::new());
    if !language.is_empty() && (standard || !matches!(args.first().map(String::as_str), Some("fetch" | "run" | "report"))) {
        die("--language goes with fetch, run and report, and not with --standard");
    }
    let spoken = if language.is_empty() { Vec::new() } else { languages::parse(&language).unwrap_or_else(|e| die(&e)) };
    let mut opts = Opts {
        pad: arg(&mut args, "--pad", 0.0f32),
        tail: arg(&mut args, "--tail", 0.0f32),
        threads: arg(&mut args, "--threads", 4i32),
        provider: arg(&mut args, "--provider", "cpu".to_string()),
        hotwords: args.iter().position(|a| a == "--hotwords").map(|_| arg(&mut args, "--hotwords", String::new())),
        hotwords_score: arg(&mut args, "--hotwords-score", 1.5f32),
        bpe_vocab: args.iter().position(|a| a == "--bpe-vocab").map(|_| arg(&mut args, "--bpe-vocab", String::new())),
        whole: flag(&mut args, "--whole") || standard,
        again: flag(&mut args, "--again"),
        sets: list(arg(&mut args, "--sets", String::new())),
        speaks: list(arg(&mut args, "--speaks", String::new())),
    };
    opts.sets.extend(spoken.iter().map(|l| l.set()));
    if json {
        let _ = JSON.set(args.get(1).cloned().unwrap_or_default());
    }
    let bent = opts.pad > 0.0 || opts.tail > 0.0 || opts.hotwords.is_some() || opts.whole || !opts.sets.is_empty();
    if noisy && bent {
        die("--noise always runs as Heyra does over its own clips: only --again, --threads, --provider and --json go with it");
    }
    match args.first().map(String::as_str) {
        Some("models") => {
            for m in models::list() {
                let here = m.find(&root).map_or("", |_| "  (here)");
                println!("{:<20} {:<19} {}{here}\n{:<20} {}", m.id, m.name, m.note, "", m.credit);
            }
            for c in custom::list(&root) {
                let here = if c.here(&root) { "  (here)" } else { "" };
                let from = c.link.clone().unwrap_or_else(|| c.dir(&root).display().to_string());
                println!("{:<20} {:<19} yours, {}{here}\n{:<20} {from}", c.id, c.name, c.kind, "");
            }
        }
        Some("get") if args.len() == 2 => println!("{}", get(&root, &args[1]).display()),
        // A folder here, or a link: what it would download, then with --yes the download.
        Some("add") if args.len() >= 2 => {
            let yes = flag(&mut args, "--yes");
            if Path::new(&args[1]).is_dir() {
                let c = custom::add_folder(&root, Path::new(&args[1])).unwrap_or_else(|e| die(&e));
                if !opts.speaks.is_empty() {
                    custom::speaks(&root, &c.id, &opts.speaks).unwrap_or_else(|e| die(&e));
                }
                return println!("added {}: {}, {:.0} MB", c.id, c.kind, c.mb);
            }
            let plans = custom::look(&args[1]).unwrap_or_else(|e| die(&e));
            for p in &plans {
                let licence = p.licence.as_deref().unwrap_or("no licence given");
                println!("{}: {}, {licence}, {:.1} MB to download", p.name, p.kind.name(), p.bytes() as f64 / 1e6);
                for f in &p.files {
                    println!("  {:>12}  {}", f.size, f.name);
                }
                println!("  from {}", p.link());
            }
            match &plans[..] {
                [p] if yes => {
                    let c = custom::download(&root, p, &mut |_, _| true).unwrap_or_else(|e| die(&e));
                    println!("added {}", c.id);
                }
                [_] => println!("add --yes to download it"),
                _ => println!("several models: add the link of one"),
            }
        }
        Some("remove") if args.len() == 2 => custom::remove(&root, &args[1]).unwrap_or_else(|e| die(&e)),
        Some("all") => {
            if sets(&data).is_empty() {
                fetch::fetch(&data, 100, &[]).unwrap_or_else(|e| die(&e));
            }
            for m in models::list() {
                match m.get(&root) {
                    Ok(dir) => run(&root, &data, &results, &m.id, &dir, &opts),
                    Err(e) => eprintln!("skipping {}: {e}", m.id),
                }
            }
            report::report(&data, &results);
            let _ = std::process::Command::new("open").arg(results.join("report.html")).spawn();
        }
        Some("fetch") => {
            let per_set = arg(&mut args, "--per-set", 100u64);
            let pieces = arg(&mut args, "--pieces", 0usize);
            if flag(&mut args, "--sizes") {
                for s in &fetch::FULL {
                    println!("{:<20} {:>6} clips {:>6.1} hours {:>6.2} GB  {}", s.name, s.clips, s.secs as f32 / 3600.0, s.bytes as f64 / 1e9, s.title);
                }
                let sum = |f: fn(&fetch::Full) -> u64| fetch::FULL.iter().map(f).sum::<u64>();
                println!("{:<20} {:>6} clips {:>6.1} hours {:>6.2} GB", "all", sum(|s| s.clips), sum(|s| s.secs) as f32 / 3600.0, sum(|s| s.bytes) as f64 / 1e9);
                println!("\nOther languages, with --language:");
                for l in &languages::LANGUAGES {
                    println!("{:<20} {:>6} clips {:>19.2} GB  {}", l.code, languages::CLIPS, l.bytes as f64 / 1e9, l.name);
                }
                return;
            }
            if flag(&mut args, "--full") || standard {
                let pieces = (pieces > 0).then_some(pieces);
                let mut last = Instant::now() - Duration::from_secs(1);
                let mut progress = |set: &fetch::Full, done: u64| {
                    if json && (last.elapsed() > Duration::from_millis(200) || done == set.bytes) {
                        last = Instant::now();
                        tell(Event::Downloading { model: set.name.into(), done, total: Some(set.bytes) });
                    }
                };
                return fetch::fetch_full(&full_dirs(&root).0, &args[1..], pieces, &mut progress).unwrap_or_else(|e| die(&e));
            }
            if !spoken.is_empty() {
                return spoken.iter().for_each(|l| languages::fetch(&data, l).unwrap_or_else(|e| die(&e)));
            }
            fetch::fetch(&data, per_set, &args[1..]).unwrap_or_else(|e| die(&e));
        }
        // A listed model by its id, or any model folder under a name of your choosing.
        Some("run") if noisy && args.len() >= 2 => {
            let dir = args.get(2).map_or_else(|| get(&root, &args[1]), PathBuf::from);
            noise::run(&root, &args[1], &dir, &opts);
        }
        Some("report") if noisy => noise::report(&root),
        Some("run") if args.len() == 2 => {
            let dir = get(&root, &args[1]);
            run(&root, &data, &results, &args[1], &dir, &opts);
        }
        Some("run") if args.len() >= 3 => run(&root, &data, &results, &args[1], Path::new(&args[2]), &opts),
        Some("report") if standard => report::report_full(&data, &results),
        Some("report") if !spoken.is_empty() => report::report_languages(&root, &spoken),
        Some("report") => report::report(&data, &results),
        Some("export") => {
            let per_set = arg(&mut args, "--per-set", 3usize);
            let out = args.get(1).unwrap_or_else(|| die("export <file.json>"));
            export::export(&data, &results, Path::new(out), per_set)
        }
        _ => die(include_str!("usage.txt")),
    }
}

/// A model by its id, one listed or one the person added, downloaded first if it isn't here.
fn get(root: &Path, id: &str) -> PathBuf {
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut progress = |done: u64, total: Option<u64>| {
        let due = last.elapsed() > Duration::from_millis(200) || total == Some(done);
        if let (Some(model), true) = (JSON.get(), due) {
            last = Instant::now();
            tell(Event::Downloading { model: model.clone(), done, total });
        }
        true
    };
    let dir = match (models::by_id(id), custom::by_id(root, id)) {
        (Some(m), _) if JSON.get().is_none() => m.get(root),
        (Some(m), _) => m.get_with(root, &mut progress),
        (_, Some(c)) => c.get_with(root, &mut progress),
        _ if JSON.get().is_some() => Err(format!("there's no model called {id}")),
        _ => Err(format!("no model {id}: see `heyra-bench models`, or give a folder too")),
    };
    dir.unwrap_or_else(|e| die(&e))
}

/// The settings for a model in this folder. `language` is for the kinds that have to be told.
fn model_config(dir: &Path, found: &Found, opts: &Opts, language: &str) -> OfflineRecognizerConfig {
    let pick = |part: &str| kind::pick(&found.files, part).map(|n| dir.join(n).to_string_lossy().into_owned());
    let mut config = OfflineRecognizerConfig::default();
    let m = &mut config.model_config;
    m.tokens = tokens(dir, found);
    match found.kind {
        Kind::Whisper => {
            m.whisper.encoder = pick("encoder");
            m.whisper.decoder = pick("decoder");
            m.whisper.language = Some(language.into());
            m.whisper.task = Some("transcribe".into());
        }
        Kind::Moonshine if pick("merged").is_some() => {
            m.moonshine.encoder = pick("encoder");
            m.moonshine.merged_decoder = pick("merged");
        }
        Kind::Moonshine => {
            m.moonshine.preprocessor = pick("preprocess");
            m.moonshine.encoder = pick("encode");
            m.moonshine.uncached_decoder = pick("uncached");
            m.moonshine.cached_decoder = pick("cached_decode");
        }
        Kind::Canary => {
            m.canary.encoder = pick("encoder");
            m.canary.decoder = pick("decoder");
            m.canary.src_lang = Some(language.into());
            m.canary.tgt_lang = Some(language.into());
            m.canary.use_pnc = true;
        }
        Kind::Qwen3 => {
            m.qwen3_asr.conv_frontend = pick("conv_frontend");
            m.qwen3_asr.encoder = pick("encoder");
            m.qwen3_asr.decoder = pick("decoder");
            m.qwen3_asr.tokenizer = Some(dir.join("tokenizer").to_string_lossy().into_owned());
            m.qwen3_asr.max_new_tokens = 512;
        }
        Kind::Cohere => {
            m.cohere_transcribe.encoder = pick("encoder");
            m.cohere_transcribe.decoder = pick("decoder");
            m.cohere_transcribe.language = Some(language.into());
            m.cohere_transcribe.use_punct = true;
        }
        Kind::NemoCtc => m.nemo_ctc.model = pick(""),
        Kind::ZipformerCtc => m.zipformer_ctc.model = pick(""),
        Kind::NemoTransducer | Kind::Zipformer => {
            m.transducer =
                OfflineTransducerModelConfig { encoder: pick("encoder"), decoder: pick("decoder"), joiner: pick("joiner") };
            m.model_type = Some(if found.kind == Kind::Zipformer { "transducer" } else { "nemo_transducer" }.into());
        }
    }
    m.num_threads = opts.threads;
    m.provider = Some(opts.provider.clone());
    config.decoding_method = Some("greedy_search".into());
    // Hotwords bias the search toward a list of words; sherpa-onnx needs beam search for them.
    if let Some(file) = &opts.hotwords {
        config.decoding_method = Some("modified_beam_search".into());
        config.max_active_paths = 4;
        config.hotwords_file = Some(file.clone());
        config.hotwords_score = opts.hotwords_score;
        if let Some(vocab) = &opts.bpe_vocab {
            config.model_config.modeling_unit = Some("bpe".into());
            config.model_config.bpe_vocab = Some(vocab.clone());
        }
    }
    config
}

fn tokens(dir: &Path, found: &Found) -> Option<String> {
    found.files.iter().find(|n| n.ends_with("tokens.txt")).map(|n| dir.join(n).to_string_lossy().into_owned())
}

/// Mono samples and their rate, from a WAV or FLAC file (some sets ship FLAC
/// under a .wav name).
pub fn read_audio(path: &Path) -> Result<(Vec<f32>, u32), String> {
    if fs::read(path).is_ok_and(|b| b.starts_with(b"fLaC")) {
        let mut reader = claxon::FlacReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let info = reader.streaminfo();
        let scale = (1i64 << (info.bits_per_sample - 1)) as f32;
        let raw: Vec<f32> = reader.samples().map(|s| s.unwrap_or(0) as f32 / scale).collect();
        let channels = info.channels as usize;
        return Ok((raw.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect(), info.sample_rate));
    }
    let mut reader = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = reader.spec();
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader.samples::<i32>().map(|s| s.unwrap_or(0) as f32 / scale).collect()
        }
    };
    let channels = spec.channels as usize;
    Ok((raw.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect(), spec.sample_rate))
}

fn read_wav(path: &Path) -> (Vec<f32>, u32) {
    read_audio(path).unwrap_or_else(|e| die(&e))
}

/// The model's own files, weights included; not its word lists.
fn files_mb(dir: &Path, found: &Found) -> f32 {
    let model = found.files.iter().filter(|f| !f.ends_with(".txt") && !f.ends_with(".json"));
    model.filter_map(|f| fs::metadata(dir.join(f)).ok()).map(|m| m.len()).sum::<u64>() as f32 / 1e6
}

/// The person's own recordings: a set like any other here, but never in anything shareable.
pub const MY_VOICE: &str = "my-voice";

/// The sets a report or an export may show: all but the person's own voice.
pub fn shareable_sets(data: &Path) -> Vec<String> {
    let mut names = sets(data);
    names.retain(|n| n != MY_VOICE);
    names
}

/// Every set of English clips here. Other languages are only ever run or shown by name.
pub fn sets(data: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(data)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !languages::is_set(n))
        .collect();
    names.sort_by_key(|n| (fetch::SETS.iter().position(|s| s.name == n).unwrap_or(99), n.clone()));
    names
}

/// One set to do: its clips, the takes kept from before, and where new ones go.
struct Todo {
    set: String,
    refs: Vec<fetch::Ref>,
    kept: HashMap<String, Take>,
    /// Takes are added to the file already there; otherwise written aside, to replace it at the end.
    add: bool,
}

fn todo(data: &Path, out: &Path, only: &[String], again: bool) -> Vec<Todo> {
    let mut all = sets(data);
    all.extend(languages::LANGUAGES.iter().filter(|l| l.here(data)).map(|l| l.set()).filter(|s| only.contains(s)));
    if let Some(set) = only.iter().find(|s| !all.contains(s)) {
        match languages::of_set(set) {
            Some(l) => die(&format!("no {} clips yet: run `heyra-bench fetch --language {}` first", l.name, l.code)),
            None => die(&format!("no test clips called {set}")),
        }
    }
    let wanted = all.into_iter().filter(|s| only.is_empty() || only.contains(s));
    wanted
        .filter_map(|set| {
            let refs = fetch::load_refs(&data.join(&set));
            let path = out.join(format!("{set}.jsonl"));
            let text = if again { String::new() } else { fs::read_to_string(&path).unwrap_or_default() };
            let takes: Vec<Take> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
            // A run stopped mid-line, or clips changed since, means writing the file afresh.
            let whole = (text.is_empty() || text.ends_with('\n')) && takes.len() == text.lines().count();
            let same = takes.len() <= refs.len() && takes.iter().zip(&refs).all(|(t, r)| t.file == r.file);
            if whole && same && takes.len() == refs.len() {
                return None;
            }
            let kept = takes.into_iter().map(|t| (t.file.clone(), t)).collect();
            Some(Todo { set, refs, kept, add: whole && same && !again })
        })
        .collect()
}

/// The sets to run, without the languages this model isn't for: a score in one would only mislead.
fn made_for(name: &str, claims: Option<&[String]>, wanted: &[String]) -> Result<Vec<String>, String> {
    let (mut keep, mut no) = (Vec::new(), Vec::new());
    for set in wanted {
        match languages::of_set(set).map(|l| (l, languages::claim(claims, l))) {
            None | Some((_, languages::Claim::Yes)) => keep.push(set.clone()),
            Some((l, languages::Claim::No)) => no.push(l.name),
            Some((l, languages::Claim::Unsaid)) => {
                return Err(format!("{name} doesn't say which languages it speaks. If you know it speaks {}, add --speaks {}", l.name, l.code));
            }
        }
    }
    if keep.is_empty() && !no.is_empty() {
        return Err(format!("{name} isn't made for {}", no.join(" or ")));
    }
    if !no.is_empty() {
        eprintln!("{name} isn't made for {}: left out", no.join(" or "));
    }
    Ok(keep)
}

fn run(root: &Path, data: &Path, results: &Path, name: &str, dir: &Path, opts: &Opts) {
    let (pad, tail) = (opts.pad, opts.tail);
    let claims = if opts.speaks.is_empty() { languages::claims(root, name, Some(dir)) } else { Some(opts.speaks.clone()) };
    let wanted = made_for(name, claims.as_deref(), &opts.sets).unwrap_or_else(|e| die(&e));
    if wanted.is_empty() && sets(data).is_empty() {
        die(if JSON.get().is_some() { "there are no test clips here yet" } else { "no test clips yet: run `heyra-bench fetch` first" });
    }
    let model = || name.to_string();
    let json = JSON.get().is_some();
    let out = results.join(name);
    let todo = todo(data, &out, &wanted, opts.again);
    if todo.is_empty() {
        // Nothing to measure, so what's recorded about the last run stays as it was.
        if json { tell(Event::Finished { model: model() }) } else { eprintln!("{name}: every clip is done") }
        return;
    }
    if json {
        tell(Event::Loading { model: model() });
    }
    one_at_a_time();
    let started = Instant::now();
    let language_of = |set: &str| languages::of_set(set).map_or("en", |l| l.code);
    let mut speaking = language_of(&todo[0].set);
    let (mut recognizer, mb, told) = load(dir, opts, speaking);
    let load_secs = started.elapsed().as_secs_f32();
    let failed = |e: std::io::Error| -> ! { die(&format!("couldn't write the results: {e}")) };
    fs::create_dir_all(&out).unwrap_or_else(|e| failed(e));
    let mut meta = Meta {
        name: name.into(),
        dir: dir.display().to_string(),
        mb,
        load_secs,
        pad,
        tail,
        threads: opts.threads,
        provider: opts.provider.clone(),
        hotwords: opts.hotwords.clone(),
        as_app: !opts.whole,
        machine: machine(),
        languages: claims,
    };
    meta.mb = compare::size_mb(&meta).unwrap_or(mb);
    // Written aside until the end when there are old results to keep safe.
    let aside = |name: &str| out.join(format!("{name}.new"));
    let described = out.join("model.json").exists();
    let keep_meta = described && only_own_voice(todo.iter().map(|t| t.set.as_str()));
    let meta_aside = opts.again && described && !keep_meta;
    let meta_to = if meta_aside { aside("model.json") } else { out.join("model.json") };
    if !keep_meta {
        fs::write(meta_to, serde_json::to_string_pretty(&meta).unwrap()).unwrap_or_else(|e| failed(e));
    }
    if !json {
        eprintln!("{name}: {mb:.0} MB, loaded in {load_secs:.1}s");
    }
    // sherpa-onnx turns some failures into empty text: that isn't a result.
    let (mut fresh, mut silent) = (0, true);
    let nothing = || -> ! {
        for t in &todo {
            if t.add && t.kept.is_empty() {
                let _ = fs::remove_file(out.join(format!("{}.jsonl", t.set)));
            }
            let _ = fs::remove_file(aside(&format!("{}.jsonl", t.set)));
        }
        let _ = fs::remove_file(aside("model.json"));
        if !fs::read_dir(&out).is_ok_and(|d| d.flatten().any(|e| e.path().extension().is_some_and(|e| e == "jsonl"))) {
            let _ = fs::remove_file(out.join("model.json"));
            let _ = fs::remove_dir(&out);
        }
        die("The model loads but writes nothing, so nothing was kept. It may need a newer version of sherpa-onnx.")
    };
    for Todo { set, refs, kept, add } in &todo {
        // Whisper and the like are told the language as they load.
        if told && language_of(set) != speaking {
            speaking = language_of(set);
            recognizer = load(dir, opts, speaking).0;
        }
        let to = format!("{set}.jsonl");
        let mut file = if *add {
            fs::OpenOptions::new().create(true).append(true).open(out.join(&to))
        } else {
            fs::File::create(aside(&to))
        }
        .unwrap_or_else(|e| failed(e));
        let (mut audio, mut spent) = (0.0f32, 0.0f32);
        for (i, r) in refs.iter().enumerate() {
            let old = kept.get(&r.file);
            if old.is_some() && *add {
                continue;
            }
            let take = old.cloned().unwrap_or_else(|| {
                let (mut samples, rate) = read_wav(&data.join(set).join(&r.file));
                let secs = samples.len() as f32 / rate as f32;
                if pad > 0.0 {
                    samples.splice(0..0, std::iter::repeat_n(0.0, (pad * rate as f32) as usize));
                }
                samples.extend(std::iter::repeat_n(0.0, (tail * rate as f32) as usize));
                let started = Instant::now();
                let heard = if opts.whole { decode(&recognizer, rate, &samples, 0.0) } else { as_app(&recognizer, rate, &samples) };
                let took = started.elapsed().as_secs_f32();
                // From the start of the clip, whatever silence went before it.
                let from_start = |t: f32| ((t - pad).clamp(0.0, secs) * 1000.0).round() / 1000.0;
                let words = heard.words.map(|w| w.into_iter().map(|(w, t)| (w, from_start(t))).collect());
                Take { file: r.file.clone(), text: heard.text, secs, took, words }
            });
            // In one piece, so stopping never leaves half a line.
            let line = serde_json::to_string(&take).unwrap() + "\n";
            file.write_all(line.as_bytes()).unwrap_or_else(|e| failed(e));
            if old.is_some() {
                continue;
            }
            (audio, spent) = (audio + take.secs, spent + take.took);
            (fresh, silent) = (fresh + 1, silent && take.text.is_empty());
            if silent && fresh == 5 {
                drop(file);
                nothing();
            }
            if json {
                tell(Event::Clip { model: model(), set: set.clone(), done: i + 1, total: refs.len(), take });
            } else {
                eprint!("\r  {set}: {} of {}, {:.0}x real time   ", i + 1, refs.len(), audio / spent.max(1e-6));
            }
        }
        if !json {
            eprintln!();
        }
    }
    if silent && fresh >= 3 {
        nothing();
    }
    // Everything is done: the new takes replace the old.
    for t in todo.iter().filter(|t| !t.add) {
        let to = format!("{}.jsonl", t.set);
        fs::rename(aside(&to), out.join(&to)).unwrap_or_else(|e| failed(e));
    }
    if meta_aside {
        fs::rename(aside("model.json"), out.join("model.json")).unwrap_or_else(|e| failed(e));
    }
    if json {
        tell(Event::Finished { model: model() });
    }
}

/// What a model heard in one piece, and when each word started, if it says.
#[derive(Default)]
struct Heard {
    text: String,
    words: Option<Vec<(String, f32)>>,
}

impl Heard {
    /// `at` is where the audio given to the model starts, in the caller's time.
    fn new(text: &str, tokens: &[String], times: Option<&[f32]>, at: f32) -> Heard {
        let mut words = word_times(text, tokens, times.unwrap_or_default());
        let mut text = text.trim().to_string();
        if MARKS.iter().any(|m| text.contains(m)) {
            let tidied = tidy(&text);
            text = tidied.iter().map(|(w, _)| w.as_str()).collect::<Vec<_>>().join(" ");
            words = words.and_then(|raw| tidied.into_iter().map(|(w, from)| Some((w, raw.get(from?)?.1))).collect());
        }
        Heard { text, words: words.map(|w| w.into_iter().map(|(w, t)| (w, t + at)).collect()) }
    }
}

/// How some models (SpeedASR, Peel Listen) write capitals and punctuation: after the word.
const MARKS: [&str; 5] = ["<cap>", "<upp>", "<,>", "<.>", "<?>"];

/// "hey<cap> peel<cap><,>" as "Hey" and "Peel,", each with which written word it came from;
/// None for a word that started in the middle of one.
fn tidy(text: &str) -> Vec<(String, Option<usize>)> {
    let mut out: Vec<(String, Option<usize>)> = Vec::new();
    for (i, mut rest) in text.split_whitespace().enumerate() {
        let mut from = Some(i);
        while !rest.is_empty() {
            if let Some(mark) = MARKS.iter().find(|m| rest.starts_with(**m)) {
                rest = &rest[mark.len()..];
                let Some((word, _)) = out.last_mut() else { continue };
                match *mark {
                    "<upp>" => *word = word.to_uppercase(),
                    "<cap>" => {
                        if let Some(at) = word.find(char::is_alphabetic) {
                            let first = word[at..].chars().next().unwrap();
                            word.replace_range(at..at + first.len_utf8(), &first.to_uppercase().to_string());
                        }
                    }
                    _ => word.push_str(&mark[1..2]),
                }
                continue;
            }
            let end = MARKS.iter().filter_map(|m| rest.find(m)).min().unwrap_or(rest.len());
            out.push((rest[..end].to_string(), from.take()));
            rest = &rest[end..];
        }
    }
    out
}

/// Each written word with the time of the token its first letter came from. None unless
/// the tokens spell the text exactly, so a time is never guessed.
fn word_times(text: &str, tokens: &[String], times: &[f32]) -> Option<Vec<(String, f32)>> {
    if tokens.is_empty() || tokens.len() != times.len() || times.iter().any(|t| !t.is_finite()) {
        return None;
    }
    let mut letters = tokens
        .iter()
        .zip(times)
        .flat_map(|(token, t)| token.chars().filter(|c| !c.is_whitespace() && *c != '▁').map(move |c| (c, *t)));
    let mut words = Vec::new();
    for word in text.split_whitespace() {
        let mut start = None;
        for c in word.chars() {
            let (letter, t) = letters.next()?;
            if letter != c {
                return None;
            }
            start.get_or_insert(t);
        }
        words.push((word.to_string(), start?));
    }
    letters.next().is_none().then_some(words)
}

fn decode(recognizer: &Recognizer, rate: u32, samples: &[f32], pad: f32) -> Heard {
    let silence = vec![0.0; (rate as f32 * pad) as usize];
    let at = -(silence.len() as f32 / rate as f32);
    match recognizer {
        Recognizer::Offline(r, least) => {
            let stream = r.create_stream();
            stream.accept_waveform(rate as i32, &silence);
            stream.accept_waveform(rate as i32, samples);
            let short = ((least * rate as f32) as usize).saturating_sub(samples.len() + silence.len());
            stream.accept_waveform(rate as i32, &vec![0.0; silence.len().max(short)]);
            r.decode(&stream);
            stream.get_result().map(|r| Heard::new(&r.text, &r.tokens, r.timestamps.as_deref(), at)).unwrap_or_default()
        }
        Recognizer::Streaming(r, timed) => {
            let stream = r.create_stream();
            stream.accept_waveform(rate as i32, &silence);
            stream.accept_waveform(rate as i32, samples);
            // A second of quiet flushes the last words through the model's lookahead.
            stream.accept_waveform(rate as i32, &vec![0.0; rate as usize]);
            stream.input_finished();
            while r.is_ready(&stream) {
                r.decode(&stream);
            }
            let times = |t: Option<Vec<f32>>| t.filter(|_| *timed);
            r.get_result(&stream).map(|r| Heard::new(&r.text, &r.tokens, times(r.timestamps).as_deref(), at)).unwrap_or_default()
        }
    }
}

/// As Heyra's engine.rs: pieces of about 15 seconds, each cut at the quietest moment
/// in the 5 seconds before, and 0.3 s of silence either side of each.
fn as_app(recognizer: &Recognizer, rate: u32, samples: &[f32]) -> Heard {
    const PIECE_SECS: f32 = 15.0;
    const LOOK_BACK_SECS: f32 = 5.0;
    const PAD_SECS: f32 = 0.3;
    let piece = (PIECE_SECS * rate as f32) as usize;
    let mut parts: Vec<(Heard, f32)> = Vec::new();
    let seconds = |i: usize| i as f32 / rate as f32;
    let mut start = 0;
    while samples.len() - start > piece + piece / 2 {
        let cut = quietest(samples, start + piece - (LOOK_BACK_SECS * rate as f32) as usize, start + piece, rate);
        parts.push((decode(recognizer, rate, &samples[start..cut], PAD_SECS), seconds(start)));
        start = cut;
    }
    parts.push((decode(recognizer, rate, &samples[start..], PAD_SECS), seconds(start)));
    parts.retain(|(p, _)| !p.text.is_empty());
    let text = parts.iter().map(|(p, _)| p.text.as_str()).collect::<Vec<_>>().join(" ");
    // Every piece's words, each from where the piece starts; none unless all have them.
    let words: Option<Vec<Vec<(String, f32)>>> =
        parts.into_iter().map(|(p, at)| Some(p.words?.into_iter().map(|(w, t)| (w, (t + at).max(at))).collect())).collect();
    Heard { text, words: words.map(|w| w.concat()).filter(|w| !w.is_empty()) }
}

/// Your own voice says nothing of where a model's other results were run, so a run of only that
/// leaves their details (machine, load time) as they were.
fn only_own_voice<'a>(mut sets: impl Iterator<Item = &'a str>) -> bool {
    sets.all(|s| s == MY_VOICE)
}

fn quietest(samples: &[f32], from: usize, to: usize, rate: u32) -> usize {
    let window = (rate / 10) as usize;
    (from..to.saturating_sub(window))
        .step_by(window / 4)
        .min_by(|&a, &b| {
            let energy = |i: usize| samples[i..i + window].iter().map(|x| x * x).sum::<f32>();
            energy(a).total_cmp(&energy(b))
        })
        .map_or(to, |i| i + window / 2)
}

/// A model loaded: most run on a whole piece at once; streaming ones (Nemotron) hear it
/// as it comes, the way they'd run live.
enum Recognizer {
    /// With the least seconds of audio it can take, made up with quiet.
    Offline(OfflineRecognizer, f32),
    /// And whether its word times can be believed.
    Streaming(OnlineRecognizer, bool),
}

/// The model in a folder, any kind the bench knows, its size in MB, and whether it has to be told the language.
fn load(dir: &Path, opts: &Opts, language: &str) -> (Recognizer, f32, bool) {
    let found = kind::inspect(dir).unwrap_or_else(|e| die(&format!("Can't run this yet: {e}.")));
    let mb = files_mb(dir, &found);
    if found.streaming {
        let pick = |part: &str| kind::pick(&found.files, part).map(|n| dir.join(n).to_string_lossy().into_owned());
        let mut config = OnlineRecognizerConfig::default();
        let m = &mut config.model_config;
        match found.kind {
            Kind::NemoCtc => m.nemo_ctc.model = pick(""),
            Kind::ZipformerCtc => m.zipformer2_ctc.model = pick(""),
            _ => {
                m.transducer =
                    OnlineTransducerModelConfig { encoder: pick("encoder"), decoder: pick("decoder"), joiner: pick("joiner") }
            }
        }
        m.tokens = tokens(dir, &found);
        m.num_threads = opts.threads;
        m.provider = Some(opts.provider.clone());
        config.decoding_method = Some("greedy_search".into());
        config.enable_endpoint = false;
        let r = OnlineRecognizer::create(&config).unwrap_or_else(|| die("couldn't load the streaming model"));
        // Streaming CTC counts fewer frames than it hears, so its times fall seconds behind.
        let timed = !matches!(found.kind, Kind::NemoCtc | Kind::ZipformerCtc);
        return (Recognizer::Streaming(r, timed), mb, false);
    }
    let r = OfflineRecognizer::create(&model_config(dir, &found, opts, language)).unwrap_or_else(|| die("couldn't load the model"));
    // Zipformer fails on less than about a second.
    let least = if matches!(found.kind, Kind::Zipformer | Kind::ZipformerCtc) { 1.0 } else { 0.0 };
    (Recognizer::Offline(r, least), mb, matches!(found.kind, Kind::Whisper | Kind::Canary | Kind::Cohere))
}

/// This computer's processor: what speeds depend on, and all a shared result should say of the
/// computer. Never its name, which can be a person's.
pub fn machine() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| tidy_processor(&processor().unwrap_or_default())).clone()
}

#[cfg(windows)]
fn processor() -> Option<String> {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW: the app asks too, and has no console.
    let asked = std::process::Command::new("reg")
        .args(["query", r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0", "/v", "ProcessorNameString"])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    String::from_utf8_lossy(&asked.stdout).split_once("REG_SZ").map(|(_, name)| name.to_string())
}

#[cfg(target_os = "macos")]
fn processor() -> Option<String> {
    let asked = std::process::Command::new("sysctl").args(["-n", "machdep.cpu.brand_string"]).output().ok()?;
    String::from_utf8(asked.stdout).ok()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn processor() -> Option<String> {
    let info = fs::read_to_string("/proc/cpuinfo").ok()?;
    info.lines().find(|l| l.starts_with("model name"))?.split_once(':').map(|(_, name)| name.to_string())
}

/// "Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz" is an Intel Core i7-9700K.
fn tidy_processor(name: &str) -> String {
    let name = name.replace("(R)", "").replace("(TM)", "");
    let words = name.split('@').next().unwrap_or_default().split_whitespace();
    words.filter(|w| !["CPU", "Processor"].contains(w) && !w.ends_with("-Core")).collect::<Vec<_>>().join(" ")
}

/// Held for as long as this process runs a model: two at once would slow each other, and the
/// speeds would be wrong. The system lets go of it if the process dies.
fn one_at_a_time() {
    static TURN: std::sync::OnceLock<fs::File> = std::sync::OnceLock::new();
    let Ok(file) = fs::File::create(std::env::temp_dir().join("heyra-bench.lock")) else { return };
    if file.try_lock().is_err() {
        eprintln!("waiting for another model to finish");
        let _ = file.lock();
    }
    let _ = TURN.set(file);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_run_keeps_the_details_of_other_results() {
        assert!(only_own_voice(["my-voice"].into_iter()));
        assert!(!only_own_voice(["my-voice", "ami"].into_iter()));
        assert!(!only_own_voice(["librispeech-clean"].into_iter()));
    }

    #[test]
    fn a_processor_reads_well() {
        assert_eq!(super::tidy_processor("    AMD Ryzen 7 5800X3D 8-Core Processor           \r\n"), "AMD Ryzen 7 5800X3D");
        assert_eq!(super::tidy_processor("Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz"), "Intel Core i7-9700K");
        assert_eq!(super::tidy_processor("Apple M4 Pro\n"), "Apple M4 Pro");
        let name = std::env::var("COMPUTERNAME").unwrap_or("no name".into());
        assert!(!super::machine().is_empty() && !super::machine().contains(&name));
    }

    #[test]
    fn times_only_when_the_tokens_spell_the_text() {
        let t = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let words = word_times("Hello, world é", &t(&["▁He", "llo", ",", " wor", "ld", " ", "é"]), &[0.1, 0.2, 0.3, 0.5, 0.6, 0.7, 0.8]);
        assert_eq!(words.unwrap(), [("Hello,".into(), 0.1), ("world".into(), 0.5), ("é".into(), 0.8)]);
        assert!(word_times("Hello", &t(&["He", "llo"]), &[0.1]).is_none());
        assert!(word_times("Hello", &t(&["hel", "lo"]), &[0.1, 0.2]).is_none());
        assert!(word_times("Hello", &t(&["Hello", " you"]), &[0.1, 0.2]).is_none());
        assert!(word_times("", &[], &[]).is_none());
    }

    #[test]
    fn marks_after_words() {
        let t = |s: &str| tidy(s).into_iter().map(|(w, i)| format!("{w}{}", i.map_or("-".into(), |i| i.to_string()))).collect::<Vec<_>>().join(" ");
        assert_eq!(t("hey<cap> peel<cap><,> i'm<cap> us<upp> ok <.>"), "Hey0 Peel,1 I'm2 US3 ok.4");
        assert_eq!(t("<cap> a<cap>b"), "A1 b-");
    }

    #[test]
    fn never_runs_a_language_a_model_is_not_made_for() {
        let s = |t: &str| t.split(' ').map(String::from).collect::<Vec<_>>();
        let english = s("en");
        assert_eq!(made_for("m", Some(&s("en de")), &s("ami fleurs-de fleurs-fr")).unwrap(), ["ami", "fleurs-de"]);
        assert_eq!(made_for("m", Some(&english), &s("fleurs-de")).unwrap_err(), "m isn't made for German");
        assert!(made_for("m", None, &s("fleurs-de")).unwrap_err().contains("--speaks de"));
        assert_eq!(made_for("m", None, &s("ami")).unwrap(), ["ami"]);
        assert!(made_for("m", None, &[]).unwrap().is_empty());
    }

    #[test]
    fn my_voice_is_never_shareable() {
        let data = std::env::temp_dir().join(format!("heyra-bench-sets-{}", std::process::id()));
        for set in ["ami", "fleurs-de", super::MY_VOICE] {
            std::fs::create_dir_all(data.join(set)).unwrap();
        }
        // Nor are other languages among the English sets.
        assert_eq!(super::sets(&data).len(), 2);
        assert_eq!(super::shareable_sets(&data), ["ami"]);
        std::fs::remove_dir_all(&data).unwrap();
    }
}
