//! Everything the site's bench page shows, as one JSON file: each model's size, speed
//! and words wrong per set, and the clips where the models differ most, each take
//! lined up word by word against what was said.

use std::fs;
use std::path::Path;

use serde::Serialize;

use crate::fetch::{self, Ref};
use crate::report::{load_takes, score};
use crate::wer::{align, errors, normalise, normalise_meant, Op};
use crate::{Meta, Take};

#[derive(Serialize)]
struct Model {
    id: String,
    mb: f32,
    /// Times faster than real time, on 4 CPU threads.
    speed: f32,
    /// Words wrong in 100, per set; "disfluency-meant" against the cleaned-up transcript.
    sets: std::collections::BTreeMap<String, f32>,
    /// The leaderboard sets' average, and the same with fillers ignored.
    average: Option<f32>,
    meant: Option<f32>,
}

#[derive(Serialize)]
struct Clip {
    set: String,
    file: String,
    secs: f32,
    said: String,
    /// Model id, words wrong, the take lined up against what was said.
    takes: Vec<(String, usize, Vec<Op>)>,
}

#[derive(Serialize)]
struct Export {
    clips_scored: usize,
    models: Vec<Model>,
    clips: Vec<Clip>,
}

/// Sets whose audio may be shared, so their clips can be played on the page. Not Earnings-22:
/// its licence covers the transcripts and says nothing of the recordings.
const SHAREABLE: [&str; 4] = ["librispeech-clean", "librispeech-other", "ami", "voxpopuli"];

pub fn export(data: &Path, results: &Path, out: &Path, per_set: usize) {
    let sets = crate::shareable_sets(data);
    let refs: Vec<Vec<Ref>> = sets.iter().map(|s| fetch::load_refs(&data.join(s))).collect();
    let mut ids: Vec<String> = fs::read_dir(results)
        .unwrap_or_else(|_| crate::die("no results/ yet"))
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("model.json").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    ids.sort();
    // Only models with every set finished: one still running would leave gaps.
    ids.retain(|id| {
        sets.iter().zip(&refs).all(|(s, r)| load_takes(&results.join(id).join(format!("{s}.jsonl"))).len() >= r.len())
    });
    let mut models = Vec::new();
    let mut all_takes: Vec<(String, Vec<Vec<Take>>)> = Vec::new();
    for id in &ids {
        let meta: Meta = serde_json::from_str(&fs::read_to_string(results.join(id).join("model.json")).unwrap()).unwrap();
        let takes: Vec<Vec<Take>> = sets.iter().map(|s| load_takes(&results.join(id).join(format!("{s}.jsonl")))).collect();
        let mut by_set = std::collections::BTreeMap::new();
        let (mut board, mut board_meant) = (Vec::new(), Vec::new());
        for (i, set) in sets.iter().enumerate() {
            if takes[i].len() < refs[i].len() {
                continue;
            }
            if let Some(r) = score(&refs[i], &takes[i], false, normalise).rate() {
                by_set.insert(set.clone(), r);
                if fetch::SETS.iter().any(|s| s.name == set) && set != "disfluency" {
                    board.push(r);
                    board_meant.extend(score(&refs[i], &takes[i], false, normalise_meant).rate());
                }
            }
            if refs[i].iter().any(|r| r.clean.is_some()) {
                by_set.extend(score(&refs[i], &takes[i], true, normalise).rate().map(|r| (format!("{set}-meant"), r)));
            }
        }
        let full = board.len() == 7;
        let mean = |v: &[f32]| (full && !v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32);
        let (audio, spent) = takes.iter().flatten().fold((0.0, 0.0), |(a, s), t| (a + t.secs, s + t.took));
        models.push(Model {
            id: id.clone(),
            mb: crate::compare::size_mb(&meta).unwrap_or(meta.mb),
            speed: audio / spent.max(1e-6),
            sets: by_set,
            average: mean(&board),
            meant: mean(&board_meant),
        });
        all_takes.push((id.clone(), takes));
    }

    // Per shareable set, the short clips where the models differ the most.
    let mut clips = Vec::new();
    for (i, set) in sets.iter().enumerate() {
        if !SHAREABLE.contains(&set.as_str()) {
            continue;
        }
        let mut ranked: Vec<(usize, usize)> = refs[i]
            .iter()
            .enumerate()
            .filter_map(|(k, r)| {
                let said = normalise(&r.text);
                let counts: Vec<usize> = all_takes
                    .iter()
                    .map(|(_, t)| t[i].get(k).map(|t| errors(&said, &normalise(&t.text))))
                    .collect::<Option<_>>()?;
                let secs = all_takes.first()?.1[i].get(k)?.secs;
                // How much the models differ, leaving out the one worst take, so a single
                // model going wrong doesn't pick the clip.
                let mut sorted = counts.clone();
                sorted.sort();
                let spread = sorted.get(sorted.len().saturating_sub(2))? - sorted.first()?;
                ((4.0..=14.0).contains(&secs) && said.len() >= 8 && fetch::fit_to_show(&r.text)).then_some((k, spread))
            })
            .collect();
        ranked.sort_by_key(|&(_, spread)| std::cmp::Reverse(spread));
        for &(k, _) in ranked.iter().take(per_set) {
            let r = &refs[i][k];
            let said = normalise(&r.text);
            let takes = all_takes
                .iter()
                .map(|(id, t)| {
                    let heard = normalise(&t[i][k].text);
                    (id.clone(), errors(&said, &heard), align(&said, &heard))
                })
                .collect();
            clips.push(Clip { set: set.clone(), file: r.file.clone(), secs: all_takes[0].1[i][k].secs, said: r.text.clone(), takes });
        }
    }
    let export = Export { clips_scored: refs.iter().map(Vec::len).sum(), models, clips };
    fs::write(out, serde_json::to_string_pretty(&export).unwrap()).unwrap_or_else(|e| crate::die(&e.to_string()));
    eprintln!("wrote {}", out.display());
}
