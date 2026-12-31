//! The results as one page to send to anyone: a single HTML file that loads nothing from
//! anywhere. Only the public sets are on it, only openly licensed audio, and neither the
//! computer's name nor any folder on it.

use std::fmt::Write as _;
use std::path::Path;

use crate::compare::{Scorer, MY_VOICE, marks, named, off_scale, plot, Mark, Plot, Point, Scores, Standing, View};
use crate::store::Library;

/// Sets whose audio may be passed on, with the credit each asks for.
pub const OPEN: [(&str, &str); 3] = [
    ("librispeech-clean", LIBRISPEECH),
    ("librispeech-other", LIBRISPEECH),
    ("voxpopuli", VOXPOPULI),
];
pub(crate) const LIBRISPEECH: &str = "Audiobook clips are from LibriSpeech (openslr.org/12) by Vassil Panayotov, Guoguo Chen, Daniel Povey \
    and Sanjeev Khudanpur, from LibriVox recordings, under CC BY 4.0 (creativecommons.org/licenses/by/4.0). \
    Converted to 16-bit WAV, otherwise unchanged.";
pub(crate) const VOXPOPULI: &str = "Parliament clips are from VoxPopuli (github.com/facebookresearch/voxpopuli), made from European Parliament \
    recordings (© European Union, 2009 to 2020, source: European Parliament) and released under CC0. Their transcripts are Artificial Analysis's corrected version, VoxPopuli-Cleaned-AA, \
    under Apache 2.0.";

pub struct Page<'a> {
    pub library: &'a Library,
    pub scores: &'a Scores,
    /// Whose speeds to show: `Scored::place`.
    pub place: &'a str,
    /// The models to put side by side in the clips, if any were chosen.
    pub pair: (Option<usize>, Option<usize>),
    pub clips: bool,
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            c => out.push(c),
        }
    }
    out
}

fn size(mb: Option<f32>) -> String {
    mb.map_or("Not known".into(), |mb| if mb >= 1000.0 { format!("{:.1} GB", mb / 1000.0) } else { format!("{mb:.0} MB") })
}

/// A tick without needless decimals.
pub fn number(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Write the page. Reads audio, so not on the UI thread.
pub fn save(page: &Page, to: &Path) -> Result<(), String> {
    let html = html(page)?;
    std::fs::write(to, html).map_err(|e| format!("Couldn't save it: {e}"))
}

pub fn html(page: &Page) -> Result<String, String> {
    let (scores, columns) = (page.scores, page.scores.board());
    // Not a choice the average makes for us: nothing of someone's own voice goes on a page.
    let columns: Vec<usize> = columns.into_iter().filter(|&c| scores.columns[c].set != MY_VOICE).collect();
    let runs: Vec<usize> = scores.view(&columns).models.iter().map(|m| m.run).filter(|&r| scores.runs[r].place == page.place).collect();
    let view = scores.among(&runs, &columns);
    if view.models.is_empty() {
        return Err("No model has finished the public clips yet".into());
    }
    let mut h = String::from(HEAD);
    let hours = view.secs / 3600.0;
    let amount = if hours >= 1.0 { format!("{hours:.1} hours") } else { format!("{:.0} minutes", view.secs / 60.0) };
    let count = if view.models.len() == 1 { "One model".to_string() } else { format!("{} models", view.models.len()) };
    let _ = write!(
        h,
        "<main><header><h1>Which speech model gets the most words right</h1><p>{count}, the same {} clips each: {amount} of speech of {} kinds, \
         all run on one computer.</p></header>",
        view.clips,
        view.columns.len()
    );
    h += "<section><figure>";
    svg(&mut h, "wide", scores, &view, 960.0, 520.0);
    svg(&mut h, "tall", scores, &view, 380.0, 480.0);
    h += "<figcaption>Higher is more accurate, further right is faster. A bigger dot is a bigger model on disk.";
    if view.models.iter().any(|m| scores.runs[m.run].mb.is_none()) {
        h += " A diamond is a model whose size isn't known.";
    }
    h += " Where a name doesn't fit, the number is its row in the table.</figcaption></figure></section>";
    table(&mut h, scores, &view);
    let credits = if page.clips { clips(&mut h, page, &view) } else { Vec::new() };
    let _ = write!(
        h,
        "<section class=\"note\"><h2>How it was measured</h2>\
         <p>Each model wrote down the same clips from the Open ASR Leaderboard's English test sets. The clips are a sample, \
         so these numbers won't match the leaderboard's own. They compare the models here with each other.</p>\
         <p>Words wrong counts every word that was swapped, missed or added, for every 100 words said. Capitals, punctuation, “um”s and how a number is spelled out don't count: these are the leaderboard's own rules. \
         The number is worked out for each kind of speech, then averaged, so each kind matters equally.</p>\
         <p>“Too close to call” means that, drawing the clips again at random, the gap to the best model isn't clear 95 times in 100.</p>\
         <p>Speed is seconds of speech written down per second of work, on one computer. Another computer will give other speeds.</p>"
    );
    for c in credits {
        let _ = write!(h, "<p>{}</p>", escape(c));
    }
    let _ = write!(h, "<p>Made with Heyra Bench {} on {}.</p></section></main></body></html>\n", env!("CARGO_PKG_VERSION"), today());
    Ok(h)
}

fn svg(h: &mut String, class: &str, scores: &Scores, view: &View, w: f32, hh: f32) {
    // System fonts differ: leave each name a little room to spare.
    let off = off_scale(&view.models.iter().map(|m| m.rate).collect::<Vec<_>>());
    let names: Vec<String> = view.models.iter().zip(&off).map(|(m, off)| named(&scores.runs[m.run].title, m.rate, *off)).collect();
    let points: Vec<Point> = view
        .models
        .iter()
        .zip(names.iter().zip(&off))
        .map(|(m, (name, &off))| Point { speed: m.speed, rate: m.rate, mb: scores.runs[m.run].mb, name: name.chars().count() as f32 * 7.4 + 4.0, off })
        .collect();
    let p: Plot = plot(&points, w, hh, 18.0);
    let _ = write!(
        h,
        "<svg class=\"{class}\" viewBox=\"0 0 {w} {hh}\" role=\"img\" aria-label=\"Words wrong in every 100 against speed, one dot per model. The table below has the numbers.\">"
    );
    for &(y, v) in &p.up {
        let _ = write!(h, "<path class=\"grid\" d=\"M{:.1} {y:.1}H{:.1}\"/><text class=\"num\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">{}</text>", p.left, p.right, p.left - 10.0, y + 4.0, number(v));
    }
    for &(x, v) in &p.across {
        let _ = write!(h, "<text class=\"num\" x=\"{x:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{}×</text>", p.bottom + 22.0, number(v));
    }
    let _ = write!(
        h,
        "<text class=\"axis\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">Times faster than real time</text><text class=\"axis\" x=\"{:.1}\" y=\"{:.1}\">Words wrong in every 100</text>",
        p.right, p.bottom + 44.0, p.left, p.top - 9.0
    );
    for d in &p.dots {
        if let Some((x, y)) = d.leader {
            let _ = write!(h, "<path class=\"lead\" d=\"M{:.1} {:.1}L{x:.1} {y:.1}\"/>", d.x, d.y);
        }
    }
    for (i, (d, m)) in p.dots.iter().zip(&view.models).enumerate() {
        let run = &scores.runs[m.run];
        let tip = format!("{}: {:.1} words wrong in every 100, {:.0} times faster than real time, {}", run.title, m.rate, m.speed, size(run.mb).to_lowercase().replace("mb", "MB").replace("gb", "GB"));
        let _ = write!(h, "<g><title>{}</title>", escape(&tip));
        if run.mb.is_some() {
            let _ = write!(h, "<circle class=\"dot{}\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"{:.1}\"/>", if i == 0 { " best" } else { "" }, d.x, d.y, d.r);
        } else {
            let _ = write!(h, "<path class=\"dot none\" d=\"M{:.1} {:.1}l5 5l-5 5l-5 -5z\"/>", d.x, d.y - 5.0);
        }
        if let Some((x, y)) = d.name {
            // Anchored on the side facing the dot, as the real width is only guessed.
            let w = points[i].name;
            let (x, anchor) = if x > d.x { (x, "start") } else if x + w < d.x { (x + w, "end") } else { (x + w / 2.0, "middle") };
            let _ = write!(h, "<text class=\"name\" x=\"{x:.1}\" y=\"{:.1}\" text-anchor=\"{anchor}\">{}</text>", y + 4.5, escape(&names[i]));
        } else {
            // No room for the name: its place in the table instead.
            let _ = write!(h, "<text class=\"place\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{}</text>", d.x, d.y + 3.5, i + 1);
        }
        h.push_str("</g>");
    }
    h.push_str("</svg>");
}

fn table(h: &mut String, scores: &Scores, view: &View) {
    h.push_str("<section><h2>The numbers</h2><p>Words wrong in every 100, fewer is better.</p><div class=\"wrap\"><table><thead><tr><th>Model</th><th>Average</th><th>Speed</th><th>On disk</th>");
    for &c in &view.columns {
        let _ = write!(h, "<th>{}</th>", escape(&scores.columns[c].title));
    }
    h.push_str("</tr></thead><tbody>");
    let row = |h: &mut String, i: usize, m: &Standing| {
        let run = &scores.runs[m.run];
        let note = if i == 0 { "<small>Fewest mistakes</small>" } else if m.near_best { "<small>Too close to the best to call</small>" } else { "" };
        let _ = write!(h, "<tr><th>{}. {}{note}</th><td class=\"avg\">{:.1}</td><td>{:.0}×</td><td>{}</td>", i + 1, escape(&run.title), m.rate, m.speed, size(run.mb));
        for &c in &view.columns {
            let _ = write!(h, "<td>{}</td>", m.by_column[c].map_or("–".into(), |r| format!("{r:.1}")));
        }
        h.push_str("</tr>");
    };
    for (i, m) in view.models.iter().enumerate() {
        row(h, i, m);
    }
    h.push_str("</tbody></table></div></section>");
}

/// One clip from each open set where the two models are furthest apart. Returns the credits due.
fn clips(h: &mut String, page: &Page, view: &View) -> Vec<&'static str> {
    let scores = page.scores;
    let on_page = |r: Option<usize>| r.filter(|r| view.models.iter().any(|m| m.run == *r));
    let first = on_page(page.pair.0).unwrap_or(view.models[0].run);
    // Not one that went badly wrong altogether, unless it was asked for.
    let off = off_scale(&view.models.iter().map(|m| m.rate).collect::<Vec<_>>());
    let usual = view.models.iter().zip(off).rev().filter(|x| !x.1).map(|x| x.0.run).find(|r| *r != first);
    let Some(second) = on_page(page.pair.1).filter(|r| *r != first).or(usual) else {
        return Vec::new();
    };
    let mut credits: Vec<&str> = Vec::new();
    let mut shown = String::new();
    for (set, credit) in OPEN {
        let Some(c) = scores.columns.iter().position(|c| c.set == set && !c.clean) else { continue };
        let Some(folder) = page.library.set(set) else { continue };
        // The first that can be read: a missing recording shouldn't stop the page.
        let found = scores.apart(first, second, c).into_iter().filter(|&i| crate::fetch::fit_to_show(&folder.refs[i].text)).take(5).find_map(|i| {
            let r = &folder.refs[i];
            let (samples, rate) = crate::read_audio(&folder.dir.join(&r.file)).ok()?;
            Some((r, wav(&samples, rate)?))
        });
        let Some((r, audio)) = found else { continue };
        let _ = write!(
            shown,
            "<article><h3>{}</h3><audio controls preload=\"none\" src=\"data:audio/wav;base64,{}\"></audio><p class=\"said\"><b>What was said</b>{}</p>",
            escape(&folder.title), base64(&audio), escape(&r.text)
        );
        for run in [first, second] {
            let Some(take) = page.library.run(&scores.runs[run].id).and_then(|m| m.take(set, &r.file)) else { continue };
            let _ = write!(shown, "<p class=\"take\"><b>{}</b>", escape(&scores.runs[run].title));
            for m in marks(Scorer::of(set), &r.text, &take.text) {
                let _ = match m {
                    Mark::Kept(w) => write!(shown, "{} ", escape(&w)),
                    Mark::Wrong { said, heard } => write!(shown, "<i class=\"wrong\" title=\"Said: {}\">{}</i> ", escape(&said), escape(&heard)),
                    Mark::Missed(w) => write!(shown, "<del>{}</del> ", escape(&w)),
                    Mark::Added(w) => write!(shown, "<ins>{}</ins> ", escape(&w)),
                };
            }
            shown.push_str("</p>");
        }
        shown.push_str("</article>");
        if !credits.contains(&credit) {
            credits.push(credit);
        }
    }
    if !shown.is_empty() {
        let _ = write!(
            h,
            "<section><h2>Hear where they differ</h2><p>Clips where {} and {} are furthest apart, so not typical ones. \
             A <i class=\"wrong\">wrong word</i>, a <del>missed</del> one and an <ins>added</ins> one are marked.</p>{shown}</section>",
            escape(&scores.runs[first].title), escape(&scores.runs[second].title)
        );
    }
    credits
}

fn wav(samples: &[f32], rate: u32) -> Option<Vec<u8>> {
    let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut out, spec).ok()?;
    for s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16).ok()?;
    }
    w.finalize().ok()?;
    Some(out.into_inner())
}

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            out.push(if k <= c.len() { SET[(n >> (18 - 6 * k)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// The date in UTC, as 2026-12-30.
fn today() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    date(secs / 86_400)
}

/// Days since 1970 as a date (Howard Hinnant's civil_from_days).
fn date(days: u64) -> String {
    let z = days + 719_468;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{month:02}-{:02}", yoe + z / 146_097 * 400 + (month <= 2) as u64, doy - (153 * mp + 2) / 5 + 1)
}

/// The policy makes "loads nothing" a promise the browser keeps.
const HEAD: &str = r##"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; media-src data:">
<title>Heyra Bench results</title>
<style>
:root{color-scheme:dark;--ground:#1f2026;--panel:#262831;--hair:#343744;--cream:#ebebed;--slate:#8a9aa6;--wrong:#e0795a}
*{box-sizing:border-box}
body{margin:0;background:var(--ground);color:var(--cream);font:16px/1.6 "Space Grotesk",system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;-webkit-text-size-adjust:100%}
main{max-width:1060px;margin:0 auto;padding:72px 24px 96px}
h1{font-size:clamp(30px,5vw,46px);line-height:1.12;letter-spacing:-.02em;font-weight:600;margin:0 0 16px;max-width:18ch;text-wrap:balance}
h2{font-size:22px;line-height:1.3;font-weight:600;margin:0 0 6px}
h3{font-size:15px;font-weight:500;color:var(--slate);margin:0 0 12px}
p{margin:0 0 14px;color:var(--slate);max-width:66ch;text-wrap:pretty}
section{margin-top:64px}
figure{margin:0}
figcaption{color:var(--slate);font-size:14px;margin-top:8px}
svg{display:block;width:100%;height:auto;overflow:visible;font:13px "Space Grotesk",system-ui,-apple-system,"Segoe UI",Roboto,sans-serif}
svg.tall{display:none}
.grid{stroke:var(--hair);stroke-width:1}
.lead{stroke:#5b6470;stroke-width:1}
.dot{fill:var(--slate);stroke:var(--ground);stroke-width:2}
.dot.best{fill:var(--cream)}
.dot.none{fill:var(--ground);stroke:var(--slate);stroke-width:1.5}
.name{fill:var(--cream)}
.place{fill:var(--ground);font-size:10px;font-weight:600}
.axis{fill:var(--slate)}
.num,td{font-family:"Martian Mono",ui-monospace,Menlo,Consolas,monospace}
.num{fill:var(--slate);font-size:11px}
.wrap{overflow-x:auto;margin-top:18px}
table{border-collapse:separate;border-spacing:0;width:100%;font-size:13px}
th,td{padding:12px 9px;text-align:right;border-bottom:1px solid var(--hair);white-space:nowrap}
thead th{font-weight:400;color:var(--slate);vertical-align:bottom;white-space:normal;min-width:72px;line-height:1.35}
th:first-child{text-align:left;padding-left:0;min-width:150px;max-width:250px;white-space:normal;position:sticky;left:0;background:var(--ground)}
tbody th{font-weight:500;font-size:15px}
tbody th small{display:block;font-size:12px;font-weight:400;color:var(--slate)}
td{color:var(--slate)}
td.avg{color:var(--cream)}
article{margin-top:36px;padding-top:24px;border-top:1px solid var(--hair)}
audio{width:100%;max-width:460px;height:40px;margin-bottom:16px}
.said,.take{font-size:18px;line-height:1.6;color:var(--cream);overflow-wrap:anywhere}
.said b,.take b{display:block;font-size:13px;font-weight:400;color:var(--slate)}
i.wrong,ins{font-style:normal;color:var(--wrong)}
ins{text-decoration:underline;text-underline-offset:4px}
del{color:var(--wrong)}
.note p{font-size:14px;overflow-wrap:anywhere}
@media(max-width:640px){main{padding:40px 18px 64px}section{margin-top:48px}svg.wide{display:none}svg.tall{display:block}}
</style></head><body>"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::tests::library;

    #[test]
    fn escapes_names_and_keeps_private_things_out() {
        let said = "a b c d e f g h";
        let mut lib = library(
            &[("librispeech-clean", &[said]), ("my-voice", &["my secret words"])],
            &[("<script>alert(1)</script>", "als-desk", &[&["a b c d e f g x"], &["my secret words"]]), ("b\"c", "als-desk", &[&["<b> z"], &["my secret"]])],
        );
        for r in &mut lib.runs {
            r.meta.dir = "C:\\Users\\al".into();
        }
        let scores = Scores::new(&lib);
        let page = Page { library: &lib, scores: &scores, place: "als-desk", pair: (None, None), clips: true };
        let html = html(&page).unwrap();
        assert!(!html.contains("<script") && html.contains("&lt;script&gt;") && html.contains("b&quot;c"));
        for private in ["secret", "my-voice", "als-desk", "Users"] {
            assert!(!html.contains(private), "{private}");
        }
        for outside in ["href=", "http://", "https://", "url(", "@import"] {
            assert!(!html.contains(outside), "{outside}");
        }
        assert!(super::html(&Page { place: "elsewhere", ..page }).is_err());
    }

    #[test]
    fn my_voice_leaves_no_trace() {
        // The same results with and without the person's own recordings make the same page.
        let said = ["a b c d e f g h", "one two three four five six"];
        let page = |sets: &[(&str, &[&str])], runs: &[(&str, &str, &[&[&str]])]| {
            let lib = library(sets, runs);
            let scores = Scores::new(&lib);
            html(&Page { library: &lib, scores: &scores, place: "x", pair: (Some(0), Some(1)), clips: true })
        };
        let (good, bad): (&[&str], &[&str]) = (&["a b c d e f g h", "one two three four five six"], &["a b", "one two"]);
        let without = page(&[("ami", &said)], &[("m", "x", &[good]), ("n", "x", &[bad])]).unwrap();
        let mine: &[&str] = &["zebra quartz"];
        let with = page(&[("ami", &said), (MY_VOICE, mine)], &[("m", "x", &[good, &["zebra"]]), ("n", "x", &[bad, mine])]).unwrap();
        assert_eq!(with, without);
        // With nothing else to show there's no page at all.
        assert!(page(&[(MY_VOICE, mine)], &[("m", "x", &[mine]), ("n", "x", &[mine])]).is_err());
    }

    #[test]
    fn only_open_audio() {
        let sets: Vec<&str> = OPEN.iter().map(|o| o.0).collect();
        assert_eq!(sets, ["librispeech-clean", "librispeech-other", "voxpopuli"]);
    }

    #[test]
    fn encodes() {
        assert_eq!(["", "f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())), ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
        assert_eq!([date(0), date(19_782), date(20_817)], ["1970-01-01", "2024-02-29", "2026-12-30"]);
        assert_eq!([number(5.0), number(0.5), number(20.0)], ["5", "0.5", "20"]);
    }

    /// The real thing, when there are real results: HEYRA_BENCH_PAGE=<file> writes it out to look at.
    #[test]
    fn writes_a_real_page() {
        let Ok(to) = std::env::var("HEYRA_BENCH_PAGE") else { return };
        let lib = Library::load(&crate::store::root());
        let started = std::time::Instant::now();
        let scores = Scores::new(&lib);
        println!("scored in {:?}", started.elapsed());
        let view = scores.view(&scores.board());
        println!("viewed in {:?}", started.elapsed());
        for m in &view.models {
            let r = &scores.runs[m.run];
            println!("{:28} {:16} {:6.2} {:6.2} {:5.1}x {:?} {}", r.title, r.place, m.rate, m.pooled, m.speed, r.mb, m.near_best);
        }
        let place = scores.runs[view.models[0].run].place.clone();
        let place = std::env::var("HEYRA_BENCH_PLACE").unwrap_or(place);
        save(&Page { library: &lib, scores: &scores, place: &place, pair: (None, None), clips: true }, Path::new(&to)).unwrap();
    }
}
