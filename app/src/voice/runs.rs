//! Taking the recordings through the chosen models, one after another, and how each is getting on.

use std::sync::mpsc::{Receiver, TryRecvError};

use bench_core::Take;
use bench_core::job::{Event, Job};

use super::takes::SET;

#[derive(Clone, PartialEq, Debug)]
pub enum Stage {
    Waiting,
    Starting,
    Downloading(u64, Option<u64>),
    /// Passages done, of how many.
    Hearing(usize, usize),
    Done,
    Failed(String),
}

impl Stage {
    fn over(&self) -> bool {
        matches!(self, Stage::Done | Stage::Failed(_))
    }
}

pub struct Entry {
    pub id: String,
    pub name: String,
    pub stage: Stage,
    /// What it has written so far.
    pub takes: Vec<Take>,
}

/// Something running in the background, stopped when dropped.
type Running = (Box<dyn std::any::Any>, Receiver<Event>);
pub type Start = fn(&str) -> Result<Running, String>;

pub fn start(model: &str) -> Result<Running, String> {
    let (job, events) = Job::run(model, &[SET], false)?;
    Ok((Box::new(job), events))
}

pub struct Runs {
    pub entries: Vec<Entry>,
    running: Option<(usize, Running)>,
    start: Start,
}

impl Runs {
    /// The models to run, by id and name.
    pub fn new(models: Vec<(String, String)>, start: Start) -> Runs {
        let entry = |(id, name)| Entry { id, name, stage: Stage::Waiting, takes: Vec::new() };
        Runs { entries: models.into_iter().map(entry).collect(), running: None, start }
    }

    /// The one running now, or the last to run.
    pub fn current(&self) -> Option<&Entry> {
        self.entries.iter().find(|e| !e.stage.over()).or(self.entries.last())
    }

    pub fn over(&self) -> bool {
        self.entries.iter().all(|e| e.stage.over())
    }

    pub fn any_done(&self) -> bool {
        self.entries.iter().any(|e| e.stage == Stage::Done)
    }

    pub fn failed(&self) -> impl Iterator<Item = (&Entry, &str)> {
        self.entries.iter().filter_map(|e| match &e.stage {
            Stage::Failed(why) => Some((e, why.as_str())),
            _ => None,
        })
    }

    /// Start the next model if none is running and take in what has been reported.
    /// True if there's something new to show.
    pub fn step(&mut self) -> bool {
        let Some((i, (_, events))) = &self.running else {
            let Some(i) = self.entries.iter().position(|e| !e.stage.over()) else { return false };
            self.entries[i].stage = match (self.start)(&self.entries[i].id) {
                Ok(running) => {
                    self.running = Some((i, running));
                    Stage::Starting
                }
                Err(e) => Stage::Failed(e),
            };
            return true;
        };
        let entry = &mut self.entries[*i];
        let mut news = false;
        while !entry.stage.over() {
            entry.stage = match events.try_recv() {
                Ok(Event::Downloading { done, total, .. }) => Stage::Downloading(done, total),
                Ok(Event::Loading { .. }) => Stage::Starting,
                Ok(Event::Clip { set, done, total, take, .. }) if set == SET => {
                    entry.takes.push(take);
                    Stage::Hearing(done, total)
                }
                Ok(Event::Clip { .. }) => continue,
                Ok(Event::Finished { .. }) => Stage::Done,
                Ok(Event::Failed { message, .. }) => Stage::Failed(message),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Stage::Failed("It stopped before it finished.".into()),
            };
            news = true;
        }
        if entry.stage.over() {
            self.running = None;
        }
        news
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn fake(model: &str) -> Result<Running, String> {
        if model == "missing" {
            return Err("not here".into());
        }
        let (tx, rx) = channel();
        let m = model.to_string();
        tx.send(Event::Downloading { model: m.clone(), done: 5, total: Some(10) }).unwrap();
        tx.send(Event::Loading { model: m.clone() }).unwrap();
        for (set, done) in [("ami", 1), (SET, 1), (SET, 2)] {
            let take = Take { file: format!("{done}.wav"), text: "hello".into(), secs: 1.0, took: 0.1, words: None };
            tx.send(Event::Clip { model: m.clone(), set: set.into(), done, total: 2, take }).unwrap();
        }
        if model != "crashes" {
            tx.send(Event::Finished { model: m }).unwrap();
        }
        Ok((Box::new(()), rx))
    }

    #[test]
    fn runs_each_in_turn_and_carries_on_past_a_failure() {
        let names = ["missing", "crashes", "works"].map(|m| (m.to_string(), m.to_string()));
        let mut runs = Runs::new(names.to_vec(), fake);
        for _ in 0..20 {
            runs.step();
        }
        assert!(runs.over() && runs.any_done());
        assert!(!runs.step());
        let failed: Vec<(&str, &str)> = runs.failed().map(|(e, why)| (e.id.as_str(), why)).collect();
        assert_eq!(failed, [("missing", "not here"), ("crashes", "It stopped before it finished.")]);
        assert_eq!((runs.entries[2].takes.len(), &runs.entries[2].stage), (2, &Stage::Done));
    }
}
