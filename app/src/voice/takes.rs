//! The passages, and your recordings of them: data/my-voice/<n>.wav and refs.jsonl, the same
//! shape as any other set of clips, so the engine runs them like any other.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use bench_core::fetch::{self, Ref};
use serde::Deserialize;

/// The set's name, for its folder and its results.
pub const SET: &str = "my-voice";

#[derive(Deserialize)]
pub struct Passage {
    pub title: String,
    pub how: String,
    pub text: String,
}

pub fn passages() -> Vec<Passage> {
    serde_json::from_str(include_str!("../passages.json")).expect("passages.json")
}

pub fn file(n: usize) -> String {
    format!("{}.wav", n + 1)
}

fn dir(root: &Path) -> PathBuf {
    root.join("data").join(SET)
}

/// The references whose recordings are really there and still match what we ask people to read.
fn kept(root: &Path, passages: &[Passage]) -> Vec<(usize, Ref)> {
    let refs = fetch::load_refs(&dir(root));
    let find = |(n, p): (usize, &Passage)| {
        let r = refs.iter().find(|r| r.file == file(n) && r.text == p.text)?;
        dir(root).join(&r.file).is_file().then(|| (n, r.clone()))
    };
    passages.iter().enumerate().filter_map(find).collect()
}

/// Which passages have a recording.
pub fn load(root: &Path, passages: &[Passage]) -> Vec<bool> {
    let kept = kept(root, passages);
    (0..passages.len()).map(|n| kept.iter().any(|(k, _)| *k == n)).collect()
}

pub fn read(root: &Path, n: usize) -> Result<(Vec<f32>, u32), String> {
    bench_core::read_audio(&dir(root).join(file(n)))
}

/// Keep a take: 16-bit mono, at the rate it was recorded. What models made of the
/// recordings before is dropped, because it no longer describes them.
pub fn save(root: &Path, passages: &[Passage], n: usize, samples: &[f32], rate: u32) -> Result<(), String> {
    let dir = dir(root);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut refs = kept(root, passages);
    delete_results(root)?;
    write(&dir.join(file(n)), &wav(samples, rate)?)?;
    refs.retain(|(k, _)| *k != n);
    refs.push((n, Ref { file: file(n), text: passages[n].text.clone(), clean: None }));
    refs.sort_by_key(|(k, _)| *k);
    let lines: String = refs.iter().map(|(_, r)| serde_json::to_string(r).unwrap() + "\n").collect();
    write(&dir.join("refs.jsonl"), lines.as_bytes())
}

fn wav(samples: &[f32], rate: u32) -> Result<Vec<u8>, String> {
    let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut out = Cursor::new(Vec::new());
    let mut writer = hound::WavWriter::new(&mut out, spec).map_err(|e| e.to_string())?;
    for x in samples {
        writer.write_sample((x.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// All of it or none of it: written aside, then renamed into place.
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let part = path.with_extension("part");
    let mut file = fs::File::create(&part).map_err(|e| e.to_string())?;
    file.write_all(bytes).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(&part, path).map_err(|e| e.to_string())
}

/// Every model's transcripts of these recordings.
fn delete_results(root: &Path) -> Result<(), String> {
    for entry in fs::read_dir(root.join("results")).into_iter().flatten().flatten() {
        remove(&entry.path().join(format!("{SET}.jsonl")))?;
    }
    Ok(())
}

/// The recordings, their references and every transcript of them, gone from the disk.
pub fn delete_all(root: &Path) -> Result<(), String> {
    delete_results(root)?;
    let dir = dir(root);
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "wav" || e == "part" || e == "jsonl") {
            remove(&path)?;
        }
    }
    // Only if that emptied it: anything else in there isn't ours to delete.
    let _ = fs::remove_dir(&dir);
    Ok(())
}

fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::pretend_speech;

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("heyra-bench-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        root
    }

    #[test]
    fn passages_are_a_comfortable_length() {
        let passages = passages();
        assert_eq!(passages.len(), 8);
        for p in &passages {
            let words = p.text.split_whitespace().count();
            assert!((20..=40).contains(&words), "{}: {words}", p.title);
            assert!(!p.text.contains(['\u{2014}', '\u{2013}']));
        }
    }

    #[test]
    fn a_take_comes_back_as_a_normal_set() {
        let (root, passages) = (root("takes"), passages());
        let sound = pretend_speech(1.5, 44_100);
        // Recorded out of order, listed in order.
        save(&root, &passages, 4, &sound, 44_100).unwrap();
        save(&root, &passages, 1, &sound, 44_100).unwrap();
        let library = bench_core::store::Library::load(&root);
        let set = library.set(SET).unwrap();
        assert_eq!(set.refs.iter().map(|r| r.file.as_str()).collect::<Vec<_>>(), ["2.wav", "5.wav"]);
        assert_eq!(set.refs[0].text, passages[1].text);
        let (back, rate) = read(&root, 4).unwrap();
        assert_eq!((back.len(), rate), (sound.len(), 44_100));
        assert!(back.iter().zip(&sound).all(|(a, b)| (a - b).abs() < 0.0001));
        // A reference whose recording has gone doesn't count.
        fs::remove_file(set.dir.join("2.wav")).unwrap();
        assert_eq!(load(&root, &passages).iter().filter(|k| **k).count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_new_take_drops_old_transcripts_and_deleting_leaves_nothing_of_you() {
        let (root, passages) = (root("delete"), passages());
        let model = root.join("results/some-model");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("my-voice.jsonl"), "{}").unwrap();
        fs::write(model.join("ami.jsonl"), "{}").unwrap();
        save(&root, &passages, 0, &[0.1; 100], 16_000).unwrap();
        assert!(!model.join("my-voice.jsonl").exists());
        fs::write(model.join("my-voice.jsonl"), "{}").unwrap();
        delete_all(&root).unwrap();
        assert!(!root.join("data/my-voice").exists());
        assert!(!model.join("my-voice.jsonl").exists());
        assert!(model.join("ami.jsonl").exists());
        // Nothing there is fine too.
        delete_all(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}
