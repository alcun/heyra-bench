//! A model's take ready to show: its own written words, which of them are wrong, what it
//! missed, and when each is heard.

use bench_core::{Take, marks::{self, Scorer}};
pub use bench_core::marks::Mark;

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub mark: Mark,
    /// Seconds into the clip.
    pub at: f32,
    /// For a wrong word, what was said there; empty if nothing was.
    pub said: String,
}

/// A clock for takes with no word times: how far through the speech
/// (not the silence) each moment of the clip is.
pub struct Pace {
    /// Share of the speech heard by the end of each step.
    heard: Vec<f32>,
    step: f32,
}

impl Pace {
    pub fn of(samples: &[f32], rate: u32) -> Pace {
        let size = (rate / 50).max(1) as usize;
        let loud: Vec<f32> = samples.chunks(size).map(|c| (c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt()).collect();
        let floor = loud.iter().copied().fold(0.0, f32::max) * 0.08;
        let mut sum = 0.0;
        let mut heard: Vec<f32> = loud.iter().map(|&l| { if l > floor { sum += 1.0; } sum }).collect();
        heard.iter_mut().for_each(|h| *h /= sum.max(1.0));
        Pace { heard, step: size as f32 / rate.max(1) as f32 }
    }

    fn at(&self, share: f32) -> f32 {
        self.heard.partition_point(|&h| h < share) as f32 * self.step
    }
}

/// `said` as `scorer.words` gives it. The second value is false when the times are
/// worked out from the sound rather than the model's own.
pub fn words(scorer: Scorer, said: &[String], take: &Take, pace: &Pace) -> (Vec<Word>, bool) {
    let written: Vec<&str> = take.text.split_whitespace().collect();
    let own = take.words.as_ref().filter(|t| t.len() == written.len());
    let letters: usize = written.iter().map(|w| w.len() + 1).sum();
    let mut before = 0;
    let mut starts: Vec<f32> = Vec::new();
    for (i, w) in written.iter().enumerate() {
        starts.push(own.map_or_else(|| pace.at(before as f32 / letters.max(1) as f32), |t| t[i].1));
        before += w.len() + 1;
    }
    // A word left out shows when the next one is written.
    let mut next = 0;
    let words = marks::mark(scorer, said, &take.text)
        .into_iter()
        .map(|p| {
            next = p.written.unwrap_or(next);
            let at = starts.get(next).copied().unwrap_or_else(|| pace.at(1.0));
            next += p.written.is_some() as usize;
            Word { text: p.text, mark: p.mark, at, said: p.said }
        })
        .collect();
    (words, own.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_come_in_order_and_use_the_models_times_when_it_has_them() {
        let pace = Pace::of(&vec![0.5; 16_000], 16_000);
        let said = bench_core::leaderboard::words("the user interface was nice today");
        let mut take = Take { file: String::new(), text: "The interface is nice.".into(), secs: 1.0, took: 0.1, words: None };
        let (w, timed) = words(Scorer::Board, &said, &take, &pace);
        assert!(!timed && w.windows(2).all(|p| p[0].at <= p[1].at));
        take.words = Some(vec![("The".into(), 0.1), ("interface".into(), 0.2), ("is".into(), 0.5), ("nice.".into(), 0.6)]);
        let (w, timed) = words(Scorer::Board, &said, &take, &pace);
        let at: Vec<f32> = w.iter().filter(|w| w.mark != Mark::Missed).map(|w| w.at).collect();
        assert!(timed && at == [0.1, 0.2, 0.5, 0.6]);
    }
}
