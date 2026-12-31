//! Test clips from Hugging Face's datasets API: an even sample of each Open ASR
//! Leaderboard English set, and DisfluencySpeech with both of its transcripts.
//! Each set lands in data/<set>/ as <n>.wav files and a refs.jsonl.
//!
//! And, much bigger, every clip of the sets the leaderboard averages today, from the
//! Hub's own files into data-full/<set>/.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;
use parquet::schema::types::Type as SchemaType;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{languages, leaderboard, standard};

const API: &str = "https://datasets-server.huggingface.co";
const LEADERBOARD: &str = "hf-audio/open-asr-leaderboard";

pub struct Set {
    /// Folder name under data/, and the column in the report.
    pub name: &'static str,
    pub title: &'static str,
    dataset: &'static str,
    config: &'static str,
    split: &'static str,
    /// The column holding the reference, and one holding a cleaned-up reference.
    text: &'static str,
    clean: Option<&'static str>,
}

const fn board(name: &'static str, title: &'static str, config: &'static str, split: &'static str) -> Set {
    Set { name, title, dataset: LEADERBOARD, config, split, text: "text", clean: None }
}

/// A sample of the seven English sets the leaderboard averaged until late 2026, as Underdog
/// and NVIDIA report them, then DisfluencySpeech. `FULL` has today's.
pub const SETS: [Set; 8] = [
    board("librispeech-clean", "Audiobooks", "librispeech", "test.clean"),
    board("librispeech-other", "Audiobooks, harder", "librispeech", "test.other"),
    board("ami", "Meetings", "ami_cleaned", "test"),
    board("earnings22", "Earnings calls", "earnings22", "test"),
    board("gigaspeech", "Podcasts and YouTube", "gigaspeech_cleaned", "test"),
    board("spgispeech", "Finance calls", "spgispeech", "test"),
    board("voxpopuli", "Parliament", "voxpopuli_cleaned_aa", "test"),
    Set {
        name: "disfluency",
        title: "Off the cuff",
        dataset: "amaai-lab/DisfluencySpeech",
        config: "default",
        split: "test",
        text: "transcript_a",
        clean: Some("transcript_c"),
    },
];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Ref {
    pub file: String,
    pub text: String,
    /// The same clip with "um", restarts and repeats taken out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean: Option<String>,
}

fn get(url: &str) -> Result<Value, String> {
    serde_json::from_str(&fetch_text(url)?).map_err(|e| e.to_string())
}

pub(crate) fn fetch_text(url: &str) -> Result<String, String> {
    for attempt in 0..5 {
        match ureq::get(url).call() {
            Ok(response) => return response.into_body().read_to_string().map_err(|e| e.to_string()),
            Err(ureq::Error::StatusCode(429)) => std::thread::sleep(std::time::Duration::from_secs(10 << attempt)),
            Err(e) if attempt < 4 => {
                eprintln!("  retrying: {e}");
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(e) => return Err(format!("couldn't reach Hugging Face ({e})")),
        }
    }
    Err("Hugging Face is turning us away for asking too often: try again later".into())
}

fn rows(set: &Set) -> Result<u64, String> {
    let url = format!("{API}/size?dataset={}", set.dataset);
    let size = get(&url)?;
    size["size"]["splits"]
        .as_array()
        .and_then(|splits| splits.iter().find(|s| s["config"] == set.config && s["split"] == set.split))
        .and_then(|s| s["num_rows"].as_u64())
        .ok_or_else(|| format!("no size for {}", set.name))
}

/// `per_set` clips from each set, spread evenly over it, in runs of a few.
pub fn fetch(data: &Path, per_set: u64, only: &[String]) -> Result<(), String> {
    for set in SETS.iter().filter(|s| only.is_empty() || only.iter().any(|o| o == s.name)) {
        let dir = data.join(set.name);
        let refs_path = dir.join("refs.jsonl");
        if refs_path.is_file() {
            eprintln!("{}: already here", set.name);
            continue;
        }
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let total = rows(set)?;
        let want = per_set.min(total);
        let run = 10.min(want);
        let runs = want.div_ceil(run);
        let mut refs = Vec::new();
        for r in 0..runs {
            let offset = total * r / runs;
            let url = format!(
                "{API}/rows?dataset={}&config={}&split={}&offset={offset}&length={run}",
                set.dataset, set.config, set.split
            );
            for row in get(&url)?["rows"].as_array().cloned().unwrap_or_default() {
                let row = &row["row"];
                let Some(src) = row["audio"][0]["src"].as_str() else { continue };
                let text = row[set.text].as_str().unwrap_or_default().trim().to_string();
                if text.is_empty() {
                    continue;
                }
                let file = format!("{:04}.wav", refs.len());
                let mut audio = Vec::new();
                ureq::get(src)
                    .call()
                    .map_err(|e| e.to_string())?
                    .into_body()
                    .into_reader()
                    .read_to_end(&mut audio)
                    .map_err(|e| e.to_string())?;
                fs::write(dir.join(&file), audio).map_err(|e| e.to_string())?;
                let clean = set.clean.and_then(|c| row[c].as_str()).map(|s| s.trim().to_string());
                refs.push(Ref { file, text, clean });
            }
            eprint!("\r{}: {} of {want}   ", set.name, refs.len());
        }
        eprintln!();
        let mut out = fs::File::create(&refs_path).map_err(|e| e.to_string())?;
        for r in &refs {
            writeln!(out, "{}", serde_json::to_string(r).unwrap()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// A set's references: refs.jsonl, or for a folder of your own clips, a .txt
/// beside each .wav with what was said.
pub fn load_refs(dir: &Path) -> Vec<Ref> {
    if let Ok(lines) = fs::read_to_string(dir.join("refs.jsonl")) {
        return lines.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    }
    let mut refs: Vec<Ref> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|f| f.ends_with(".wav"))
        .filter_map(|file| {
            let text = fs::read_to_string(dir.join(file.replace(".wav", ".txt"))).ok()?;
            Some(Ref { file, text: text.trim().to_string(), clean: None })
        })
        .collect();
    refs.sort_by(|a, b| a.file.cmp(&b.file));
    refs
}

/// Whether a line may be put in front of someone unasked. The public sets have old novels' slurs, swearing
/// and worse in them: those clips still count in every score, but no screen or page picks them to show.
pub fn fit_to_show(text: &str) -> bool {
    const STARTS: [&str; 10] = ["negro", "nigg", "darkie", "fuck", "motherfuck", "bitch", "whore", "cunt", "goddamn", "rapist"];
    const WHOLE: [&str; 6] = ["shit", "shitty", "bullshit", "rape", "raped", "raping"];
    let text = text.to_lowercase();
    !text.split(|c: char| !c.is_alphanumeric()).any(|w| WHOLE.contains(&w) || STARTS.iter().any(|s| w.starts_with(s)))
}

// ---- the whole sets ----

/// A set in full, at the version the leaderboard pins.
#[derive(Debug)]
pub struct Full {
    /// Folder name under data-full/, and the column in the report.
    pub name: &'static str,
    pub title: &'static str,
    repo: &'static str,
    pub(crate) revision: &'static str,
    pub(crate) folder: &'static str,
    pub clips: u64,
    /// The download, and about what the clips take on disk. Getting them needs a gigabyte
    /// more for a while.
    pub bytes: u64,
    /// Seconds of speech.
    pub secs: u64,
}

const fn full(name: &'static str, title: &'static str, folder: &'static str, clips: u64, bytes: u64, secs: u64) -> Full {
    Full { name, title, repo: LEADERBOARD, revision: "de79e57adf9983993bcc72586d7313460825f5eb", folder, clips, bytes, secs }
}

/// The public sets in the leaderboard's default average since its version of 23 December
/// 2026: LibriSpeech is out, URGENT 2024 and Monsoon are in, and the earnings calls are
/// six whole calls cut into pieces. Its average also counts two private sets nobody can
/// download, so an average over these is close to the leaderboard's but not the same thing.
pub const FULL: [Full; 7] = [
    full("ami", "Meetings", "ami_cleaned", 7805, 1_848_264_937, 28_728),
    Full {
        name: "earnings22-chunked",
        title: "Earnings calls",
        repo: "ArtificialAnalysis/Earnings22-Cleaned-AA-chunked",
        revision: "27f7d0056d593231974a752ce03c1e965da69b3f",
        folder: "audio",
        clips: 341,
        bytes: 220_845_008,
        secs: 6_901,
    },
    full("gigaspeech", "Podcasts and YouTube", "gigaspeech_cleaned", 18768, 4_052_928_435, 126_515),
    full("spgispeech", "Finance calls", "spgispeech", 39341, 11_377_636_910, 360_008),
    full("urgent2024", "Noisy recordings", "urgent2024", 1000, 370_926_805, 6_929),
    Full {
        name: "monsoon",
        title: "Indian English",
        repo: "VoiceArena/MonsoonASR-Open-ASR-leaderboard-en-IN",
        revision: "bc1da7b42ef6e2853123c97bf6d22067e4802d11",
        folder: "data",
        clips: 2102,
        bytes: 1_569_434_599,
        secs: 20_248,
    },
    full("voxpopuli", "Parliament", "voxpopuli_cleaned_aa", 628, 377_880_242, 7_122),
];

/// Where the earnings calls' transcripts are, one for each whole call.
const CALLS: &str = "https://huggingface.co/datasets/ArtificialAnalysis/Earnings22-Cleaned-AA/resolve/5999936ee3d8d3cde160e3c65a8cc6ff5b7c5276/earnings22_cleaned_aa_v1.jsonl";

/// A long recording cut into clips, with one transcript for the whole of it.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Session {
    pub id: String,
    pub text: String,
    /// Its clips, in the order they were said.
    pub files: Vec<String>,
}

/// A set's long recordings, for sets that have them; their clips' own refs are empty.
pub fn load_sessions(dir: &Path) -> Vec<Session> {
    let lines = fs::read_to_string(dir.join("sessions.jsonl")).unwrap_or_default();
    lines.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// A set's name in words.
pub fn title(name: &str) -> Option<&'static str> {
    if let Some(l) = languages::of_set(name) {
        return Some(l.name);
    }
    let quick = SETS.iter().map(|s| (s.name, s.title));
    quick.chain(FULL.iter().map(|s| (s.name, s.title))).find(|(n, _)| *n == name).map(|(_, t)| t)
}

/// A file on the Hub.
struct Remote {
    url: String,
    path: String,
    size: u64,
    sha256: Option<String>,
}

/// How far a set has got: whole files unpacked, and the rows and clips that were in them.
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Progress {
    pub revision: String,
    files: usize,
    pub rows: u64,
    clips: usize,
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Every clip of the leaderboard's public sets, into data-full/<set>/. Stops and resumes
/// where it left off; a set has no refs.jsonl, and so isn't run or scored, until all of it
/// is here. `pieces` stops after that many files of each set. `progress` hears each set's
/// bytes so far.
pub fn fetch_full(data: &Path, only: &[String], pieces: Option<usize>, progress: &mut dyn FnMut(&Full, u64)) -> Result<(), String> {
    if let Some(unknown) = only.iter().find(|o| FULL.iter().all(|s| s.name != *o)) {
        return Err(format!("no full set {unknown}: there's {}", FULL.map(|s| s.name).join(", ")));
    }
    for set in FULL.iter().filter(|s| only.is_empty() || only.iter().any(|o| o == s.name)) {
        let dir = data.join(set.name);
        if dir.join("refs.jsonl").is_file() {
            eprintln!("{}: already here", set.name);
            continue;
        }
        fs::create_dir_all(&dir).map_err(text)?;
        let files = remote_files(set)?;
        let left = set.bytes.saturating_sub(standard::on_disk(set, &dir)) + standard::SPARE;
        if let Some(free) = standard::free(&dir).filter(|&free| pieces.is_none() && free < left) {
            let gb = |b: u64| b as f64 / 1e9;
            return Err(format!("{} needs {:.1} GB free and there's {:.1} GB", set.title, gb(left), gb(free)));
        }
        let mut progress = |done: u64| progress(set, done);
        let whole = if set.folder == "audio" { fetch_calls(set, &dir, &files, pieces, &mut progress)? } else { fetch_shards(set, &dir, &files, pieces, &mut progress)? };
        if whole {
            fs::rename(dir.join("refs.part.jsonl"), dir.join("refs.jsonl")).map_err(text)?;
            let _ = fs::remove_file(dir.join("progress.json"));
            eprintln!("{}: done, {} clips", set.name, load_refs(&dir).len());
        } else {
            eprintln!("{}: stopped part way, run it again for the rest", set.name);
        }
    }
    Ok(())
}

fn remote_files(set: &Full) -> Result<Vec<Remote>, String> {
    let (repo, revision) = (set.repo, set.revision);
    let list = get(&format!("https://huggingface.co/api/datasets/{repo}/tree/{revision}/{}", set.folder))?;
    let mut files: Vec<Remote> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let path = f["path"].as_str()?.to_string();
            Some(Remote {
                url: format!("https://huggingface.co/datasets/{repo}/resolve/{revision}/{path}"),
                size: f["size"].as_u64()?,
                sha256: f["lfs"]["oid"].as_str().map(str::to_string),
                path,
            })
        })
        .filter(|f| f.path.ends_with(".parquet") || f.path.ends_with(".wav"))
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    if bytes != set.bytes {
        return Err(format!("{}: the Hub lists {bytes} bytes, not {}", set.name, set.bytes));
    }
    Ok(files)
}

/// The leaderboard's Parquet files, one at a time: down, checked, unpacked, deleted.
fn fetch_shards(set: &Full, dir: &Path, files: &[Remote], pieces: Option<usize>, progress: &mut dyn FnMut(u64)) -> Result<bool, String> {
    let (state, part, shard) = (dir.join("progress.json"), dir.join("refs.part.jsonl"), dir.join("shard.parquet"));
    let mut at: Progress = fs::read_to_string(&state).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    // Written whole or not at all.
    let save = |at: &Progress| -> Result<(), String> {
        let next = dir.join("progress.next.json");
        fs::write(&next, serde_json::to_string(at).unwrap()).map_err(text)?;
        fs::rename(&next, &state).map_err(text)
    };
    let mut lines: Vec<String> = fs::read_to_string(&part).unwrap_or_default().lines().map(str::to_string).collect();
    if at.revision != set.revision || lines.len() < at.clips {
        at = Progress { revision: set.revision.into(), ..Default::default() };
        // The half-downloaded file, if any, is from another version.
        let _ = fs::remove_file(part_of(&shard));
        save(&at)?;
    }
    // Refs from a file that was cut short half way through unpacking.
    lines.truncate(at.clips);
    for (i, file) in files.iter().enumerate().skip(at.files) {
        if pieces.is_some_and(|p| i >= p) {
            return Ok(false);
        }
        let before: u64 = files[..i].iter().map(|f| f.size).sum();
        // Stopped while unpacking: it's all here, and only needs checking again.
        if fs::metadata(&shard).is_ok_and(|m| m.len() == file.size) {
            fs::rename(&shard, part_of(&shard)).map_err(text)?;
        }
        download(file, &shard, &format!("{}: file {} of {}", set.name, i + 1, files.len()), &mut |now| progress(before + now))?;
        let (rows, refs) = unpack(&shard, dir, at.clips)?;
        lines.extend(refs.iter().map(|r| serde_json::to_string(r).unwrap()));
        // Whole or not at all: with refs missing, the next try would start the set again.
        let next = dir.join("refs.next.jsonl");
        fs::write(&next, lines.join("\n") + "\n").map_err(text)?;
        fs::rename(&next, &part).map_err(text)?;
        at = Progress { files: i + 1, rows: at.rows + rows, clips: lines.len(), revision: at.revision };
        save(&at)?;
        fs::remove_file(&shard).map_err(text)?;
    }
    if at.rows != set.clips {
        return Err(format!("{}: {} clips arrived, not {}", set.name, at.rows, set.clips));
    }
    Ok(true)
}

/// Writes a Parquet file's clips as <n>.wav from `first` on. Returns its rows, and the refs
/// of those with words in them: the leaderboard leaves the rest out.
fn unpack(shard: &Path, dir: &Path, first: usize) -> Result<(u64, Vec<Ref>), String> {
    let reader = SerializedFileReader::new(fs::File::open(shard).map_err(text)?).map_err(text)?;
    let schema = reader.metadata().file_metadata().schema();
    let wanted = schema.get_fields().iter().filter(|f| matches!(f.name(), "audio" | "text")).cloned().collect();
    let only = SchemaType::group_type_builder(schema.name()).with_fields(wanted).build().map_err(text)?;
    let (mut rows, mut refs) = (0, Vec::new());
    for row in reader.get_row_iter(Some(only)).map_err(text)?.with_batch_size(32) {
        rows += 1;
        let (mut said, mut audio) = (None, None);
        for (name, field) in row.map_err(text)?.into_columns() {
            match field {
                Field::Str(s) if name == "text" => said = Some(s.trim().to_string()),
                Field::Group(g) => {
                    let bytes = g.into_columns().into_iter().find(|(n, _)| n == "bytes");
                    if let Some((_, Field::Bytes(b))) = bytes {
                        audio = Some(b);
                    }
                }
                _ => {}
            }
        }
        let said = said.unwrap_or_default();
        let spoken = leaderboard::words(&said).join(" ");
        if spoken.is_empty() || spoken == "ignore time segment in scoring" {
            continue;
        }
        let audio = audio.ok_or_else(|| format!("clip {rows} of {} has no sound", shard.display()))?;
        if !audio.data().starts_with(b"RIFF") && !audio.data().starts_with(b"fLaC") {
            return Err(format!("clip {rows} of {} isn't WAV or FLAC", shard.display()));
        }
        let file = format!("{:05}.wav", first + refs.len());
        fs::write(dir.join(&file), audio.data()).map_err(text)?;
        refs.push(Ref { file, text: said, clean: None });
    }
    Ok((rows, refs))
}

/// The earnings calls: a WAV for each piece, and each call's transcript in another place.
fn fetch_calls(set: &Full, dir: &Path, files: &[Remote], pieces: Option<usize>, progress: &mut dyn FnMut(u64)) -> Result<bool, String> {
    #[derive(Deserialize)]
    struct Piece {
        parent_id: String,
        chunk_index: usize,
        file_name: String,
    }
    let list = |url: &str| -> Result<Vec<Value>, String> {
        fetch_text(url)?.lines().map(|l| serde_json::from_str(l).map_err(text)).collect()
    };
    let index = format!("https://huggingface.co/datasets/{}/resolve/{}/earnings22_cleaned_aa_chunked_v1.jsonl", set.repo, set.revision);
    let mut order: Vec<Piece> =
        list(&index)?.into_iter().map(|v| serde_json::from_value(v).map_err(text)).collect::<Result<_, _>>()?;
    order.sort_by(|a, b| (&a.parent_id, a.chunk_index).cmp(&(&b.parent_id, b.chunk_index)));
    let mut sessions: Vec<Session> = Vec::new();
    for p in &order {
        if sessions.last().is_none_or(|s| s.id != p.parent_id) {
            sessions.push(Session { id: p.parent_id.clone(), text: String::new(), files: Vec::new() });
        }
        let session = sessions.last_mut().unwrap();
        let known = files.iter().any(|f| f.path.strip_prefix("audio/") == Some(&p.file_name));
        if p.chunk_index != session.files.len() || !known {
            return Err(format!("{}: a piece of call {} is missing", set.name, p.parent_id));
        }
        session.files.push(p.file_name.clone());
    }
    for call in list(CALLS)? {
        if let Some(s) = sessions.iter_mut().find(|s| call["id"] == s.id.as_str()) {
            s.text = call["transcript"].as_str().unwrap_or_default().to_string();
        }
    }
    if order.len() as u64 != set.clips || sessions.iter().any(|s| s.text.is_empty()) {
        return Err(format!("{}: the calls and their transcripts don't match up", set.name));
    }
    let mut before = 0;
    for (i, file) in files.iter().enumerate() {
        if pieces.is_some_and(|p| i >= p) {
            return Ok(false);
        }
        let to = dir.join(&file.path["audio/".len()..]);
        if fs::metadata(&to).is_ok_and(|m| m.len() == file.size) {
            before += file.size;
            continue;
        }
        download(file, &to, &format!("{}: {} of {}", set.name, i + 1, files.len()), &mut |now| progress(before + now))?;
        before += file.size;
    }
    let write = |name: &str, lines: Vec<String>| fs::write(dir.join(name), lines.join("\n") + "\n").map_err(text);
    write("sessions.jsonl", sessions.iter().map(|s| serde_json::to_string(s).unwrap()).collect())?;
    let refs = sessions.iter().flat_map(|s| &s.files).map(|f| Ref { file: f.clone(), text: String::new(), clean: None });
    write("refs.part.jsonl", refs.map(|r| serde_json::to_string(&r).unwrap()).collect())?;
    Ok(true)
}

fn part_of(to: &Path) -> std::path::PathBuf {
    to.with_extension("part")
}

/// The first `size` bytes of a file on the Hub.
pub(crate) fn download_start(url: &str, size: u64, sha256: &str, to: &Path, label: &str) -> Result<(), String> {
    download(&Remote { url: url.into(), path: label.into(), size, sha256: Some(sha256.into()) }, to, label, &mut |_| {})
}

/// A file from the Hub, picking up where an earlier try stopped, checked before it gets its name.
fn download(file: &Remote, to: &Path, label: &str, progress: &mut dyn FnMut(u64)) -> Result<(), String> {
    /// Asked for a piece at a time, so a dead connection can be told from a slow one.
    const PIECE: u64 = 32 << 20;
    let part = part_of(to);
    let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have > file.size {
        fs::remove_file(&part).map_err(text)?;
        have = 0;
    }
    let mut out = fs::OpenOptions::new().create(true).append(true).open(&part).map_err(text)?;
    let mut failed = 0;
    while have < file.size {
        let last = (have + PIECE).min(file.size) - 1;
        let got = ureq::get(&file.url)
            .config()
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .header("Range", format!("bytes={have}-{last}"))
            .call()
            .map_err(text)
            .and_then(|r| if r.status() == 206 { Ok(r) } else { Err(format!("asked for part of it, got {}", r.status())) })
            .and_then(|r| {
                let mut out = Told { to: &mut out, done: have, said: have, total: file.size };
                std::io::copy(&mut r.into_body().into_reader().take(last + 1 - have), &mut out).map_err(text)
            });
        out.flush().map_err(text)?;
        let now = fs::metadata(&part).map_err(text)?.len();
        if let Err(e) = got {
            failed = if now > have { 0 } else { failed + 1 };
            if failed == 6 {
                return Err(format!("{}: {e}", file.path));
            }
            eprintln!("\n  retrying: {e}");
            std::thread::sleep(Duration::from_secs(2 << failed));
        }
        have = now;
        eprint!("\r{label}, {} of {} MB   ", have / 1_000_000, file.size / 1_000_000);
        progress(have);
    }
    eprintln!();
    drop(out);
    if let Some(right) = &file.sha256 {
        let mut hash = Sha256::new();
        std::io::copy(&mut fs::File::open(&part).map_err(text)?, &mut HashWriter(&mut hash)).map_err(text)?;
        let hash: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if hash != *right {
            fs::remove_file(&part).map_err(text)?;
            return Err(format!("{} arrived damaged: run it again", file.path));
        }
    }
    fs::rename(&part, to).map_err(text)
}

/// Reports a download to the app as it's written.
struct Told<'a> {
    to: &'a mut fs::File,
    done: u64,
    said: u64,
    total: u64,
}

impl Write for Told<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.to.write(bytes)?;
        self.done += n as u64;
        if self.done - self.said >= 500_000 || self.done == self.total {
            self.said = self.done;
            crate::downloaded(self.done, self.total);
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

struct HashWriter<'a>(&'a mut Sha256);

impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/clips.parquet: three clips as the Hub packs them, the second with nothing said.
    #[test]
    fn some_lines_are_never_put_on_show() {
        assert!(!fit_to_show("the wooden statue of a Negro boy"));
        assert!(!fit_to_show("that's a big fucking mental leap"));
        assert!(!fit_to_show("raped them and"));
        assert!(fit_to_show("a field of rapeseed, the shiitake and a grape"));
        assert!(fit_to_show("come come said holmes kindly it is human to err"));
    }

    #[test]
    fn unpacks_a_shard() {
        let shard = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/clips.parquet");
        let dir = std::env::temp_dir().join(format!("heyra-bench-unpack-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (rows, refs) = unpack(&shard, &dir, 7).unwrap();
        assert_eq!(rows, 3);
        assert_eq!(refs.iter().map(|r| (r.file.as_str(), r.text.as_str())).collect::<Vec<_>>(), [("00007.wav", "Hello there."), ("00008.wav", "Goodbye.")]);
        assert_eq!(crate::read_audio(&dir.join("00008.wav")).unwrap().0.len(), 480);
        fs::remove_dir_all(&dir).unwrap();
    }
}
