//! Builds core/starter/pack.tar.bz2, the examples inside the program, from starter/clips.jsonl:
//!
//!   cargo run --release -p bench-core --example starter -- <root> <work folder> [<name>=<model folder> ...]
//!
//! <root> has data/ as `fetch --per-set 100` left it. The clips go to the work folder, the
//! models are run on them there as Heyra runs them, and what may be passed on is packed up.
//! AMI's transcripts in clips.jsonl were checked to be the corpus's own, not a corrected version.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bench_core::fetch::{Ref, load_refs};
use bench_core::{Meta, Take, read_audio, starter};
use serde::Deserialize;

/// The ones Heyra offers, so anyone hearing these can get the same.
const MODELS: [&str; 4] = ["fluid-speech-mini", "bark-3.0-clean", "parakeet-v3-rebuilt", "parakeet-v2"];

#[derive(Deserialize)]
struct Clip {
    set: String,
    from: String,
    text: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, work, folders @ ..] = &args[..] else { panic!("starter <root> <work folder> [<name>=<model folder> ...]") };
    let (root, work) = (Path::new(root), PathBuf::from(work));
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("starter");
    for old in ["data", "results"] {
        let _ = fs::remove_dir_all(work.join(old));
    }

    let mut refs: BTreeMap<String, Vec<Ref>> = BTreeMap::new();
    for line in fs::read_to_string(here.join("clips.jsonl")).unwrap().lines() {
        let clip: Clip = serde_json::from_str(line).unwrap();
        assert!(starter::licence(&clip.set).is_some(), "{} may not be passed on", clip.set);
        let from = root.join("data").join(&clip.set);
        let same = load_refs(&from).iter().any(|r| r.file == clip.from && r.text == clip.text);
        assert!(same, "{} {} is another clip now", clip.set, clip.from);
        let list = refs.entry(clip.set.clone()).or_default();
        // Not a name a real clip has.
        let file = format!("example-{}.wav", list.len() + 1);
        let to = work.join("data").join(&clip.set);
        fs::create_dir_all(&to).unwrap();
        let (samples, rate) = read_audio(&from.join(&clip.from)).unwrap();
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut wav = hound::WavWriter::create(to.join(&file), spec).unwrap();
        samples.iter().for_each(|s| wav.write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).unwrap());
        wav.finalize().unwrap();
        list.push(Ref { file, text: clip.text, clean: None });
    }
    for (set, refs) in &refs {
        lines(&work.join("data").join(set).join("refs.jsonl"), refs);
    }

    for model in MODELS {
        let mut run = vec!["run".to_string(), model.into()];
        run.extend(folders.iter().filter_map(|f| f.strip_prefix(&format!("{model}="))).map(String::from));
        run.extend(["--root".into(), work.display().to_string()]);
        bench_core::main(run);
        // Nothing about the computer that made it, its speed included.
        let dir = work.join("results").join(model);
        let meta: Meta = serde_json::from_str(&fs::read_to_string(dir.join("model.json")).unwrap()).unwrap();
        let meta = Meta { dir: String::new(), machine: String::new(), load_secs: 0.0, ..meta };
        fs::write(dir.join("model.json"), serde_json::to_string_pretty(&meta).unwrap()).unwrap();
        for set in refs.keys() {
            let path = dir.join(format!("{set}.jsonl"));
            let takes = fs::read_to_string(&path).unwrap();
            let takes = takes.lines().map(|l| Take { took: 0.0, ..serde_json::from_str(l).unwrap() });
            lines(&path, &takes.collect::<Vec<_>>());
        }
    }

    let file = fs::File::create(here.join("pack.tar.bz2")).unwrap();
    let mut pack = tar::Builder::new(bzip2::write::BzEncoder::new(file, bzip2::Compression::best()));
    pack.mode(tar::HeaderMode::Deterministic);
    for part in ["data", "results"] {
        pack.append_dir_all(part, work.join(part)).unwrap();
    }
    pack.into_inner().unwrap().finish().unwrap();
    println!("{:.1} MB", fs::metadata(here.join("pack.tar.bz2")).unwrap().len() as f32 / 1e6);
}

fn lines<T: serde::Serialize>(to: &Path, list: &[T]) {
    fs::write(to, list.iter().map(|x| serde_json::to_string(x).unwrap() + "\n").collect::<String>()).unwrap();
}
