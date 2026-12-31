//! Languages other than English: a fixed set of clips for each, and which models speak them.
//! Always kept apart from the English sets: `crate::sets` leaves these out, and nothing
//! here counts toward the English average.
//!
//! The clips are the first `CLIPS` different sentences of FLEURS's test recordings, in the
//! order they're packed, which is by random file name. Reading the start of the archive
//! gets them without the rest.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use flate2::read::GzDecoder;

use crate::fetch::{self, Ref};
use crate::numbers::{self, Speller};
use crate::{custom, models};

const REPO: &str = "https://huggingface.co/datasets/google/fleurs/resolve";
/// 15 May 2026.
const REVISION: &str = "70bb2e84b976b7e960aa89f1c648e09c59f894dd";
pub const CLIPS: usize = 100;
const PREFIX: &str = "fleurs-";

pub struct Language {
    /// As models' pages give it.
    pub code: &'static str,
    pub name: &'static str,
    /// Its folder in FLEURS.
    folder: &'static str,
    /// How much of the archive holds the clips, and its checksum.
    pub bytes: u64,
    sha256: &'static str,
    /// Digits to words. Without it "20" and "twenty" are different words.
    pub numbers: Option<Speller>,
}

const fn language(
    code: &'static str, name: &'static str, folder: &'static str, bytes: u64, sha256: &'static str, numbers: Option<Speller>,
) -> Language {
    Language { code, name, folder, bytes, sha256, numbers }
}

/// To add one, run `cargo run --release --example language -- nl Dutch nl_nl` and paste its line here.
pub static LANGUAGES: [Language; 6] = [
    language("de", "German", "de_de", 84_934_656, "ba1b4ac920e4873eb3870dbdd9d7e8a999e579a56f26506a160d2d148b47e6b8", Some(numbers::german)),
    language("fr", "French", "fr_fr", 59_768_832, "c07d2600ba56d4bfef68ec7c9926ddff45ced4eae6b85adb4e20f8dd3ff695d4", Some(numbers::french)),
    language("es", "Spanish", "es_419", 72_351_744, "27c44b038af092446e82ad7392f62d77284cf6b41929c68ad53c13497647efe6", Some(numbers::spanish)),
    language("it", "Italian", "it_it", 89_128_960, "d59b547783024515f246477a0236b992118f663b4b4d4c915b4895699a4d447b", Some(numbers::italian)),
    language("pl", "Polish", "pl_pl", 50_331_648, "868065eddedc89dfb24e413064f5365532c8acebb977dbaa1010096bfb466930", Some(numbers::polish)),
    language("uk", "Ukrainian", "uk_ua", 58_720_256, "32fd87f464f05c8f87430dd7a550b5f3ec1dc59f586523325f7c0e259a07974b", Some(numbers::ukrainian)),
];

impl PartialEq for Language {
    fn eq(&self, other: &Language) -> bool {
        self.code == other.code
    }
}

impl std::fmt::Debug for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

impl Language {
    /// Its folder under data/, and its results' name.
    pub fn set(&self) -> String {
        format!("{PREFIX}{}", self.code)
    }

    pub fn here(&self, data: &Path) -> bool {
        data.join(self.set()).join("refs.jsonl").is_file()
    }
}

/// Is this folder one of these sets, even for a language no longer listed?
pub fn is_set(name: &str) -> bool {
    name.starts_with(PREFIX)
}

/// The language of a set of clips; None for the English ones.
pub fn of_set(name: &str) -> Option<&'static Language> {
    let code = name.strip_prefix(PREFIX)?;
    LANGUAGES.iter().find(|l| l.code == code)
}

/// "de,fr" or "all".
pub fn parse(text: &str) -> Result<Vec<&'static Language>, String> {
    if text == "all" {
        return Ok(LANGUAGES.iter().collect());
    }
    let find = |t: &str| LANGUAGES.iter().find(|l| matches(l, t));
    text.split(',')
        .map(|t| find(t.trim()).ok_or_else(|| format!("no clips for {t}: there's {}", LANGUAGES.each_ref().map(|l| l.code).join(", "))))
        .collect()
}

/// "de", "de-DE" or "German".
fn matches(language: &Language, given: &str) -> bool {
    let given = given.to_lowercase();
    given.split(['-', '_']).next() == Some(language.code) || given == language.name.to_lowercase()
}

/// Whether a model speaks a language.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Claim {
    Yes,
    No,
    /// Nothing says which languages it's for.
    Unsaid,
}

pub fn claim(claims: Option<&[String]>, language: &Language) -> Claim {
    match claims {
        None => Claim::Unsaid,
        Some(c) if c.iter().any(|c| matches(language, c)) => Claim::Yes,
        Some(_) => Claim::No,
    }
}

/// The languages a model says it's for: from Heyra's list, what was noted when it was added,
/// or the model's own page if it came with one.
pub fn claims(root: &Path, id: &str, dir: Option<&Path>) -> Option<Vec<String>> {
    if let Some(m) = models::by_id(id) {
        return Some(m.languages);
    }
    let added = custom::by_id(root, id);
    let said = added.as_ref().map(|c| c.languages.clone()).filter(|l| !l.is_empty());
    said.or_else(|| card(dir.map(Path::to_path_buf).or_else(|| added.map(|c| c.dir(root)))?.as_path()))
}

/// The `language:` of a model page's heading, from a README.md kept with the model.
pub fn card(dir: &Path) -> Option<Vec<String>> {
    // An unknown folder is not the one we happen to be in.
    let text = fs::read_to_string(Some(dir).filter(|d| d.is_absolute())?.join("README.md")).ok()?;
    let mut lines = text.lines().map(str::trim_end);
    if lines.next()? != "---" {
        return None;
    }
    let tidy = |s: &str| s.trim().trim_matches(['"', '\'']).to_string();
    let mut found: Option<Vec<String>> = None;
    for line in lines {
        if line == "---" {
            break;
        } else if let Some(rest) = line.strip_prefix("language:") {
            let rest = rest.trim().trim_start_matches('[').trim_end_matches(']');
            found = Some(rest.split(',').map(tidy).filter(|s| !s.is_empty()).collect());
        } else if let Some(list) = &mut found {
            let Some(item) = line.trim_start().strip_prefix("- ") else { break };
            list.push(tidy(item));
        }
    }
    found.filter(|l| !l.is_empty())
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Download one language's clips into data/fleurs-<code>/.
pub fn fetch(data: &Path, language: &Language) -> Result<(), String> {
    if language.here(data) {
        eprintln!("{}: already here", language.name);
        return Ok(());
    }
    let dir = data.join(language.set());
    fs::create_dir_all(&dir).map_err(text)?;
    eprintln!("{}: {CLIPS} clips, {:.0} MB to download", language.name, language.bytes as f64 / 1e6);
    let packed = dir.join("clips.tar.gz");
    let url = format!("{REPO}/{REVISION}/data/{}/audio/test.tar.gz", language.folder);
    fetch::download_start(&url, language.bytes, language.sha256, &packed, language.name)?;
    let said = transcripts(language.folder)?;
    let refs = unpack(fs::File::open(&packed).map_err(text)?, &said, Some(&dir))?;
    if refs.len() != CLIPS {
        return Err(format!("{}: {} clips arrived, not {CLIPS}", language.name, refs.len()));
    }
    // Last, so a set is here whole or not at all.
    let lines: String = refs.iter().map(|r| serde_json::to_string(r).unwrap() + "\n").collect();
    let part = dir.join("refs.part.jsonl");
    fs::write(&part, lines).and_then(|_| fs::rename(&part, dir.join("refs.jsonl"))).map_err(text)?;
    let _ = fs::remove_file(&packed);
    Ok(())
}

/// By file name: the sentence's number, and it as written.
pub fn transcripts(folder: &str) -> Result<HashMap<String, (String, String)>, String> {
    let table = fetch::fetch_text(&format!("{REPO}/{REVISION}/data/{folder}/test.tsv"))?;
    let row = |line: &str| {
        let mut cells = line.split('\t');
        let (id, file, said) = (cells.next()?, cells.next()?, cells.next()?);
        Some((file.to_string(), (id.to_string(), said.trim().to_string())))
    };
    Ok(table.lines().filter_map(row).collect())
}

/// The first `CLIPS` recordings of different sentences, written out if there's a folder to
/// put them in. The archive may be cut off anywhere after them.
pub fn unpack(packed: impl std::io::Read, said: &HashMap<String, (String, String)>, to: Option<&Path>) -> Result<Vec<Ref>, String> {
    let mut archive = tar::Archive::new(GzDecoder::new(packed));
    let (mut refs, mut seen) = (Vec::new(), HashSet::new());
    for entry in archive.entries().map_err(text)? {
        let mut entry = entry.map_err(text)?;
        let path = entry.path().map_err(text)?.into_owned();
        let Some((id, words)) = path.file_name().and_then(|n| n.to_str()).and_then(|n| said.get(n)) else { continue };
        if words.is_empty() || !seen.insert(id) {
            continue;
        }
        let file = format!("{:04}.wav", refs.len());
        let mut out: Box<dyn std::io::Write> = match to {
            Some(dir) => Box::new(fs::File::create(dir.join(&file)).map_err(text)?),
            None => Box::new(std::io::sink()),
        };
        std::io::copy(&mut entry, &mut out).map_err(text)?;
        refs.push(Ref { file, text: words.clone(), clean: None });
        if refs.len() == CLIPS {
            break;
        }
    }
    Ok(refs)
}

/// The part of a language's archive that has its clips, for working out a new line of `LANGUAGES`.
pub fn archive(folder: &str) -> String {
    format!("{REPO}/{REVISION}/data/{folder}/audio/test.tar.gz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_models_speak_what() {
        let german = &LANGUAGES[0];
        let c = |list: &[&str]| Some(list.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        for yes in [&["en", "de"][..], &["de-DE"], &["German"], &["DE"]] {
            assert_eq!(claim(c(yes).as_deref(), german), Claim::Yes);
        }
        assert_eq!(claim(c(&["en"]).as_deref(), german), Claim::No);
        assert_eq!(claim(None, german), Claim::Unsaid);
        let root = Path::new("/nowhere");
        let listed = |id: &str| claim(claims(root, id, None).as_deref(), german);
        assert_eq!(listed("parakeet-v3-rebuilt"), Claim::Yes);
        for english in ["parakeet-v2", "bark-3.0-clean", "fluid-speech-mini"] {
            assert_eq!(listed(english), Claim::No);
        }
        assert_eq!(listed("something-else"), Claim::Unsaid);
    }

    #[test]
    fn reads_a_models_page() {
        let dir = std::env::temp_dir().join(format!("heyra-bench-card-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let read = |text: &str| {
            fs::write(dir.join("README.md"), text).unwrap();
            card(&dir).map(|l| l.join(" "))
        };
        assert_eq!(read("---\nlicense: mit\nlanguage:\n  - bg\n  - \"de\"\ntags:\n  - x\n---\n").unwrap(), "bg de");
        assert_eq!(read("---\r\nlanguage: [en, 'fr']\r\n---\r\n").unwrap(), "en fr");
        assert_eq!(read("---\nlanguage: en\n---\n").unwrap(), "en");
        assert_eq!(read("# A model\nlanguage: en\n"), None);
        assert_eq!(read("---\ntags:\n- x\n---\nlanguage: en\n"), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sets_and_codes() {
        assert_eq!(of_set("fleurs-de").unwrap().name, "German");
        assert!(of_set("ami").is_none() && of_set("fleurs-xx").is_none() && is_set("fleurs-xx"));
        assert_eq!(parse("uk,German").unwrap().iter().map(|l| l.code).collect::<Vec<_>>(), ["uk", "de"]);
        assert_eq!(parse("all").unwrap().len(), LANGUAGES.len());
        assert!(parse("en").is_err());
    }

    #[test]
    fn takes_one_clip_a_sentence_from_an_archive_cut_short() {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), Default::default()));
        let mut said = HashMap::new();
        for i in 0..160usize {
            let name = format!("{i:03}.wav");
            // Something that doesn't pack down to nothing.
            let sound: Vec<u8> = (0..4000usize).map(|k| ((k * k + i * 31) % 251) as u8).collect();
            let mut head = tar::Header::new_gnu();
            head.set_size(sound.len() as u64);
            tar.append_data(&mut head, format!("test/{name}"), &sound[..]).unwrap();
            said.insert(name, ((i / 2).to_string(), format!("sentence {}", i / 2)));
        }
        let all = tar.into_inner().unwrap().finish().unwrap();
        // 80 sentences: too few, and the end of the archive is no error.
        assert_eq!(unpack(&all[..], &said, None).unwrap().len(), 80);
        for (i, s) in said.values_mut().enumerate() {
            s.0 = i.to_string();
        }
        let refs = unpack(&all[..all.len() * 9 / 10], &said, None).unwrap();
        assert_eq!((refs.len(), refs[99].file.as_str(), refs[99].text.as_str()), (CLIPS, "0099.wav", "sentence 49"));
    }
}
