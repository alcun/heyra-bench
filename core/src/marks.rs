//! How words are compared, in one place, and a transcript with its mistakes marked by the
//! same rules, keeping the model's own capitals, punctuation and numbers.

use crate::languages::{self, Language};
use crate::{leaderboard, multilingual, wer};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scorer {
    /// The Open ASR Leaderboard's rules.
    Board,
    /// Its rules for another language.
    Other(&'static Language),
    /// Every sound counts, "um" included.
    Own,
}

impl Scorer {
    /// The leaderboard's rules, but for the set that's about "um"s, which those rules drop.
    pub fn of(set: &str) -> Scorer {
        match languages::of_set(set) {
            Some(l) => Scorer::Other(l),
            None if set == "disfluency" => Scorer::Own,
            None => Scorer::Board,
        }
    }

    pub fn words(self, text: &str) -> Vec<String> {
        match self {
            Scorer::Board => leaderboard::words(text),
            Scorer::Other(l) => multilingual::words(l, text),
            Scorer::Own => wer::normalise(text),
        }
    }

    pub fn errors(self, said: &[String], heard: &[String]) -> usize {
        self.score(said, heard).0
    }

    /// Errors, and the words they're out of.
    pub fn score(self, said: &[String], heard: &[String]) -> (usize, usize) {
        match self {
            Scorer::Board => (leaderboard::errors(said, heard), said.len()),
            Scorer::Other(_) => multilingual::score(said, heard),
            Scorer::Own => (wer::errors(said, heard), said.len()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Right,
    /// Heard as another word, or not said at all.
    Wrong,
    /// Said, and left out. The text is the word that was said.
    Missed,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Piece {
    pub text: String,
    pub mark: Mark,
    /// Which written word this is; None for one left out.
    pub written: Option<usize>,
    /// For a wrong word, what was said there; empty if nothing was.
    pub said: String,
}

/// `said` is the reference as `scorer.words` gives it.
pub fn mark(scorer: Scorer, said: &[String], heard: &str) -> Vec<Piece> {
    let written: Vec<&str> = heard.split_whitespace().collect();
    let compared = scorer.words(heard);
    // The scorer looks at the whole sentence ("twenty three" is one number), so find which
    // written word each compared word came from by lining it up with the words taken singly.
    let (mut single, mut from) = (Vec::new(), Vec::new());
    for (i, w) in written.iter().enumerate() {
        for s in scorer.words(w) {
            single.push(s);
            from.push(i);
        }
    }
    let mut owner = vec![0; compared.len()];
    let mut near = 0;
    for (s, c) in path(&single, &compared) {
        near = s.map_or(near, |s| from[s]);
        if let Some(c) = c {
            owner[c] = near;
        }
    }

    let mut wrong = vec![false; written.len()];
    let mut instead: Vec<Vec<&str>> = vec![Vec::new(); written.len()];
    let mut missed: Vec<Vec<&str>> = vec![Vec::new(); written.len() + 1];
    let steps = path(said, &compared);
    let same = |&(r, h): &(Option<usize>, Option<usize>)| matches!((r, h), (Some(r), Some(h)) if said[r] == compared[h]);
    let mut at = 0;
    while at < steps.len() {
        if same(&steps[at]) {
            at += 1;
            continue;
        }
        let end = at + steps[at..].iter().take_while(|s| !same(s)).count();
        let run = &steps[at..end];
        let left: String = run.iter().filter_map(|s| s.0).map(|r| said[r].as_str()).collect();
        let right: String = run.iter().filter_map(|s| s.1).map(|h| compared[h].as_str()).collect();
        // "white paper" and "whitepaper" are the same words to the scorer.
        if left != right || matches!(scorer, Scorer::Own) {
            for (i, &(r, h)) in run.iter().enumerate() {
                match (r, h) {
                    (r, Some(h)) => {
                        wrong[owner[h]] = true;
                        instead[owner[h]].extend(r.map(|r| said[r].as_str()));
                    }
                    (Some(r), None) => {
                        let next = steps[at + i..].iter().find_map(|s| s.1);
                        missed[next.map_or(written.len(), |h| owner[h])].push(&said[r]);
                    }
                    _ => {}
                }
            }
        }
        at = end;
    }

    let mut out = Vec::new();
    for i in 0..=written.len() {
        out.extend(missed[i].iter().map(|w| Piece { text: w.to_string(), mark: Mark::Missed, written: None, said: String::new() }));
        if let Some(w) = written.get(i) {
            out.push(Piece { text: w.to_string(), mark: if wrong[i] { Mark::Wrong } else { Mark::Right }, written: Some(i), said: instead[i].join(" ") });
        }
    }
    out
}

/// The shortest way from one list of words to the other, as pairs of places in each.
fn path(a: &[String], b: &[String]) -> Vec<(Option<usize>, Option<usize>)> {
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let swap = d[i - 1][j - 1] + (a[i - 1] != b[j - 1]) as usize;
            d[i][j] = swap.min(d[i - 1][j] + 1).min(d[i][j - 1] + 1);
        }
    }
    let (mut i, mut j, mut out) = (n, m, Vec::new());
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && d[i][j] == d[i - 1][j - 1] + (a[i - 1] != b[j - 1]) as usize {
            (i, j) = (i - 1, j - 1);
            out.push((Some(i), Some(j)));
        } else if j > 0 && d[i][j] == d[i][j - 1] + 1 {
            j -= 1;
            out.push((None, Some(j)));
        } else {
            i -= 1;
            out.push((Some(i), None));
        }
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slips(said: &str, heard: &str) -> Vec<(String, Mark)> {
        mark(Scorer::Board, &leaderboard::words(said), heard).into_iter().filter(|p| p.mark != Mark::Right).map(|p| (p.text, p.mark)).collect()
    }

    #[test]
    fn marks_the_words_as_written() {
        assert_eq!(
            slips("the user interface was nice today", "The User-interface is nice."),
            [("is".to_string(), Mark::Wrong), ("today".to_string(), Mark::Missed)]
        );
    }

    #[test]
    fn what_the_score_forgives_is_not_marked() {
        assert!(slips("um it cost twenty three dollars", "It cost $23.").is_empty());
        assert!(slips("the white paper is here", "The whitepaper is here").is_empty());
        assert!(slips("I will not go", "I won't go").is_empty());
    }

    #[test]
    fn marks_other_languages_by_their_own_rules() {
        let scorer = Scorer::of("fleurs-uk");
        let out = mark(scorer, &scorer.words("Їй п'ять років, а не 6."), "Їй п’ять роки, а не шість.");
        let slips: Vec<_> = out.iter().filter(|p| p.mark != Mark::Right).map(|p| (p.text.as_str(), p.said.as_str())).collect();
        assert_eq!(slips, [("роки,", "років")]);
        let scorer = Scorer::of("fleurs-de");
        assert!(mark(scorer, &scorer.words("Vor 10.000 Jahren"), "vor 10 000 jahren").iter().all(|p| p.mark == Mark::Right));
    }

    #[test]
    fn every_written_word_is_kept_in_order() {
        let heard = "Pay 23 pounds, um, by the the 4th!";
        let out = mark(Scorer::Board, &leaderboard::words("pay twenty four pounds by the fourth"), heard);
        let kept: Vec<&str> = out.iter().filter(|p| p.written.is_some()).map(|p| p.text.as_str()).collect();
        assert_eq!(kept.join(" "), heard);
    }

    #[test]
    fn every_um_counts_where_they_are_the_point() {
        let out = mark(Scorer::of("disfluency"), &Scorer::Own.words("um I can't"), "I can't");
        assert_eq!((out[0].text.as_str(), out[0].mark), ("um", Mark::Missed));
        assert_eq!(Scorer::of("ami").errors(&Scorer::Board.words("um yes"), &Scorer::Board.words("yes")), 0);
    }

    #[test]
    fn nothing_written_is_all_missed() {
        assert_eq!(slips("hello there", "").len(), 2);
    }
}
