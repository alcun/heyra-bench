//! The Open ASR Leaderboard's scoring for languages other than English, ported from Python.
//!
//! From the same source and commit as leaderboard.rs, Apache 2.0: `MultilingualNormalizer`
//! and its French rules in normalizer/data_utils.py, `BasicMultilingualTextNormalizer` in
//! normalizer.py, polish_normalizer.py, and `normalize_compound_pairs` in eval_utils.py.
//! Changed: rewritten in Rust. See NOTICE.
//!
//! Accents count, unlike in English. Digits are written out in words, and only French has
//! its "um"s dropped. Ukrainian isn't on the leaderboard, so it gets the rules every language
//! there gets, and one of our own: its apostrophe joins (`joined`).
//!
//! tests/multilingual.json holds the Python's own answers.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use unicode_normalization::UnicodeNormalization;

use crate::languages::Language;
use crate::leaderboard;
use crate::numbers::{french, french_place};

macro_rules! regexes {
    ($($name:ident = $pattern:expr;)*) => { $(static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());)* };
}

regexes! {
    SIGN = r"[\p{S}\p{P}]";
    NOT_WORD = r"[^\w\s]";
    THOUSANDS = r"(\d)\s+(\d{3})\b";
    DIGITS = r"\d+";
    PERCENT_AFTER = r"([0-9])\s*%";
    CLOCK = r"\b([0-9]{1,2})\s?[hH](?:\s?([0-9]{2}))?\b";
    PERCENT = r"\s*%";
    POURCENT = r"(?i)\bpourcent\b";
    ELISION = r"(?i)\b(j|c|d|qu|n|s|m|t|l)'";
    FIRST = r"\b1(er|re|ère)\b";
    PLACE = r"\b([0-9]+)(e|è|ème|eme|nd|nde)\b";
    FRENCH_UMS = r"^(?:e+u+h+|h+e+u+h*|a+h+|e+h+|h+m+|h+u+m+|m{3,}|m+h+m*|p+f+|be+n|ba+h+|he+i+n+|o+h+)$";
}

/// The words the leaderboard compares.
pub fn words(language: &Language, text: &str) -> Vec<String> {
    let text = match language.code {
        "fr" => spoken(text),
        "pl" => polish(text),
        "uk" => joined(text),
        _ => text.to_string(),
    };
    let mut s = base(&text);
    if language.code == "fr" {
        s = s.split(' ').filter(|w| !FRENCH_UMS.is_match(w)).collect::<Vec<_>>().join(" ");
    }
    if let Some(spell) = language.numbers {
        s = THOUSANDS.replace_all(&s, "$1$2").into_owned();
        s = DIGITS
            .replace_all(&s, |m: &Captures| m[0].parse().ok().and_then(spell).unwrap_or_else(|| m[0].to_string()))
            .into_owned();
    }
    let words: Vec<String> = s.split_whitespace().map(str::to_string).collect();
    if language.code == "fr" { written(words) } else { words }
}

/// Small letters, no punctuation; accents stay.
fn base(text: &str) -> String {
    let s = leaderboard::without_tags(text.to_lowercase());
    let s: String = s.nfkc().collect();
    let s = SIGN.replace_all(&s, " ").to_lowercase();
    NOT_WORD.replace_all(&s, "").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// French as it's said: "14h30", "10 %", "j'suis", "2e".
fn spoken(text: &str) -> String {
    let s = text.replace(['\u{2019}', '\u{2bc}'], "'");
    let s = CLOCK.replace_all(&s, |m: &Captures| {
        let hours: u64 = m[1].parse().unwrap();
        let mut said = french(hours).unwrap();
        if said.ends_with("un") {
            said.push('e');
        }
        said += if hours <= 1 { " heure" } else { " heures" };
        m.get(2).map_or(said.clone(), |minutes| format!("{said} {}", minutes.as_str()))
    });
    let s = PERCENT.replace_all(&s, " pour cent");
    let s = POURCENT.replace_all(&s, "pour cent");
    let s = ELISION.replace_all(&s, |m: &Captures| {
        // "j'ai", "l'heure" and "l'11 mai" stay as they are.
        let next = s[m.get(0).unwrap().end()..].chars().flat_map(char::to_lowercase).next();
        if next.is_some_and(|c| c.is_numeric() || "aàâäæeéèêëiîïoôöœuùûüyh".contains(c)) {
            return m[0].to_string();
        }
        let letter = m[1].to_lowercase();
        if letter == "qu" { "que ".into() } else { letter + "e " }
    });
    let s = FIRST.replace_all(&s, |m: &Captures| if &m[1] == "er" { "premier" } else { "première" });
    PLACE.replace_all(&s, |m: &Captures| m[1].parse().ok().and_then(french_place).unwrap_or_else(|| m[0].to_string())).into_owned()
}

/// French compounds and titles, each written one way.
fn written(words: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut from = 0;
    while let Some(word) = words.get(from) {
        let next = words.get(from + 1).map_or("", String::as_str);
        if matches!((word.as_str(), next), ("week", "end") | ("wi", "fi") | ("e", "mail") | ("t", "shirt")) {
            out.push(format!("{word}{next}"));
            from += 2;
            continue;
        }
        let title = match word.as_str() {
            "monsieur" | "mr" => "m",
            "messieurs" => "mm",
            "madame" => "mme",
            "mesdames" => "mmes",
            "mademoiselle" => "mlle",
            "mesdemoiselles" => "mlles",
            w => w,
        };
        out.push(title.into());
        from += 1;
    }
    out
}

/// "20%" as "20 procent" and "2,4" as "2 przecinek 4", but not "1,400", which is a thousand and more.
fn polish(text: &str) -> String {
    let s = PERCENT_AFTER.replace_all(text, "$1 procent");
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let (mut out, mut before) = (String::with_capacity(s.len()), None);
    for (i, c) in s.char_indices() {
        let after = s[i + c.len_utf8()..].chars().take_while(|c| c.is_ascii_digit()).count();
        if c == ',' && digit(before) && after > 0 && after != 3 {
            out.push_str(" przecinek ");
        } else {
            out.push(c);
        }
        before = Some(c);
    }
    out
}

/// "п'ять" as "пять": the apostrophe is part of the word, and people and models write it with
/// four different characters. The leaderboard does the same for Turkish.
fn joined(text: &str) -> String {
    let letters: Vec<char> = text.chars().collect();
    let letter = |i: Option<usize>| i.and_then(|i| letters.get(i)).is_some_and(|c| c.is_alphabetic());
    let mark = |c: char| matches!(c, '\'' | '’' | 'ʼ' | '‘' | '`' | '´');
    letters.iter().enumerate().filter(|&(i, &c)| !(mark(c) && letter(i.checked_sub(1)) && letter(Some(i + 1)))).map(|(_, c)| c).collect()
}

/// Errors, and words in the reference: fewer when the model wrote as one word what was
/// two in it, as the leaderboard counts it.
pub fn score(said: &[String], heard: &[String]) -> (usize, usize) {
    let (said, heard) = compounds(said, heard);
    (leaderboard::errors(&said, &heard), said.len())
}

/// Where the two differ only in spaces, both sides joined up.
fn compounds(a: &[String], b: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    let mut same = matches(a, b);
    same.push((a.len(), b.len(), 0));
    for (x, y, n) in same {
        let (p, q) = (a[i..x].concat(), b[j..y].concat());
        if p == q && !p.is_empty() {
            left.push(p);
            right.push(q);
        } else {
            left.extend_from_slice(&a[i..x]);
            right.extend_from_slice(&b[j..y]);
        }
        left.extend_from_slice(&a[x..x + n]);
        right.extend_from_slice(&b[y..y + n]);
        (i, j) = (x + n, y + n);
    }
    (left, right)
}

/// Runs the two have in common, as Python's difflib finds them: the longest first, then the
/// longest either side of it. (where in a, where in b, how many)
fn matches(a: &[String], b: &[String]) -> Vec<(usize, usize, usize)> {
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (j, w) in b.iter().enumerate() {
        places.entry(w).or_default().push(j);
    }
    // difflib's shortcut for long texts: very common words don't start a run.
    if b.len() >= 200 {
        places.retain(|_, at| at.len() <= b.len() / 100 + 1);
    }
    let mut found = Vec::new();
    let mut todo = vec![(0, a.len(), 0, b.len())];
    while let Some((a0, a1, b0, b1)) = todo.pop() {
        let (mut x, mut y, mut n) = (a0, b0, 0);
        let mut ending: HashMap<usize, usize> = HashMap::new();
        for i in a0..a1 {
            let mut next = HashMap::new();
            for &j in places.get(a[i].as_str()).into_iter().flatten().filter(|&&j| j >= b0 && j < b1) {
                let k = j.checked_sub(1).and_then(|j| ending.get(&j)).copied().unwrap_or(0) + 1;
                next.insert(j, k);
                if k > n {
                    (x, y, n) = (i + 1 - k, j + 1 - k, k);
                }
            }
            ending = next;
        }
        while x > a0 && y > b0 && a[x - 1] == b[y - 1] {
            (x, y, n) = (x - 1, y - 1, n + 1);
        }
        while x + n < a1 && y + n < b1 && a[x + n] == b[y + n] {
            n += 1;
        }
        if n > 0 {
            found.push((x, y, n));
            todo.push((a0, x, b0, y));
            todo.push((x + n, a1, y + n, b1));
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::LANGUAGES;

    #[derive(serde::Deserialize)]
    struct Fixture {
        /// Language, text, the leaderboard's words.
        words: Vec<(String, String, String)>,
        /// Language, said, heard, errors, words.
        pairs: Vec<(String, String, String, usize, usize)>,
        /// Language, number, num2words' words. "fr-place" for "deuxième".
        numbers: Vec<(String, u64, String)>,
    }

    fn language(code: &str) -> &'static Language {
        LANGUAGES.iter().find(|l| l.code == code).unwrap()
    }

    /// Every answer of the Python that ours differs from.
    fn wrong(json: &str) -> Vec<String> {
        let f: Fixture = serde_json::from_str(json).unwrap();
        let mut out = Vec::new();
        for (code, text, right) in &f.words {
            let ours = words(language(code), text).join(" ");
            if ours != *right {
                out.push(format!("{code} {text:?}\n  theirs {right:?}\n  ours   {ours:?}"));
            }
        }
        for (code, said, heard, e, n) in &f.pairs {
            let ours = score(&words(language(code), said), &words(language(code), heard));
            if ours != (*e, *n) {
                out.push(format!("{code} {said:?} / {heard:?}\n  theirs {:?}, ours {ours:?}", (e, n)));
            }
        }
        for (code, n, right) in &f.numbers {
            let ours = if code == "fr-place" { french_place(*n) } else { language(code).numbers.unwrap()(*n) };
            // Ours leaves out what the scoring would drop next.
            let right = if code.starts_with("fr") { right.replace('-', " ") } else { right.replace('\'', "") };
            if ours.as_ref() != Some(&right) {
                out.push(format!("{code} {n}\n  theirs {right:?}\n  ours   {ours:?}"));
            }
        }
        out
    }

    #[test]
    fn matches_the_leaderboard() {
        let wrong = wrong(include_str!("../tests/multilingual.json"));
        assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong[..wrong.len().min(60)].join("\n"));
    }

    /// The same over every clip and take on this computer: HEYRA_BENCH_LANGUAGES names a file made the same way.
    #[test]
    fn matches_on_everything_here() {
        let Some(path) = std::env::var_os("HEYRA_BENCH_LANGUAGES") else { return };
        let wrong = wrong(&std::fs::read_to_string(path).unwrap());
        assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong[..wrong.len().min(40)].join("\n"));
    }

    fn w(code: &str, text: &str) -> String {
        words(language(code), text).join(" ")
    }

    #[test]
    fn accents_count_and_punctuation_does_not() {
        assert_eq!(w("de", "Größe, »Äpfel« und Straße!"), "größe äpfel und straße");
        assert_ne!(w("es", "él está"), w("es", "el esta"));
        // The same letter in one piece or two.
        assert_eq!(w("it", "perche\u{301}"), w("it", "perché"));
        assert_eq!(w("it", "L'università è l’unica"), "l università è l unica");
    }

    #[test]
    fn numbers_as_said() {
        assert_eq!(w("de", "10.000 Jahre"), "zehntausend jahre");
        assert_eq!(w("es", "20 personas"), w("es", "veinte personas"));
        assert_eq!(w("it", "nel 1968"), "nel millenovecentosessantotto");
        assert_eq!(w("pl", "20% z 2,4"), "dwadzieścia procent z dwa przecinek cztery");
        assert_eq!(w("fr", "97 à 14h30"), "quatre vingt dix sept à quatorze heures trente");
        // More than anyone says: left alone, on both sides.
        assert_eq!(w("de", "99999999999999999999999"), "99999999999999999999999");
    }

    #[test]
    fn ukrainian_apostrophes_and_letters() {
        for five in ["п'ять", "п’ять", "пʼять", "П`ять", "5"] {
            assert_eq!(w("uk", five), "пять");
        }
        assert_eq!(w("uk", "Її ґанок, 'так'."), "її ґанок так");
        assert_eq!(w("uk", "2021 рік"), "дві тисячі двадцять один рік");
        // The letter counts: и isn't і, and neither is a Latin i.
        assert_ne!(w("uk", "кіт"), w("uk", "кит"));
        assert_eq!(score(&["кіт".into()], &["кит".into()]), (1, 1));
    }

    #[test]
    fn joined_words_cost_nothing() {
        let s = |t: &str| t.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(score(&s("die haupt stadt ist"), &s("die hauptstadt ist")), (0, 3));
        assert_eq!(score(&s("die hauptstadt ist"), &s("die haupt stadt war")), (1, 3));
        assert_eq!(score(&s("ja"), &[]), (1, 1));
    }
}
