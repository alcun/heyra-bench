//! Word error rate per set and speed per model: printed, and as one HTML page.
//! Counted by the Open ASR Leaderboard's rules, with the bench's own stricter count beside.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::compare::{Call, Scores};
use crate::fetch::{self, Ref, Session};
use crate::languages::{self, Claim, Language};
use crate::leaderboard;
use crate::store::Library;
use crate::wer::{errors, normalise, normalise_meant};
use crate::{Meta, Take};

pub(crate) struct Score {
    pub errors: usize,
    pub words: usize,
}

impl Score {
    pub fn rate(&self) -> Option<f32> {
        (self.words > 0).then(|| 100.0 * self.errors as f32 / self.words as f32)
    }
}

struct Column {
    set: String,
    title: String,
    /// Scored against the cleaned-up reference.
    clean: bool,
    /// Counts toward the average, as on the leaderboard.
    board: bool,
}

struct Row {
    meta: Meta,
    /// Words wrong in every 100, by column.
    rates: Vec<Option<f64>>,
    /// The leaderboard sets' average, by its rules.
    average: Option<f64>,
    /// The same sets by the bench's own count, and that with fillers ignored on both sides.
    own: Option<f32>,
    meant: Option<f32>,
    audio: f32,
    spent: f32,
    takes: Vec<Vec<Take>>,
}

pub(crate) fn load_takes(path: &Path) -> Vec<Take> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub(crate) fn score(refs: &[Ref], takes: &[Take], clean: bool, norm: fn(&str) -> Vec<String>) -> Score {
    let mut s = Score { errors: 0, words: 0 };
    for (r, t) in refs.iter().zip(takes) {
        let reference = norm(if clean { r.clean.as_deref().unwrap_or(&r.text) } else { &r.text });
        s.errors += errors(&reference, &norm(&t.text));
        s.words += reference.len();
    }
    s
}

/// The bench's own count, with a long recording's clips joined up first.
fn own_score(refs: &[Ref], sessions: &[Session], takes: &[Take], norm: fn(&str) -> Vec<String>) -> Score {
    let mut s = Score { errors: 0, words: 0 };
    for (said, heard) in leaderboard::pairs(refs, sessions, takes) {
        let said = norm(&said);
        s.errors += errors(&said, &norm(&heard));
        s.words += said.len();
    }
    s
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Languages other than English, each on its own: every model that speaks it, how far behind
/// the best it is, and whether that gap is clear.
pub fn report_languages(root: &Path, spoken: &[&Language]) {
    let library = Library::load(root);
    let scores = Scores::languages(&library);
    let mut columns = Vec::new();
    for l in spoken {
        match scores.columns.iter().position(|c| c.set == l.set()) {
            Some(c) => {
                columns.push(c);
                standings(&library, &scores, l.name, &[c]);
            }
            None => println!("\n{}: no clips here yet, `heyra-bench fetch --language {}`", l.name, l.code),
        }
        let no = library.runs.iter().filter(|r| languages::claim(r.languages.as_deref(), l) == Claim::No).map(|r| r.title.as_str());
        let no = no.collect::<Vec<_>>().join(", ");
        if !no.is_empty() {
            println!("  Not made for {}: {no}", l.name);
        }
    }
    if columns.len() > 1 {
        standings(&library, &scores, &format!("All {} together, each counting the same", columns.len()), &columns);
    }
    println!("\nWords wrong in every 100, fewer is better, by the Open ASR Leaderboard's rules for other languages.");
    println!("The range is where the gap falls 95 times in 100 when the clips are drawn again. Never part of the English average.");
}

fn standings(library: &Library, scores: &Scores, title: &str, columns: &[usize]) {
    let view = scores.view(columns);
    println!("\n{title}, {} clips", view.clips);
    for m in &view.models {
        let best = view.models[0].run;
        let gap = scores.versus(m.run, best, columns).filter(|_| m.run != best).map_or_else(String::new, |v| {
            let call = match v.call() {
                Call::Worse => "clearly behind",
                Call::Better => "ahead",
                Call::TooClose => "too close to call",
                Call::TooFew => "too few clips to say",
            };
            format!("{:+.2}  ({:+.2} to {:+.2})  {call}", v.diff, v.low, v.high)
        });
        println!("  {:<38} {:>6.2}   {gap}", scores.runs[m.run].title, m.rate);
    }
    for &(run, has) in &view.left_out {
        println!("  {:<38} has {has} of {} clips so far", library.runs[run].title, view.of);
    }
}

/// The quick sample.
pub fn report(data: &Path, results: &Path) {
    write(data, results, false)
}

/// The leaderboard's sets in full.
pub fn report_full(data: &Path, results: &Path) {
    write(data, results, true)
}

fn write(data: &Path, results: &Path, full: bool) {
    let mut sets = crate::shareable_sets(data);
    // A set still downloading has no refs yet.
    sets.retain(|s| !fetch::load_refs(&data.join(s)).is_empty());
    let refs: Vec<Vec<Ref>> = sets.iter().map(|s| fetch::load_refs(&data.join(s))).collect();
    let sessions: Vec<Vec<Session>> = sets.iter().map(|s| fetch::load_sessions(&data.join(s))).collect();
    let on_board = |name: &str| {
        if full { fetch::FULL.iter().any(|s| s.name == name) } else { name != "disfluency" && fetch::SETS.iter().any(|s| s.name == name) }
    };
    let mut columns = Vec::new();
    for (i, set) in sets.iter().enumerate() {
        let title = fetch::title(set).unwrap_or(set).to_string();
        let board = on_board(set);
        if refs[i].iter().any(|r| r.clean.is_some()) {
            columns.push(Column { set: set.clone(), title: format!("{title}, word for word"), clean: false, board });
            columns.push(Column { set: set.clone(), title: format!("{title}, cleaned up"), clean: true, board });
        } else {
            columns.push(Column { set: set.clone(), title, clean: false, board });
        }
    }

    // An average over some of the full sets would pass for one over all of them.
    let whole = !full || columns.iter().filter(|c| c.board).count() == fetch::FULL.len();

    let mut models: Vec<String> = fs::read_dir(results)
        .unwrap_or_else(|_| crate::die("no results yet: run `heyra-bench run` first"))
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("model.json").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    models.sort();
    let mut rows: Vec<Row> = models
        .iter()
        .map(|m| {
            let meta: Meta = serde_json::from_str(&fs::read_to_string(results.join(m).join("model.json")).unwrap()).unwrap();
            let takes: Vec<Vec<Take>> = sets.iter().map(|s| load_takes(&results.join(m).join(format!("{s}.jsonl")))).collect();
            let at = |c: &Column| sets.iter().position(|s| *s == c.set).unwrap();
            // Only a set finished for this model is scored.
            let done = |c: &Column| takes[at(c)].len() >= refs[at(c)].len();
            let rates: Vec<Option<f64>> = columns
                .iter()
                .map(|c| {
                    let i = at(c);
                    if !done(c) {
                        None
                    } else if refs[i].iter().any(|r| r.clean.is_some()) {
                        // The leaderboard drops fillers, which are what this set is about.
                        score(&refs[i], &takes[i], c.clean, normalise).rate().map(f64::from)
                    } else {
                        leaderboard::rate(leaderboard::score_set(&refs[i], &sessions[i], &takes[i]))
                    }
                })
                .collect();
            let board = || columns.iter().zip(&rates).filter(|(c, _)| c.board && whole);
            let average = board().map(|(_, r)| *r).collect::<Option<Vec<_>>>().and_then(|r| leaderboard::average(&r));
            let mean = |norm: fn(&str) -> Vec<String>| {
                let rate = |c: &Column| done(c).then(|| own_score(&refs[at(c)], &sessions[at(c)], &takes[at(c)], norm).rate()).flatten();
                let rates = board().map(|(c, _)| rate(c)).collect::<Option<Vec<f32>>>()?;
                (!rates.is_empty()).then(|| rates.iter().sum::<f32>() / rates.len() as f32)
            };
            let (own, meant) = (mean(normalise), mean(normalise_meant));
            let all = takes.iter().flatten();
            let (audio, spent) = all.fold((0.0, 0.0), |(a, s), t| (a + t.secs, s + t.took));
            Row { meta, rates, average, own, meant, audio, spent, takes }
        })
        .collect();
    rows.sort_by(|a, b| a.average.unwrap_or(99.0).total_cmp(&b.average.unwrap_or(99.0)));

    // ---- the table, printed ----
    let cell = |r: Option<f64>| r.map_or("  -  ".into(), |r| format!("{r:5.2}"));
    print!("{:<26} {:>5} {:>6} {:>6} {:>6} {:>6}", "model", "MB", "speed", "avg", "own", "meant");
    for c in &columns {
        print!(" {:>7}", c.set.chars().take(7).collect::<String>() + if c.clean { "*" } else { "" });
    }
    println!();
    for row in &rows {
        print!(
            "{:<26} {:>5.0} {:>5.0}x {:>6} {:>6} {:>6}",
            row.meta.name,
            crate::compare::size_mb(&row.meta).unwrap_or(row.meta.mb),
            row.audio / row.spent.max(1e-6),
            cell(row.average),
            cell(row.own.map(f64::from)),
            cell(row.meant.map(f64::from))
        );
        for r in &row.rates {
            print!(" {:>7}", cell(*r));
        }
        println!();
    }
    println!("% of words wrong, lower is better. avg: the leaderboard sets, counted by the Open ASR Leaderboard's rules, as is each set.");
    println!("own: the same sets by this bench's own count, where every \"um\" and \"20\" for \"twenty\" matters. meant: that, fillers ignored.");
    println!("Off the cuff is by the bench's own count; *: against its cleaned-up transcript. None of these are official leaderboard scores.");
    if full && !whole {
        println!("No average until all {} full sets are here: `heyra-bench fetch --full`.", fetch::FULL.len());
    }

    // ---- the page ----
    let clips: usize = refs.iter().map(Vec::len).sum();
    let hours = rows.first().map_or(0.0, |r| r.audio / 3600.0);
    let mut html = String::new();
    let best: Vec<Option<f64>> =
        (0..columns.len()).map(|i| rows.iter().filter_map(|r| r.rates[i]).min_by(f64::total_cmp)).collect();
    let best_avg = rows.iter().filter_map(|r| r.average).min_by(f64::total_cmp);
    let best_own = rows.iter().filter_map(|r| r.own).min_by(f32::total_cmp);
    let best_meant = rows.iter().filter_map(|r| r.meant).min_by(f32::total_cmp);
    let _ = write!(
        html,
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Heyra bench</title>
<link href="https://fonts.googleapis.com/css2?family=IBM+Plex+Mono:wght@400;500&family=IBM+Plex+Sans:wght@400;500;600&display=swap" rel="stylesheet">
<style>
:root{{--ground:#1f2026;--raised:#272932;--line:#343743;--cream:#ede0c4;--slate:#8a9aa6;--dim:#5b6470;--gold:#d9a86a}}
*{{box-sizing:border-box}}
body{{margin:0;background:var(--ground);color:var(--cream);font:15px/1.55 "IBM Plex Sans",system-ui,sans-serif}}
main{{max-width:1100px;margin:0 auto;padding:48px 16px 80px}}
h1{{font-size:28px;font-weight:600;margin:0 0 6px}}
h2{{font-size:18px;font-weight:600;margin:48px 0 12px}}
p{{color:var(--slate);margin:0 0 12px;max-width:68ch}}
.label{{font:500 11px "IBM Plex Mono",monospace;letter-spacing:.08em;text-transform:uppercase;color:var(--slate)}}
.wrap{{overflow-x:auto;border:1px solid var(--line);border-radius:10px;background:var(--raised)}}
table{{border-collapse:collapse;width:100%;font:13px "IBM Plex Mono",monospace}}
th,td{{padding:10px 12px;text-align:right;white-space:nowrap;border-bottom:1px solid var(--line)}}
th{{font-weight:500;color:var(--slate);font-size:11px;vertical-align:bottom;white-space:normal;min-width:76px}}
th:first-child,td:first-child{{text-align:left;position:sticky;left:0;background:var(--raised)}}
tr:last-child td{{border-bottom:0}}
td.best{{color:var(--gold);font-weight:500}}
td.avg{{font-weight:500}}
.ex{{border:1px solid var(--line);border-radius:10px;background:var(--raised);padding:14px 16px;margin:0 0 10px}}
.ex .line{{display:grid;grid-template-columns:150px 1fr;gap:12px;padding:3px 0}}
.ex .who{{font:12px "IBM Plex Mono",monospace;color:var(--slate)}}
.ex .ref{{color:var(--slate)}}
@media (max-width:640px){{.ex .line{{grid-template-columns:1fr;gap:0}}}}
</style></head><body><main>
<div class="label">Heyra bench</div>
<h1>Which speech model gets the most words right</h1>
<p>{clips} clips, {hours:.1} hours of speech per model, run through sherpa-onnx as Heyra runs it. Numbers are the share of words wrong: lower is better. Gold is the best in each column.</p>
<div class="wrap"><table><thead><tr><th>Model</th><th>Download</th><th>Speed</th><th>Average</th><th>Average, own count</th><th>Own count, “um”s ignored</th>"#
    );
    for c in &columns {
        let _ = write!(html, "<th>{}</th>", escape(&c.title));
    }
    html.push_str("</tr></thead><tbody>");
    for row in &rows {
        let (avg, own) = (row.average, row.own);
        let _ = write!(
            html,
            "<tr><td>{}</td><td>{:.0} MB</td><td>{:.0}x</td><td class=\"avg{}\">{}</td><td class=\"{}\">{}</td><td class=\"{}\">{}</td>",
            escape(&row.meta.name),
            crate::compare::size_mb(&row.meta).unwrap_or(row.meta.mb),
            row.audio / row.spent.max(1e-6),
            if avg.is_some() && avg == best_avg { " best" } else { "" },
            avg.map_or("–".into(), |a| format!("{a:.2}")),
            if own.is_some() && own == best_own { "best" } else { "" },
            own.map_or("–".into(), |a| format!("{a:.2}")),
            if row.meant.is_some() && row.meant == best_meant { "best" } else { "" },
            row.meant.map_or("–".into(), |a| format!("{a:.2}"))
        );
        for (i, &rate) in row.rates.iter().enumerate() {
            let class = if rate.is_some() && rate == best[i] { " class=\"best\"" } else { "" };
            let _ = write!(html, "<td{class}>{}</td>", rate.map_or("–".into(), |r| format!("{r:.2}")));
        }
        html.push_str("</tr>");
    }
    let _ = write!(
        html,
        "</tbody></table></div><p style=\"margin-top:12px\">Speed is seconds of audio per second of work. {} \
         Each set and the average are counted by the Open ASR Leaderboard's rules: “um”s dropped, “twenty” and “20” the same, \
         spellings and split words evened out. These aren't official leaderboard scores. The own count is stricter: every filler, \
         number and spelling has to match. “Off the cuff” uses it, and “cleaned up” scores against a transcript with the “um”s, \
         restarts and repeats taken out.</p>",
        if full {
            "The average is over the leaderboard's public sets in full; its own average also counts two private sets."
        } else {
            "The average is over a sample of each of seven leaderboard sets, not the whole of them."
        }
    );

    // Where the models disagree most: a few clips per set, side by side.
    if rows.len() > 1 {
        html.push_str("<h2>Where they differ</h2><p>The clips in each set where the models' word errors differ most.</p>");
        for (i, set) in sets.iter().enumerate() {
            // A long recording's pieces have no transcripts of their own.
            if !sessions[i].is_empty() {
                continue;
            }
            let mut spread: Vec<(usize, usize)> = (0..refs[i].len())
                .filter(|&k| rows.iter().all(|r| r.takes[i].len() > k) && crate::fetch::fit_to_show(&refs[i][k].text))
                .map(|k| {
                    let reference = leaderboard::words(&refs[i][k].text);
                    let e: Vec<usize> =
                        rows.iter().map(|r| leaderboard::errors(&reference, &leaderboard::words(&r.takes[i][k].text))).collect();
                    (k, e.iter().max().unwrap() - e.iter().min().unwrap())
                })
                .filter(|&(_, d)| d > 0)
                .collect();
            spread.sort_by_key(|&(_, d)| std::cmp::Reverse(d));
            if spread.is_empty() {
                continue;
            }
            let title = columns.iter().find(|c| c.set == *set).map_or(set.as_str(), |c| c.title.as_str());
            let _ = write!(html, "<div class=\"label\" style=\"margin:24px 0 8px\">{}</div>", escape(title.split(", ").next().unwrap()));
            for &(k, _) in spread.iter().take(3) {
                let _ = write!(html, "<div class=\"ex\"><div class=\"line\"><span class=\"who\">Said</span><span class=\"ref\">{}</span></div>", escape(&refs[i][k].text));
                for row in &rows {
                    let _ = write!(html, "<div class=\"line\"><span class=\"who\">{}</span><span>{}</span></div>", escape(&row.meta.name), escape(&row.takes[i][k].text));
                }
                html.push_str("</div>");
            }
        }
    }
    html.push_str("</main></body></html>\n");
    let path = results.join("report.html");
    fs::write(&path, html).unwrap();
    println!("wrote {}", path.display());
}
