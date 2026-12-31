//! Running a model in a separate process and hearing how it goes, line by line.
//! The app only ever runs models this way.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Take, store};

/// What the process reports, one JSON object a line on its standard output.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Bytes so far, and in all if known.
    Downloading { model: String, done: u64, total: Option<u64> },
    Loading { model: String },
    /// One clip written: `done` of `total` in this set.
    Clip { model: String, set: String, done: usize, total: usize, take: Take },
    Finished { model: String },
    /// Said plainly enough to show.
    Failed { model: String, message: String },
}

/// A run in progress. Dropping it stops it.
pub struct Job {
    child: Arc<Mutex<Child>>,
    stopped: Arc<AtomicBool>,
}

impl Job {
    /// Run a model (an id from the list, or one the person added) over these sets, or all if empty.
    /// `again` ignores takes already written.
    ///
    /// The last event is Finished or Failed. After `stop` there may be neither: the channel just closes.
    pub fn run(model: &str, sets: &[&str], again: bool) -> Result<(Job, Receiver<Event>), String> {
        Job::run_on(model, sets, again, false)
    }

    /// The same over the leaderboard's full sets, those that are here whole.
    pub fn run_full(model: &str, sets: &[&str]) -> Result<(Job, Receiver<Event>), String> {
        Job::run_on(model, sets, false, true)
    }

    fn run_on(model: &str, sets: &[&str], again: bool, full: bool) -> Result<(Job, Receiver<Event>), String> {
        let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program: {e}"))?;
        let mut command = Command::new(exe);
        command.args(["worker", "run", model, "--json", "--root"]).arg(store::root());
        if !sets.is_empty() {
            command.args(["--sets", &sets.join(",")]);
        }
        if again {
            command.arg("--again");
        }
        if full {
            command.arg("--standard");
        }
        Job::start(command, model)
    }

    /// Download full sets, or carry on where that stopped. Each Downloading event is one set's:
    /// its name, and its bytes so far and in all.
    pub fn fetch_full(sets: &[&str]) -> Result<(Job, Receiver<Event>), String> {
        let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program: {e}"))?;
        let mut command = Command::new(exe);
        command.args(["worker", "fetch", "--full", "--json", "--root"]).arg(store::root()).args(sets);
        Job::start(command, "")
    }

    /// The noise test for a model, in `dir` if it isn't on either list. Resumes. Clips come as the set "noise".
    pub fn noise(model: &str, dir: Option<&std::path::Path>) -> Result<(Job, Receiver<Event>), String> {
        let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program: {e}"))?;
        let mut command = Command::new(exe);
        command.args(["worker", "run", model]).args(dir).args(["--noise", "--json", "--root"]).arg(store::root());
        Job::start(command, model)
    }

    /// Download `per_set` test clips of each public set. Says nothing until Finished or Failed.
    pub fn fetch(per_set: u64) -> Result<(Job, Receiver<Event>), String> {
        let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program: {e}"))?;
        let mut command = Command::new(exe);
        command.args(["worker", "fetch", "--per-set", &per_set.to_string(), "--root"]).arg(store::root());
        Job::start(command, "")
    }

    /// Download the clips of another language. Reports how far it's got.
    pub fn fetch_language(code: &str) -> Result<(Job, Receiver<Event>), String> {
        let exe = std::env::current_exe().map_err(|e| format!("couldn't find this program: {e}"))?;
        let mut command = Command::new(exe);
        command.args(["worker", "fetch", "--language", code, "--json", "--root"]).arg(store::root());
        Job::start(command, "")
    }

    fn start(mut command: Command, model: &str) -> Result<(Job, Receiver<Event>), String> {
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().map_err(|e| format!("couldn't start the model: {e}"))?;
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let job = Job { child: Arc::new(Mutex::new(child)), stopped: Arc::default() };
        let (child, stopped) = (job.child.clone(), job.stopped.clone());
        let complaints = thread::spawn(move || last_words(err));
        let (tx, rx) = channel();
        let model = model.to_string();
        thread::spawn(move || {
            let (mut over, mut loading) = (false, false);
            // Model libraries print now and then; only our own lines count.
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let Ok(event) = serde_json::from_slice::<Event>(&line) else { continue };
                over |= matches!(event, Event::Finished { .. } | Event::Failed { .. });
                loading = matches!(event, Event::Loading { .. });
                let _ = tx.send(event);
            }
            let status = loop {
                match child.lock().unwrap().try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) => {}
                    Err(_) => break None,
                }
                thread::sleep(Duration::from_millis(20));
            };
            let why = complaints.join().unwrap_or_default();
            if over || stopped.load(Ordering::SeqCst) {
                return;
            }
            let _ = tx.send(match status {
                // A download has nothing more to say than that it ended well.
                Some(s) if s.success() && model.is_empty() => Event::Finished { model },
                _ if model.is_empty() => Event::Failed { model, message: if why.is_empty() { "The download stopped".into() } else { why } },
                _ => Event::Failed { model, message: plainly(loading, status, &why) },
            });
        });
        Ok((job, rx))
    }

    pub fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Already ended is fine too.
        let _ = self.child.lock().unwrap().kill();
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
    }
}

fn plainly(loading: bool, status: Option<ExitStatus>, why: &str) -> String {
    let what = if loading { "This model couldn't be loaded" } else { "The model stopped before it was done" };
    if loading && why.is_empty() {
        return format!("{what}. One of its files may be damaged, or need a newer version of sherpa-onnx.");
    }
    match (why, status.and_then(|s| s.code())) {
        ("", Some(code)) => format!("{what} (exit code {code})."),
        ("", None) => format!("{what}."),
        (why, _) => format!("{what}: {why}"),
    }
}

/// The last line of its errors worth showing. Reads to the end, so the process never waits on us.
fn last_words(from: impl Read) -> String {
    let mut lines = VecDeque::new();
    for line in BufReader::new(from).split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        if let Some(line) = useful(line.rsplit('\r').find(|l| !l.trim().is_empty()).unwrap_or_default()) {
            lines.push_back(line);
            if lines.len() > 20 {
                lines.pop_front();
            }
        }
    }
    lines.pop_back().unwrap_or_default()
}

/// A line without sherpa-onnx's "D:\...\file.cc:Function:123 " in front, if it says anything.
fn useful(line: &str) -> Option<String> {
    let mut line = line.trim();
    if let Some((_, rest)) = [".cc:", ".h:"].iter().find_map(|e| line.split_once(e)) {
        let mut parts = rest.splitn(2, ' ');
        if parts.next().and_then(|p| p.rsplit(':').next()).is_some_and(|n| n.parse::<u32>().is_ok()) {
            line = parts.next().unwrap_or_default().trim();
        }
    }
    let noise = ["note:", "stack backtrace", "thread '", "fatal runtime error"].iter().any(|n| line.starts_with(n));
    (line.chars().any(char::is_alphabetic) && !noise).then(|| line.chars().take(300).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_that_says_why() {
        let log = "ok\r 3 of 9\nD:\\a\\sherpa-onnx\\csrc\\offline-ctc-model.cc:GetModelType:78 No model_type in the metadata!\n\n---\n";
        assert_eq!(last_words(log.as_bytes()), "No model_type in the metadata!");
        assert_eq!(last_words("it broke\nnote: run with RUST_BACKTRACE=1\n".as_bytes()), "it broke");
        assert_eq!(last_words(&b""[..]), "");
    }

    #[test]
    fn events_read_back() {
        let line = r#"{"event":"downloading","model":"x","done":5,"total":null}"#;
        assert!(matches!(serde_json::from_str(line), Ok(Event::Downloading { done: 5, total: None, .. })));
    }
}
