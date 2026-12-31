//! Everything on disk, read for the app: clips, and each model's takes of them.
//! Nothing here exits the program; what can't be read is left out.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::fetch::{self, Ref};
use crate::languages::{self, Claim, LANGUAGES};
use crate::{Meta, Take};

/// Where data/, models/ and results/ live: HEYRA_BENCH_ROOT, or the usual place for app data.
pub fn root() -> PathBuf {
    if let Some(dir) = std::env::var_os("HEYRA_BENCH_ROOT") {
        return dir.into();
    }
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))
    };
    base.unwrap_or_else(|| ".".into()).join("Heyra Bench")
}

/// A folder of clips.
pub struct Set {
    pub name: String,
    pub title: String,
    pub dir: PathBuf,
    pub refs: Vec<Ref>,
}

/// One model's results: its takes by set name, in the same order as the set's refs.
pub struct Run {
    pub id: String,
    pub title: String,
    pub meta: Meta,
    pub takes: BTreeMap<String, Vec<Take>>,
    /// The languages it says it's for, if it says.
    pub languages: Option<Vec<String>>,
}

#[derive(Default)]
pub struct Library {
    pub root: PathBuf,
    /// The English sets and the person's own.
    pub sets: Vec<Set>,
    /// A set for each other language here, apart so none is ever counted as English.
    pub languages: Vec<Set>,
    pub runs: Vec<Run>,
    /// The examples inside the program: to hear, never to score. See `starter`.
    pub examples: bool,
}

impl Library {
    pub fn load(root: &Path) -> Library {
        let data = root.join("data");
        let sets = crate::sets(&data)
            .into_iter()
            .map(|name| {
                let dir = data.join(&name);
                let title = fetch::SETS.iter().find(|s| s.name == name).map_or_else(|| if name == crate::MY_VOICE { "Your voice".into() } else { name.clone() }, |s| s.title.into());
                Set { refs: fetch::load_refs(&dir), name, title, dir }
            })
            .filter(|s| !s.refs.is_empty())
            .collect();
        let mut runs: Vec<Run> = std::fs::read_dir(root.join("results"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| read_run(root, &e.path()))
            .collect();
        runs.sort_by(|a, b| a.title.cmp(&b.title));
        let spoken = LANGUAGES.iter().filter(|l| l.here(&data)).map(|l| {
            let dir = data.join(l.set());
            Set { name: l.set(), title: l.name.into(), refs: fetch::load_refs(&dir), dir }
        });
        Library { root: root.into(), sets, languages: spoken.collect(), runs, examples: false }
    }

    /// The most models that have takes of the same set's clips: one is enough to listen to,
    /// two to judge between.
    pub fn comparable(&self) -> usize {
        let heard = |s: &Set, r: &Run| r.takes.get(&s.name).is_some_and(|t| t.iter().any(|t| s.refs.iter().any(|r| r.file == t.file)));
        self.sets.iter().map(|s| self.runs.iter().filter(|r| heard(s, r)).count()).max().unwrap_or(0)
    }

    /// Any set, whatever its language.
    pub fn set(&self, name: &str) -> Option<&Set> {
        self.sets.iter().chain(&self.languages).find(|s| s.name == name)
    }

    pub fn run(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|r| r.id == id)
    }
}

impl Run {
    /// This model's take of a clip.
    pub fn take(&self, set: &str, file: &str) -> Option<&Take> {
        self.takes.get(set)?.iter().find(|t| t.file == file)
    }
}

fn read_run(root: &Path, dir: &Path) -> Option<Run> {
    let id = dir.file_name()?.to_str()?.to_string();
    let meta: Meta = serde_json::from_str(&std::fs::read_to_string(dir.join("model.json")).ok()?).ok()?;
    // What it said when it ran, for a model run from a folder and never listed.
    let languages = meta.languages.clone().or_else(|| languages::claims(root, &id, Some(Path::new(&meta.dir))));
    let mut takes = BTreeMap::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            let set = path.file_stem()?.to_str()?.to_string();
            // Never scored on a language it isn't for, whoever ran it.
            let made_for = languages::of_set(&set).map(|l| languages::claim(languages.as_deref(), l));
            if languages::is_set(&set) && made_for != Some(Claim::Yes) {
                continue;
            }
            let lines = std::fs::read_to_string(&path).ok()?;
            let list = lines.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
            takes.insert(set, list);
        }
    }
    let title = crate::models::by_id(&id).map_or_else(|| pretty(&id), |m| m.name);
    Some(Run { id, title, meta, takes, languages })
}

/// "parakeet-ultra" as "Parakeet Ultra", with how it was made smaller in brackets.
pub(crate) fn pretty(id: &str) -> String {
    // Runs of the file that dropped speech (sherpa-onnx issue 4509), kept for comparison.
    if id == "parakeet-v3" {
        return "Parakeet v3 (before December 2026)".into();
    }
    let (mut name, mut notes) = (Vec::new(), Vec::new());
    for part in id.split('-') {
        match part {
            "int8" => notes.push("8-bit".to_string()),
            "int8pc" => notes.push("8-bit, per channel".to_string()),
            "int4" | "q4grid" => notes.push("4-bit".to_string()),
            "int2" => notes.push("2-bit".to_string()),
            "rebuilt" | "shipped" | "official" | "padded" => notes.push(part.to_string()),
            _ => {
                let mut c = part.chars();
                name.extend(c.next().map(|f| if part.starts_with('v') && part[1..].starts_with(|c: char| c.is_ascii_digit()) { part.to_string() } else { f.to_uppercase().chain(c).collect() }));
            }
        }
    }
    if notes.is_empty() { name.join(" ") } else { format!("{} ({})", name.join(" "), notes.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_languages_stay_apart() {
        let root = std::env::temp_dir().join(format!("heyra-bench-library-{}", std::process::id()));
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let take = r#"{"file":"0.wav","text":"ja","secs":1,"took":1}"#;
        for set in ["ami", "fleurs-de"] {
            write(&format!("data/{set}/refs.jsonl"), r#"{"file":"0.wav","text":"ja"}"#);
        }
        // One made for German and one that was run on it all the same.
        for (id, languages) in [("both", r#"["en","de"]"#), ("english", r#"["en"]"#), ("silent", "null")] {
            let meta = format!(r#"{{"name":"m","dir":"/nowhere","mb":1,"load_secs":1,"pad":0,"threads":4,"languages":{languages}}}"#);
            write(&format!("results/{id}/model.json"), &meta);
            write(&format!("results/{id}/ami.jsonl"), take);
            write(&format!("results/{id}/fleurs-de.jsonl"), take);
        }
        let library = Library::load(&root);
        assert_eq!(library.sets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["ami"]);
        assert_eq!((library.languages.len(), library.set("fleurs-de").unwrap().title.as_str()), (1, "German"));
        let scored = |id: &str| library.run(id).unwrap().takes.contains_key("fleurs-de");
        assert_eq!([scored("both"), scored("english"), scored("silent")], [true, false, false]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_model_without_the_clips_it_heard_is_nothing_to_compare() {
        use crate::compare::tests::library;
        let two: &[&str] = &["a b", "c d"];
        assert_eq!(library(&[], &[]).comparable(), 0);
        assert_eq!(library(&[("ami", two)], &[("m", "x", &[two]), ("n", "x", &[&[]])]).comparable(), 1);
        assert_eq!(library(&[("ami", two)], &[("m", "x", &[two]), ("n", "x", &[&["a"]])]).comparable(), 2);
        assert_eq!(library(&[("ami", two), ("voxpopuli", two)], &[("m", "x", &[two, &[]]), ("n", "x", &[&[], two])]).comparable(), 1);
        assert_eq!(library(&[("ami", &[])], &[("m", "x", &[two])]).comparable(), 0);
    }

    #[test]
    fn names_read_well() {
        assert_eq!(super::pretty("parakeet-ultra"), "Parakeet Ultra");
        assert_eq!(super::pretty("parakeet-v3-rebuilt"), "Parakeet v3 (rebuilt)");
        assert_eq!(super::pretty("bark-3.0-clean-int8pc"), "Bark 3.0 Clean (8-bit, per channel)");
    }
}
