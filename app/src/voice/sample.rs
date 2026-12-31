//! Made-up recordings and models, to look at the screen without a microphone, a model or
//! anyone's voice. Debug builds only: HEYRA_BENCH_VOICE_STEP opens on a step with these, in a
//! folder of their own beside the program.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::Arc;
use std::time::Duration;

use bench_core::job::Event;
use bench_core::store::Library;
use bench_core::{Meta, Take};
use gpui::{AsyncApp, Context, WeakEntity, px};

use super::takes::{self, SET, passages};
use super::{Clip, Phase, Step, Voice};
use crate::recorder;

pub fn root() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().unwrap_or(Path::new(".")).join("voice-sample")
}

/// Mistakes such models might make, so the marks have something to show.
fn hear(model: &str, n: usize, text: &str) -> String {
    let slips: &[(usize, &str, &str)] = match model {
        "parakeet-v3-rebuilt" => &[(1, "Aberystwyth", "Aberystwith"), (6, "weir", "where")],
        "fluid-speech-mini" => &[(1, "Siobhan", "Shivorn"), (3, "null", "no"), (6, "weir, ", "")],
        _ => &[
            (0, "telly", "tele"),
            (1, "Siobhan and Rajesh", "Chevonne and Rogers"),
            (1, "Magdalena", "Magda Lena"),
            (2, "quote ", ""),
            (3, "parser returns null", "pasta returns now"),
            (4, "Yeah, no, I'm", "No, I'm"),
            (5, "Priya", "Prior"),
            (6, "weir", "wear"),
            (7, "worth ", ""),
        ],
    };
    slips.iter().filter(|s| s.0 == n).fold(text.to_string(), |t, (_, from, to)| t.replace(from, to))
}

/// A sample folder with this many passages recorded and these models run on them.
pub fn prepare(recorded: usize, models: &[&str]) -> PathBuf {
    let (root, passages) = (root(), passages());
    let _ = takes::delete_all(&root);
    for n in 0..recorded {
        let sound = crate::recorder::pretend_speech(8.0 + n as f32, 16_000);
        takes::save(&root, &passages, n, &sound, 16_000).expect("sample take");
    }
    for m in models {
        for n in 0..recorded {
            write(&root, m, n, &hear(m, n, &passages[n].text));
        }
    }
    root
}

fn write(root: &Path, model: &str, n: usize, text: &str) -> Take {
    use std::io::Write;
    let dir = root.join("results").join(model);
    std::fs::create_dir_all(&dir).expect("sample results");
    let meta = Meta {
        name: model.into(),
        dir: String::new(),
        mb: 0.0,
        load_secs: 0.0,
        pad: 0.0,
        tail: 0.0,
        threads: 4,
        provider: "cpu".into(),
        hotwords: None,
        machine: "sample".into(),
        as_app: true,
        languages: None,
    };
    std::fs::write(dir.join("model.json"), serde_json::to_string(&meta).unwrap()).expect("sample results");
    let take = Take { file: takes::file(n), text: text.into(), secs: 8.0, took: 0.4, words: None };
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{SET}.jsonl"))).expect("sample results");
    writeln!(file, "{}", serde_json::to_string(&take).unwrap()).expect("sample results");
    take
}

/// A model that takes a second a passage and writes results where the real one would, but only
/// ever into the sample folder.
pub fn start(model: &str) -> Result<(Box<dyn std::any::Any>, Receiver<Event>), String> {
    let (tx, rx) = channel();
    let model = model.to_string();
    std::thread::spawn(move || {
        let (root, passages) = (root(), passages());
        let kept: Vec<usize> = takes::load(&root, &passages).iter().enumerate().filter(|k| *k.1).map(|k| k.0).collect();
        let _ = std::fs::remove_file(root.join("results").join(&model).join(format!("{SET}.jsonl")));
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        let mut events = vec![Event::Loading { model: model.clone() }];
        if model != "parakeet-v3-rebuilt" {
            events.insert(0, Event::Downloading { model: model.clone(), done: 212_000_000, total: Some(487_000_000) });
        }
        for e in events {
            if tx.send(e).is_err() {
                return;
            }
            wait(600);
        }
        for (i, &n) in kept.iter().enumerate() {
            wait(700);
            let take = write(&root, &model, n, &hear(&model, n, &passages[n].text));
            let clip = Event::Clip { model: model.clone(), set: SET.into(), done: i + 1, total: kept.len(), take };
            if tx.send(clip).is_err() {
                return;
            }
        }
        let _ = tx.send(Event::Finished { model });
    });
    Ok((Box::new(()), rx))
}

impl Voice {
    /// Straight to a step, with made-up recordings, models and microphone.
    pub(super) fn open_sample(&mut self, cx: &mut Context<Self>) {
        let Ok(step) = std::env::var("HEYRA_BENCH_VOICE_STEP") else { return };
        const MODELS: [&str; 3] = ["parakeet-v3-rebuilt", "fluid-speech-mini", "bark-3.0-clean"];
        self.sample = true;
        let (recorded, models) = match step.as_str() {
            "start" => (0, 0),
            "resume" | "read" | "recording" | "review" => (2, 0),
            "clear" | "heard" => (8, 3),
            "few" => (3, 3),
            "one" => (8, 1),
            "result" | "delete" => (8, 2),
            "tour" => (6, 0),
            _ => (8, 0),
        };
        // "result" shows two close models, "clear" adds one well behind.
        let root = prepare(recorded, &MODELS[..models]);
        self.bench.update(cx, |b, _| {
            b.library = Arc::new(Library::load(&root));
            b.player.set_cues(false);
        });
        self.kept = Some(takes::load(&root, &self.passages));
        match step.as_str() {
            "read" => self.open_passage(2, cx),
            "recording" => {
                self.open_passage(2, cx);
                // Once the made-up microphone is going.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(400)).await;
                    let _ = this.update(cx, |this, cx| this.begin(cx));
                })
                .detach();
            }
            "review" => {
                (self.step, self.at, self.phase) = (Step::Read, 2, Phase::Review { saved: false });
                let mut clip = Clip::new(2, recorder::pretend_speech(11.0, 16_000), 16_000);
                clip.at = 4.0;
                self.clip = Some(clip);
            }
            "models" => self.open_models(cx),
            "running" => {
                self.open_models(cx);
                self.run_models(cx);
            }
            "result" | "clear" | "few" | "one" | "empty" => self.step = Step::Result,
            "heard" => {
                self.step = Step::Result;
                self.scroll.set_offset(gpui::point(px(0.), px(-1480.)));
            }
            "tour" => self.tour(cx),
            "delete" => self.deleting = true,
            _ => {}
        }
    }

    /// The whole thing, start to finish, through the same calls the keys and buttons make.
    /// Says how it went on stderr, then quits.
    fn tour(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let ok = tour(&this, cx).await;
            eprintln!("tour: {}", if ok.is_some() { "done" } else { "FAILED" });
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }
}

async fn tour(this: &WeakEntity<Voice>, cx: &mut AsyncApp) -> Option<()> {
    /// Wait for something to become true, up to 20 seconds.
    async fn until(this: &WeakEntity<Voice>, cx: &mut AsyncApp, what: &str, is: impl Fn(&Voice) -> bool) -> Option<()> {
        for _ in 0..400 {
            if this.update(cx, |v, _| is(v)).ok()? {
                eprintln!("tour: {what}");
                return Some(());
            }
            cx.background_executor().timer(Duration::from_millis(50)).await;
        }
        let now = this.update(cx, |v, _| format!("{:?} {:?} {:?}", v.step, v.phase, v.notice)).ok()?;
        eprintln!("tour: never got to: {what}; at {now}");
        None
    }
    let live = |v: &Voice| v.phase == Phase::Ready && v.recorder.as_ref().is_some_and(|r| r.state() == recorder::State::Live);
    let root = root();
    this.update(cx, |v, cx| v.carry_on(cx)).ok()?;
    until(this, cx, "passage 7, microphone open", |v| v.at == 6 && live(v)).await?;
    // Too short is refused.
    this.update(cx, |v, cx| (v.begin(cx), v.finish(cx))).ok()?;
    until(this, cx, "too short refused", |v| v.phase == Phase::Ready && v.notice.is_some()).await?;
    // Out of sight, the microphone closes and the take goes; back in sight it opens again.
    this.update(cx, |v, cx| v.begin(cx)).ok()?;
    let window = cx.update(|cx| cx.windows()[0]).ok()?;
    window.update(cx, |_, w, _| w.minimize_window()).ok()?;
    until(this, cx, "minimised, microphone closed", |v| v.recorder.is_none() && v.phase == Phase::Ready).await?;
    window.update(cx, |_, w, _| w.activate_window()).ok()?;
    until(this, cx, "back, microphone open", live).await?;
    for n in [6, 7] {
        until(this, cx, "ready to record", |v| v.at == n && live(v)).await?;
        this.update(cx, |v, cx| v.begin(cx)).ok()?;
        cx.background_executor().timer(Duration::from_millis(1300)).await;
        this.update(cx, |v, cx| v.finish(cx)).ok()?;
        until(this, cx, "recorded, microphone closed", |v| v.phase == Phase::Review { saved: false } && v.recorder.is_none()).await?;
        this.update(cx, |v, cx| v.keep(cx)).ok()?;
    }
    until(this, cx, "all kept, choosing models", |v| v.step == Step::Models && v.count() == 8).await?;
    this.update(cx, |v, cx| {
        v.choices.iter_mut().for_each(|c| c.on = c.id != "bark-3.0-clean");
        v.run_models(cx);
    })
    .ok()?;
    until(this, cx, "result", |v| v.step == Step::Result && matches!(&v.scored, Some(Some(s)) if s.rows.len() == 2)).await?;
    let verdict = this.update(cx, |v, _| v.scored.clone()).ok()???.verdict();
    eprintln!("tour: {} / {}", verdict.0, verdict.1);
    this.update(cx, |v, cx| {
        v.deleting = true;
        v.delete(cx);
    })
    .ok()?;
    until(this, cx, "deleted, back at the start", |v| v.step == Step::Start && v.kept.is_some() && v.count() == 0).await?;
    let left = root.join("data").join(SET).exists() || root.join("results/parakeet-v3-rebuilt").join(format!("{SET}.jsonl")).exists();
    eprintln!("tour: {}", if left { "recordings LEFT BEHIND" } else { "nothing left on disk" });
    (!left).then_some(())
}
