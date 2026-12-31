//! The leaderboard's public sets in full: what's here, what the rest would cost in room and
//! time, and how models did. A set counts as here, run or scored only once all of it is.

use std::fs;
use std::path::Path;

use serde::de::DeserializeOwned;

use crate::fetch::{self, FULL, Full, Progress};
use crate::store::Library;
use crate::{Meta, Take, custom, leaderboard, models};

/// Room to leave free: each file is unpacked before it's deleted, and a full drive is no use.
pub const SPARE: u64 = 1_500_000_000;

/// Under this much speech a speed says little.
const ENOUGH_SECS: f32 = 60.0;

/// A full set, as far as it has got.
#[derive(Clone, Debug)]
pub struct SetState {
    pub set: &'static Full,
    /// About how many of its bytes are here.
    pub have: u64,
    /// All of it, ready to run.
    pub whole: bool,
}

/// How fast a model has been on this computer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speed {
    /// Seconds of speech for each second of work.
    pub times: f32,
    /// Worked out over this many seconds of speech.
    pub over: f32,
}

/// A model on one full set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Done {
    pub clips: usize,
    /// Of these; 0 until the set is here.
    pub of: usize,
    /// Seconds of speech still to go.
    pub left: f32,
    /// Words wrong in every 100, only when it has finished the set.
    pub rate: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub speed: Option<Speed>,
    /// In the order of `FULL`.
    pub sets: Vec<Done>,
}

impl Model {
    /// Over all the sets, and only with every one finished: over some, it would pass for the lot.
    pub fn average(&self) -> Option<f32> {
        let rates: Option<Vec<f64>> = self.sets.iter().map(|s| s.rate.map(f64::from)).collect();
        rates.and_then(|r| leaderboard::average(&r)).map(|r| r as f32)
    }

    /// Seconds these sets would still take it, if its speed is known. An estimate.
    pub fn time(&self, sets: impl IntoIterator<Item = usize>) -> Option<f32> {
        let left: f32 = sets.into_iter().map(|i| self.sets[i].left).sum();
        self.speed.map(|s| left / s.times)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Look {
    pub sets: Vec<SetState>,
    /// The ones on this computer.
    pub models: Vec<Model>,
    /// Bytes free where the sets would go, if that can be told.
    pub free: Option<u64>,
}

/// Reads the disk and counts words: not for the UI thread.
pub fn look(root: &Path, quick: &Library) -> Look {
    let (data, results) = crate::full_dirs(root);
    let sets: Vec<SetState> = FULL
        .iter()
        .map(|set| {
            let dir = data.join(set.name);
            let whole = dir.join("refs.jsonl").is_file();
            SetState { set, have: if whole { set.bytes } else { on_disk(set, &dir) }, whole }
        })
        .collect();
    let refs: Vec<_> = sets.iter().map(|s| if s.whole { fetch::load_refs(&data.join(s.set.name)) } else { Vec::new() }).collect();
    let here = crate::machine();
    let listed = models::list().into_iter().filter(|m| m.find(root).is_some()).map(|m| (m.id, m.name));
    let own = custom::list(root).into_iter().filter(|c| c.here(root)).map(|c| (c.id, c.name));
    let models = listed
        .chain(own)
        .map(|(id, name)| {
            let dir = results.join(&id);
            let meta = fs::read_to_string(dir.join("model.json")).ok().and_then(|m| serde_json::from_str::<Meta>(&m).ok());
            let mut takes: Vec<Take> = Vec::new();
            let sets = sets
                .iter()
                .zip(&refs)
                .map(|(s, refs)| {
                    let of_set: Vec<Take> = lines(&dir.join(format!("{}.jsonl", s.set.name)));
                    let done = done(s, refs, &fetch::load_sessions(&data.join(s.set.name)), &of_set);
                    takes.extend(of_set);
                    done
                })
                .collect();
            let full = meta.filter(|m| usual(m, &here)).and_then(|_| speed(&takes));
            let speed = full.or_else(|| {
                let run = quick.run(&id).filter(|r| usual(&r.meta, &here))?;
                speed(run.takes.values().flatten())
            });
            Model { id, name, speed, sets }
        })
        .collect();
    Look { sets, models, free: free(&data) }
}

/// On this computer, the way the app runs models.
fn usual(meta: &Meta, here: &str) -> bool {
    meta.machine == here && meta.threads == 4 && ["", "cpu"].contains(&meta.provider.as_str())
}

fn done(state: &SetState, refs: &[fetch::Ref], sessions: &[fetch::Session], takes: &[Take]) -> Done {
    let all = state.set.secs as f32;
    // As the runner sees it: takes that no longer line up with the clips are done again.
    let same = state.whole && takes.len() <= refs.len() && takes.iter().zip(refs).all(|(t, r)| t.file == r.file);
    if !same {
        return Done { of: refs.len(), left: all, ..Default::default() };
    }
    let finished = !refs.is_empty() && takes.len() == refs.len();
    let rate = finished.then(|| leaderboard::rate(leaderboard::score_set(refs, sessions, takes))).flatten().map(|r| r as f32);
    let heard: f32 = takes.iter().map(|t| t.secs).sum();
    Done { clips: takes.len(), of: refs.len(), left: if finished { 0.0 } else { (all - heard).max(0.0) }, rate }
}

fn speed<'a>(takes: impl IntoIterator<Item = &'a Take>) -> Option<Speed> {
    let (secs, took) = takes.into_iter().fold((0.0, 0.0), |(s, t), x| (s + x.secs, t + x.took));
    (secs >= ENOUGH_SECS && took > 0.0).then(|| Speed { times: secs / took, over: secs })
}

fn lines<T: DeserializeOwned>(path: &Path) -> Vec<T> {
    fs::read_to_string(path).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// About how many of a set's bytes have been downloaded, unpacked or not.
pub(crate) fn on_disk(set: &Full, dir: &Path) -> u64 {
    let size = |path: &Path| fs::metadata(path).map_or(0, |m| m.len());
    let progress = fs::read_to_string(dir.join("progress.json")).ok().and_then(|p| serde_json::from_str::<Progress>(&p).ok());
    let have = if set.folder == "audio" {
        let files = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        files.filter(|p| p.extension().is_some_and(|e| e == "wav" || e == "part")).map(|p| size(&p)).sum()
    } else {
        let rows = progress.filter(|p| p.revision == set.revision).map_or(0, |p| p.rows);
        (set.bytes as f64 * rows as f64 / set.clips as f64) as u64 + size(&dir.join("shard.part")).max(size(&dir.join("shard.parquet")))
    };
    have.min(set.bytes)
}

/// Bytes free on the drive this folder is or would be on.
pub fn free(dir: &Path) -> Option<u64> {
    free_at(dir.ancestors().find(|d| d.is_dir())?)
}

#[cfg(windows)]
fn free_at(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, mine: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let dir: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut mine = 0;
    // SAFETY: the name ends in a zero, and the two answers not wanted may be null.
    let ok = unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut mine, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(mine)
}

#[cfg(not(windows))]
fn free_at(dir: &Path) -> Option<u64> {
    let out = std::process::Command::new("df").arg("-Pk").arg(dir).output().ok()?;
    let out = String::from_utf8(out.stdout).ok()?;
    out.lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|kb| kb * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::Ref;

    fn state(whole: bool) -> SetState {
        SetState { set: &FULL[0], have: 0, whole }
    }

    fn clips(n: usize) -> (Vec<Ref>, Vec<Take>) {
        let file = |i: usize| format!("{i:05}.wav");
        let refs = (0..n).map(|i| Ref { file: file(i), text: "hello there".into(), clean: None }).collect();
        let takes = (0..n).map(|i| Take { file: file(i), text: "hello where".into(), secs: 30.0, took: 2.0, words: None }).collect();
        (refs, takes)
    }

    #[test]
    fn part_of_a_set_is_never_scored() {
        let (refs, takes) = clips(4);
        let all = FULL[0].secs as f32;
        assert_eq!(done(&state(true), &refs, &[], &takes[..3]), Done { clips: 3, of: 4, left: all - 90.0, rate: None });
        assert_eq!(done(&state(true), &refs, &[], &takes), Done { clips: 4, of: 4, left: 0.0, rate: Some(50.0) });
        // Still downloading, or the clips have changed since.
        assert_eq!(done(&state(false), &[], &[], &takes).rate, None);
        assert_eq!(done(&state(true), &refs, &[], &takes[1..]), Done { clips: 0, of: 4, left: all, rate: None });
    }

    #[test]
    fn no_average_until_every_set_is_done() {
        let some = Done { rate: Some(10.0), ..Default::default() };
        let mut m = Model { id: "m".into(), name: "M".into(), speed: Some(Speed { times: 10.0, over: 60.0 }), sets: vec![some; FULL.len()] };
        assert_eq!(m.average(), Some(10.0));
        m.sets[3] = Done { left: 3600.0, ..Default::default() };
        assert_eq!(m.average(), None);
        assert_eq!(m.time(0..FULL.len()), Some(360.0));
        m.speed = None;
        assert_eq!(m.time([3]), None);
    }

    #[test]
    fn a_speed_needs_a_minute_of_speech() {
        let (_, takes) = clips(2);
        assert_eq!(speed(&takes[..1]), None);
        assert_eq!(speed(&takes), Some(Speed { times: 15.0, over: 60.0 }));
        // The examples say nothing about speed.
        let none: Vec<Take> = takes.into_iter().map(|t| Take { took: 0.0, ..t }).collect();
        assert_eq!(speed(&none), None);
    }

    #[test]
    fn counts_what_is_here() {
        let dir = std::env::temp_dir().join(format!("heyra-bench-standard-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let ami = &FULL[0];
        assert_eq!(on_disk(ami, &dir), 0);
        fs::write(dir.join("shard.part"), [0; 1000]).unwrap();
        assert_eq!(on_disk(ami, &dir), 1000);
        let half = format!(r#"{{"revision":"{}","files":2,"rows":{},"clips":5}}"#, ami.revision, ami.clips / 2);
        fs::write(dir.join("progress.json"), half).unwrap();
        assert!((on_disk(ami, &dir) as f64 / ami.bytes as f64 - 0.5).abs() < 0.01);
        assert!(free(&dir.join("not/made/yet")).is_some_and(|b| b > 0));
        fs::remove_dir_all(&dir).unwrap();
    }
}
