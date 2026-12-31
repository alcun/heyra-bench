//! A few clips inside the program, with what four models made of them, so a first launch has
//! something to hear and compare. They are examples: unpacked to a folder of their own that
//! no score, report, export or shared page reads. `examples/starter.rs` builds the pack.

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::models::settle;
use crate::share::{LIBRISPEECH, VOXPOPULI};
use crate::store::Library;

const PACK: &[u8] = include_bytes!("../starter/pack.tar.bz2");

pub struct Licence {
    pub set: &'static str,
    pub licence: &'static str,
    /// Where the licence is stated by the people who made the set.
    pub link: &'static str,
    pub credit: &'static str,
}

/// The only sets a pack may hold: ones whose licence, for the sound itself, allows passing it on.
/// Earnings22 isn't one: its CC BY-SA 4.0 is given for the transcripts, not the recordings.
pub const LICENCES: [Licence; 4] = [
    Licence { set: "librispeech-clean", licence: "CC BY 4.0", link: "https://www.openslr.org/12", credit: LIBRISPEECH },
    Licence { set: "librispeech-other", licence: "CC BY 4.0", link: "https://www.openslr.org/12", credit: LIBRISPEECH },
    Licence { set: "ami", licence: "CC BY 4.0", link: "https://groups.inf.ed.ac.uk/ami/corpus/license.shtml", credit: AMI },
    Licence { set: "voxpopuli", licence: "CC0", link: "https://github.com/facebookresearch/voxpopuli", credit: VOXPOPULI },
];

const AMI: &str = "Meeting clips are from the AMI Meeting Corpus (groups.inf.ed.ac.uk/ami/corpus) by the AMI Consortium, \
    under CC BY 4.0 (creativecommons.org/licenses/by/4.0). Converted to 16-bit WAV, otherwise unchanged.";

/// Who made the clips, each once.
pub fn credits() -> Vec<&'static str> {
    let mut all: Vec<&str> = LICENCES.iter().map(|l| l.credit).collect();
    all.dedup();
    all
}

pub fn licence(set: &str) -> Option<&'static Licence> {
    LICENCES.iter().find(|l| l.set == set)
}

/// The examples, unpacked under the root the first time.
pub fn library(root: &Path) -> Result<Library, String> {
    let text = |e: std::io::Error| format!("couldn't unpack the examples: {e}");
    let id: String = Sha256::digest(PACK).iter().take(6).map(|b| format!("{b:02x}")).collect();
    let (all, name) = (root.join("examples"), format!("pack-{id}"));
    let dir = all.join(&name);
    if !dir.is_dir() {
        // Another version's.
        for old in fs::read_dir(&all).into_iter().flatten().flatten() {
            if old.file_name().to_str().is_some_and(|n| n.starts_with("pack-")) {
                let _ = fs::remove_dir_all(old.path());
            }
        }
        // Two windows may be opening at once.
        let aside = all.join(format!("unpacking-{}", std::process::id()));
        fs::create_dir_all(&aside).map_err(text)?;
        tar::Archive::new(bzip2::read::BzDecoder::new(PACK)).unpack(&aside).map_err(text)?;
        if let Err(e) = settle(&aside, &dir) {
            let _ = fs::remove_dir_all(&aside);
            if !dir.is_dir() {
                return Err(text(e));
            }
        }
    }
    Ok(Library { examples: true, ..Library::load(&dir) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::{Dice, Scores, deal};
    use crate::share;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("heyra-bench-starter-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_pack_opens_and_every_model_has_every_clip() {
        let root = temp("opens");
        let lib = library(&root).unwrap();
        assert!(PACK.len() < 8_000_000);
        assert!((12..=16).contains(&lib.sets.iter().map(|s| s.refs.len()).sum::<usize>()));
        assert!(lib.sets.len() >= 4);
        assert_eq!(lib.runs.len(), 4);
        for set in &lib.sets {
            for r in &set.refs {
                let (samples, rate) = crate::read_audio(&set.dir.join(&r.file)).unwrap();
                let secs = samples.len() as f32 / rate as f32;
                assert!(rate == 16_000 && (4.0..=20.0).contains(&secs) && samples.iter().any(|s| s.abs() > 0.05), "{}", r.file);
                for run in &lib.runs {
                    let take = run.take(&set.name, &r.file).unwrap();
                    assert!((take.secs - secs).abs() < 0.01 && !take.text.is_empty());
                    // Real times for every word, and no speed: that would be another computer's.
                    assert!(take.words.as_ref().is_some_and(|w| w.len() == take.text.split_whitespace().count()));
                    assert_eq!(take.took, 0.0);
                }
            }
        }
        assert!(deal(&lib, (None, None), &[], &mut Dice(7)).is_some());
        // The second time it's already there.
        assert_eq!(library(&root).unwrap().root, lib.root);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_sets_that_may_be_passed_on() {
        let notice = include_str!("../../NOTICE");
        let root = temp("licences");
        let lib = library(&root).unwrap();
        for set in &lib.sets {
            let l = licence(&set.name).unwrap_or_else(|| panic!("{} has no licence on the list", set.name));
            assert!(["CC BY 4.0", "CC0"].contains(&l.licence));
            assert!(notice.contains(l.link) && l.credit.contains(l.licence));
        }
        let on_disk = crate::sets(&lib.root.join("data"));
        assert_eq!(on_disk.len(), lib.sets.len());
        for never in ["gigaspeech", "spgispeech", "disfluency", "earnings22", crate::MY_VOICE] {
            assert!(licence(never).is_none());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_in_it_says_whose_computer_made_it() {
        let root = temp("private");
        for run in &library(&root).unwrap().runs {
            assert!(run.meta.machine.is_empty() && run.meta.dir.is_empty());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn examples_never_reach_a_score() {
        let root = temp("scores");
        let lib = library(&root).unwrap();
        // Unpacked beside someone's results, they're still no part of them.
        let mine = Library::load(&root);
        assert!(!mine.examples && mine.sets.is_empty() && mine.runs.is_empty());
        assert!(crate::sets(&root.join("data")).is_empty() && !root.join("results").exists());
        // And handed over by mistake they score nothing.
        let scores = Scores::new(&lib);
        assert!(scores.runs.is_empty() && scores.board().is_empty() && scores.columns.is_empty());
        let page = share::Page { library: &lib, scores: &scores, place: "", pair: (None, None), clips: true };
        assert!(share::html(&page).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
