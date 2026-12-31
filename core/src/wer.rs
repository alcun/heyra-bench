//! Word error rate. Both sides are normalised the same way first: lower case,
//! no punctuation, no bracketed noise tags. Fillers ("um", "uh") are kept, so a
//! model that leaves them out pays for it against a word-for-word reference.

pub fn normalise(text: &str) -> Vec<String> {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '<' | '[' | '{' => depth += 1,
            '>' | ']' | '}' => depth = (depth - 1).max(0),
            _ if depth > 0 => {}
            '-' | '—' | '–' | '/' => out.push(' '),
            '’' | '\'' => out.push('\''),
            c if c.is_alphanumeric() => out.extend(c.to_lowercase()),
            c if c.is_whitespace() => out.push(' '),
            _ => {}
        }
    }
    out.split_whitespace()
        .map(|w| w.trim_matches('\'').to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Hesitations a cleaned-up transcript leaves out.
const FILLERS: [&str; 9] = ["um", "uh", "er", "erm", "ah", "hmm", "mm", "mhm", "uhm"];

/// `normalise`, without fillers: compares what was meant, not every sound.
pub fn normalise_meant(text: &str) -> Vec<String> {
    normalise(text).into_iter().filter(|w| !FILLERS.contains(&w.as_str())).collect()
}

/// Substitutions, deletions and insertions to turn `reference` into `hypothesis`.
pub fn errors(reference: &[String], hypothesis: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=hypothesis.len()).collect();
    for (i, r) in reference.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, h) in hypothesis.iter().enumerate() {
            let next = (diagonal + (r != h) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[hypothesis.len()]
}

/// How each word of the hypothesis lines up with the reference: kept, swapped for
/// another, added, or (a reference word) left out. For showing a take's mistakes.
#[derive(serde::Serialize)]
pub enum Op {
    #[serde(rename = "k")]
    Kept(String),
    #[serde(rename = "s")]
    Swapped(String),
    #[serde(rename = "a")]
    Added(String),
    #[serde(rename = "m")]
    Missed(String),
}

pub fn align(reference: &[String], hypothesis: &[String]) -> Vec<Op> {
    let (n, m) = (reference.len(), hypothesis.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for i in 0..=n { d[i][0] = i; }
    for j in 0..=m { d[0][j] = j; }
    for i in 1..=n {
        for j in 1..=m {
            let sub = d[i - 1][j - 1] + (reference[i - 1] != hypothesis[j - 1]) as usize;
            d[i][j] = sub.min(d[i - 1][j] + 1).min(d[i][j - 1] + 1);
        }
    }
    let (mut i, mut j, mut out) = (n, m, Vec::new());
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && d[i][j] == d[i - 1][j - 1] + (reference[i - 1] != hypothesis[j - 1]) as usize {
            out.push(if reference[i - 1] == hypothesis[j - 1] { Op::Kept(hypothesis[j - 1].clone()) } else { Op::Swapped(hypothesis[j - 1].clone()) });
            i -= 1;
            j -= 1;
        } else if j > 0 && d[i][j] == d[i][j - 1] + 1 {
            out.push(Op::Added(hypothesis[j - 1].clone()));
            j -= 1;
        } else {
            out.push(Op::Missed(reference[i - 1].clone()));
            i -= 1;
        }
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises() {
        assert_eq!(normalise("Yeah. <laughter> {D Well, } Rabbits—are darling!"), ["yeah", "rabbits", "are", "darling"]);
        assert_eq!(normalise("It's the user-interface 'person'"), ["it's", "the", "user", "interface", "person"]);
    }

    #[test]
    fn counts() {
        let w = |s: &str| normalise(s);
        assert_eq!(errors(&w("a b c"), &w("a b c")), 0);
        assert_eq!(errors(&w("a b c"), &w("a x c")), 1);
        assert_eq!(errors(&w("a b c"), &w("a c")), 1);
        assert_eq!(errors(&w("a b c"), &w("a b c d")), 1);
        assert_eq!(errors(&w("um I can't"), &w("I can't")), 1);
        assert_eq!(errors(&normalise_meant("Um, I can't, uh"), &normalise_meant("I can't")), 0);
    }
}
