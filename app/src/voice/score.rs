//! Which model heard you best, and whether so few passages can say so.

use std::ops::Range;

use bench_core::fetch::Ref;
use bench_core::store::Library;
use bench_core::{leaderboard, marks};

use super::takes::SET;

/// Fewer passages than this can't separate two models, whatever they show: five that all go
/// one way would do so by luck one time in 32.
const ENOUGH: usize = 6;

pub struct Row {
    pub title: String,
    /// Wrong words, by passage.
    pub errors: Vec<usize>,
    /// As good as the best one, as far as these passages can tell. The best one is.
    pub level: bool,
    pub heard: Vec<Marked>,
}

impl Row {
    pub fn wrong(&self) -> usize {
        self.errors.iter().sum()
    }
}

pub struct Scored {
    pub refs: Vec<Ref>,
    /// Words in each passage.
    pub words: Vec<usize>,
    /// Best first.
    pub rows: Vec<Row>,
}

impl Scored {
    /// Every model with a transcript of every recording. None if there isn't one.
    pub fn of(library: &Library) -> Option<Scored> {
        let refs = library.set(SET)?.refs.clone();
        let said: Vec<Vec<String>> = refs.iter().map(|r| leaderboard::words(&r.text)).collect();
        let words: Vec<usize> = said.iter().map(Vec::len).collect();
        let mut rows: Vec<Row> = library
            .runs
            .iter()
            .filter_map(|run| {
                let heard: Vec<&str> = refs.iter().map(|r| run.take(SET, &r.file).map(|t| t.text.as_str())).collect::<Option<_>>()?;
                Some(Row {
                    title: run.title.clone(),
                    errors: said.iter().zip(&heard).map(|(s, h)| leaderboard::errors(s, &leaderboard::words(h))).collect(),
                    level: false,
                    heard: said.iter().zip(&heard).map(|(s, h)| mark(s, h)).collect(),
                })
            })
            .collect();
        rows.sort_by_key(Row::wrong);
        let best = rows.first()?.errors.clone();
        for (i, row) in rows.iter_mut().enumerate() {
            row.level = i == 0 || !clearly_better(&best, &row.errors);
        }
        Some(Scored { refs, words, rows })
    }

    pub fn total_words(&self) -> usize {
        self.words.iter().sum()
    }

    /// Words wrong in every 100.
    pub fn rate(&self, row: &Row) -> f32 {
        row.wrong() as f32 * 100.0 / self.total_words().max(1) as f32
    }

    /// The answer, in words: a headline and what stands behind it.
    pub fn verdict(&self) -> (String, String) {
        let n = self.refs.len();
        let passages = if n == 1 { "one passage".into() } else { format!("{n} passages") };
        let best = &self.rows[0];
        let level: Vec<&str> = self.rows.iter().filter(|r| r.level).map(|r| r.title.as_str()).collect();
        if self.rows.len() == 1 {
            return (
                format!("{} got {:.1} words wrong in every 100", best.title, self.rate(best)),
                format!("From {passages} in your voice. Run another model to see which understands you better."),
            );
        }
        if n < ENOUGH {
            return (
                "Too few passages to call".into(),
                format!("You've recorded {passages}. It takes at least {ENOUGH} before a difference between models means much."),
            );
        }
        if level.len() == 1 {
            return (
                format!("{} understands you best", best.title),
                format!("It was ahead by more than chance would explain, across {passages} in your voice. They're still a small sample, so take it as a good sign and not the last word."),
            );
        }
        if level.iter().skip(1).all(|t| self.rows.iter().any(|r| r.title == *t && r.wrong() > best.wrong())) {
            return (
                "Too close to call".into(),
                format!("{} made the fewest mistakes on your voice, but over {passages} its lead over {} could be luck.", best.title, and(&level[1..])),
            );
        }
        (
            "Too close to call".into(),
            format!(
                "{} did about as well as each other on your voice. With {passages}, the gap between them could be luck.",
                and(&level)
            ),
        )
    }
}

/// "a, b and c"
pub fn and(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// Is `a` better than `b` by more than luck? If the two were equally good, each passage's gap
/// was as likely to fall the other way, so try every way they could have fallen (a sign-flip
/// permutation test) and see how often the total comes out at least this far ahead: 2.5% of the
/// time at most, the usual 5% shared between the two directions. Exact, however few passages.
pub fn clearly_better(a: &[usize], b: &[usize]) -> bool {
    let gap: Vec<i64> = a.iter().zip(b).map(|(a, b)| *b as i64 - *a as i64).filter(|g| *g != 0).collect();
    let ahead: i64 = gap.iter().sum();
    if a.len() < ENOUGH || gap.len() < ENOUGH || ahead <= 0 {
        return false;
    }
    let ways = 1u64 << gap.len();
    let as_far = (0..ways).filter(|way| gap.iter().enumerate().map(|(i, g)| if way >> i & 1 == 1 { -g } else { *g }).sum::<i64>() >= ahead).count();
    as_far as f64 <= 0.025 * ways as f64
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    /// Heard as another word, or not said at all.
    Wrong,
    /// Said, and left out.
    Missed,
}

/// A transcript with its mistakes marked.
#[derive(Default, Debug)]
pub struct Marked {
    pub text: String,
    pub marks: Vec<(Range<usize>, Mark)>,
}

impl Marked {
    pub fn push(&mut self, word: &str, mark: Option<Mark>) {
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        let start = self.text.len();
        self.text.push_str(word);
        if let Some(mark) = mark {
            self.marks.push((start..self.text.len(), mark));
        }
    }
}

/// Mark what differs from `said`, keeping the model's own capitals and punctuation.
pub fn mark(said: &[String], heard: &str) -> Marked {
    let mut out = Marked::default();
    for p in marks::mark(marks::Scorer::Board, said, heard) {
        out.push(&p.text, match p.mark {
            marks::Mark::Right => None,
            marks::Mark::Wrong => Some(Mark::Wrong),
            marks::Mark::Missed => Some(Mark::Missed),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_gap_is_too_close_to_call() {
        // One word apart, or ahead on some passages and behind on others.
        assert!(!clearly_better(&[1, 0, 2, 1, 0, 1, 2, 0], &[1, 0, 2, 2, 0, 1, 2, 0]));
        assert!(!clearly_better(&[0, 3, 0, 4, 1, 0, 2, 0], &[2, 0, 3, 1, 1, 3, 0, 2]));
        assert!(!clearly_better(&[2; 8], &[2; 8]));
        // All of it from one passage.
        assert!(!clearly_better(&[0; 8], &[0, 0, 9, 0, 0, 0, 0, 0]));
        // Better on four or five and never worse: luck does that one time in 16 or 32.
        assert!(!clearly_better(&[0; 8], &[1, 0, 2, 1, 0, 1, 0, 0]));
        assert!(!clearly_better(&[0; 8], &[1, 0, 2, 1, 0, 1, 0, 1]));
    }

    #[test]
    fn a_steady_lead_is_called() {
        assert!(clearly_better(&[0, 1, 0, 1, 0, 1, 0, 0], &[3, 4, 2, 5, 3, 2, 4, 3]));
        // Six of eight, and never worse.
        assert!(clearly_better(&[0; 8], &[1, 0, 1, 1, 0, 1, 1, 1]));
        // The other way round, it isn't better.
        assert!(!clearly_better(&[3, 4, 2, 5, 3, 2, 4, 3], &[0, 1, 0, 1, 0, 1, 0, 0]));
    }

    #[test]
    fn a_few_passages_never_settle_it() {
        assert!(!clearly_better(&[0; 5], &[9; 5]));
        assert!(clearly_better(&[0; 6], &[9; 6]));
        assert!(!clearly_better(&[], &[]));
    }

    fn scored(rows: &[(&str, [usize; 8])]) -> Scored {
        let mut rows: Vec<Row> = rows
            .iter()
            .map(|(t, e)| Row { title: t.to_string(), errors: e.to_vec(), level: false, heard: vec![] })
            .collect();
        rows.sort_by_key(Row::wrong);
        let best = rows[0].errors.clone();
        for (i, r) in rows.iter_mut().enumerate() {
            r.level = i == 0 || !clearly_better(&best, &r.errors);
        }
        Scored { refs: vec![Ref { file: "1.wav".into(), text: "a".into(), clean: None }; 8], words: vec![25; 8], rows }
    }

    #[test]
    fn the_verdict_says_what_the_numbers_can() {
        let close = scored(&[("A", [1, 0, 0, 1, 0, 0, 0, 0]), ("B", [0; 8]), ("C", [5; 8])]);
        assert_eq!(close.verdict().0, "Too close to call");
        assert!(close.verdict().1.starts_with("B made the fewest mistakes on your voice, but over 8 passages its lead over A"));
        assert!(scored(&[("A", [1; 8]), ("B", [1; 8])]).verdict().1.starts_with("A and B did about as well"));
        assert_eq!(close.rate(&close.rows[2]), 20.0);
        assert_eq!(scored(&[("A", [0; 8]), ("B", [4; 8])]).verdict().0, "A understands you best");
        assert_eq!(and(&["a", "b", "c"]), "a, b and c");
    }

    #[test]
    fn mistakes_are_marked_where_they_were_written() {
        let said = leaderboard::words("Pay it by Friday, or ring the well-known office.");
        let m = mark(&said, "Pay by Friday! Or ring the well-worn old office");
        assert_eq!(m.text, "Pay it by Friday! Or ring the well-worn old office");
        let marked: Vec<(&str, Mark)> = m.marks.iter().map(|(r, k)| (&m.text[r.clone()], *k)).collect();
        assert_eq!(marked, [("it", Mark::Missed), ("well-worn", Mark::Wrong), ("old", Mark::Wrong)]);
        assert!(mark(&said, "pay it by friday or ring the well known office").marks.is_empty());
        let nothing = mark(&said, "");
        assert_eq!(nothing.marks.len(), said.len());
    }

    #[test]
    fn a_number_written_another_way_is_right_and_shown_as_written() {
        let m = mark(&leaderboard::words("by 23 May"), "By twenty three June");
        assert_eq!(m.text, "By twenty three June");
        assert_eq!(m.marks, [(16..20, Mark::Wrong)]);
    }
}
