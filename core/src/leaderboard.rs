//! The Open ASR Leaderboard's English scoring, ported from Python so a run here is
//! counted the way the leaderboard counts one.
//!
//! From https://github.com/huggingface/open_asr_leaderboard at commit
//! bb38efd2f1bdac5775baef730cd4d338f4137e42 (30 December 2026), Apache 2.0:
//! `EnglishTextNormalizer` in normalizer/normalizer.py, its word lists in
//! english_abbreviations.py (here leaderboard_words.json) and `_align_pair` in
//! eval_utils.py, which counts errors with kaldialign's `edit_distance(...,
//! merge_compounds=True)`. Changed: rewritten in Rust. See NOTICE.
//!
//! A set's score is all its errors over all its reference words; the average is the
//! plain mean of the sets. tests/leaderboard.json holds the Python's own answers.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use num_bigint::BigUint;
use regex::{Captures, NoExpand, Regex};
use unicode_normalization::UnicodeNormalization;

use crate::Take;
use crate::fetch::{Ref, Session};

/// What a bracket may hold without anything having been said.
const NON_SPEECH_TAGS: &[&str] = &[
    "&nbsp;__&nbsp;", "/span", "__", "affirmative", "applause", "asr_text", "atypical pronunciation",
    "audience applauding", "audience member", "audio beep", "audio cuts", "audio cuts off", "audio cuts out",
    "audio drops", "audio glitch", "audio glitching", "audio muted", "audio out", "audio removal", "audio skips",
    "background noise", "beep", "beeping", "blank_audio", "bleep", "both laugh", "both laughing", "buzzer",
    "buzzing", "censored", "cheering", "choppy tape", "chuckle", "chuckles", "clapping", "clear_throat",
    "clears throat", "click", "cough", "coughing", "coughs", "creole language", "crosstalk", "crosstalking",
    "crowd cheering", "crying", "end of audio", "environmental sounds", "exhales", "expletive", "foreign",
    "foreign language", "foreign language spoken", "french language", "gasps", "gentle music", "hard speech",
    "hard to understand because of chewing", "human sounds", "humming", "i don't know intonation", "inaudible",
    "indistinct", "inhales", "instrumental music", "interposing voices", "interrupted by engine revving",
    "interviewer", "intro jingle", "intro music", "korean interpretation", "korean translation", "laugh",
    "laughing", "laughing while speaking", "laughing while talking", "laughs", "laughter", "lip smacks",
    "lips smack", "lyric", "makes rewind noise", "mic distortion", "mic feedback", "mocking voice",
    "mouthful of food", "music", "music playing", "musik", "musique", "muted", "name unclear", "no audio", "noise",
    "nonstandard pronunciation", "notification sound", "on hold music", "on-hold music", "outro jingle",
    "outro music", "overlapping laugh", "paper rustling", "pause", "pen clicking", "phone beeping", "phone beeps",
    "phone buzzes", "phone buzzing", "phone ringing", "phone rings", "phone vibrates", "phone vibrating",
    "polish language", "pronounced seen", "racket in background", "really quietly", "redacted", "reporter", "rires",
    "risas", "risate", "scoffs", "sigh", "sighs", "silence", "singing", "smacks lips", "snapping fingers",
    "sneezes", "sniffs", "sound", "sound effect", "span", "speaking foreign language",
    "speaking in foreign language", "speaking korean", "speaking native language", "speaking polish",
    "speaks softly", "speech", "static", "tape distortion", "tape distortion?", "tape skip", "tape skips",
    "tape stops", "tapping finger on table", "unclear", "unidentified female speaker", "unidentified male speaker",
    "unintelligible", "unintelligible speech", "unk", "unknown male speaker", "unknown speaker", "upbeat music",
    "verbatum", "while snapping", "whispered to baby", "whispering to baby", "whistles", "yawn", "yawning?",
    "|endoftext|",
];

/// Hesitations, however long they're drawn out. Order matters for "ah-ha".
const FILLERS: &str = concat!(
    r"\b(ah-ha|a+h+m*|a+h+a+|e+h+m*|e+m+|e+r+m*|h+a+h+|h+e+h+|h+m+|h+u+h+|m{2,}|m+h+m*|t+s+k+|u+g+h+|u+h+m*",
    r"|u+h+u+[hm]*|u+m+h*|ahem|eheh|ehehe|ehr|hmmph|hum|hunh|mhum|mmkay)\b"
);

/// Applied in this order. $1 is the first group.
const REPLACERS: &[(&str, &str)] = &[
    // "2:00" is said as "two".
    (r"\b(\d{1,2}):00\b", "$1"),
    (r"\bwon't\b", "will not"),
    (r"\bcan't\b", "can not"),
    (r"\blet's\b", "let us"),
    (r"\bain't\b", "aint"),
    (r"\by'all\b", "you all"),
    (r"\bwanna\b", "want to"),
    (r"\bgotta\b", "got to"),
    (r"\bgonna\b", "going to"),
    (r"\bi'ma\b", "i am going to"),
    (r"\bimma\b", "i am going to"),
    (r"\bwoulda\b", "would have"),
    (r"\bcoulda\b", "could have"),
    (r"\bshoulda\b", "should have"),
    (r"\bma'am\b", "madam"),
    (r"\bmr\b", "mister "),
    (r"\bmrs\b", "missus "),
    (r"\bst\b", "saint "),
    (r"\bdr\b", "doctor "),
    (r"\bprof\b", "professor "),
    (r"\bcapt\b", "captain "),
    (r"\bgov\b", "governor "),
    (r"\bald\b", "alderman "),
    (r"\bgen\b", "general "),
    (r"\bsen\b", "senator "),
    (r"\brep\b", "representative "),
    (r"\bpres\b", "president "),
    (r"\brev\b", "reverend "),
    (r"\bhon\b", "honorable "),
    (r"\basst\b", "assistant "),
    (r"\bassoc\b", "associate "),
    (r"\blt\b", "lieutenant "),
    (r"\bcol\b", "colonel "),
    (r"\bjr\b", "junior "),
    (r"\bsr\b", "senior "),
    (r"\besq\b", "esquire "),
    (r"'d been\b", " had been"),
    (r"'s been\b", " has been"),
    (r"'d gone\b", " had gone"),
    (r"'s gone\b", " has gone"),
    (r"'d done\b", " had done"),
    (r"'s got\b", " has got"),
    (r"n't\b", " not"),
    (r"'re\b", " are"),
    (r"\b(it|he|she|what|that|who|here|there|how|when|where|why|this)'s\b", "$1 is"),
    (r"'d\b", " would"),
    (r"'ll\b", " will"),
    (r"'t\b", " not"),
    (r"'ve\b", " have"),
    (r"'m\b", " am"),
];

#[derive(serde::Deserialize)]
struct Lists {
    compounds: Vec<(String, String)>,
    names: HashMap<String, String>,
    spellings: HashMap<String, String>,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap()
}

macro_rules! regexes {
    ($($name:ident = $pattern:expr;)*) => { $(static $name: LazyLock<Regex> = LazyLock::new(|| re($pattern));)* };
}

regexes! {
    BRACKETED = r"\([^()\[\]<>（）［］＜＞]*\)|\[[^()\[\]<>（）［］＜＞]*\]|<[^()\[\]<>（）［］＜＞]*>|（[^()\[\]<>（）［］＜＞]*）|［[^()\[\]<>（）［］＜＞]*］|＜[^()\[\]<>（）［］＜＞]*＞";
    SPEAKER = r"^spk:\d+$";
    // Numbers that aren't digits, and the letter that stands in for them.
    ODD_NUMBER = r"[\p{No}\x{1e7e0}]";
    FILLER = FILLERS;
    SPACED_APOSTROPHE = r"\s+'";
    DIGIT_COMMA = r"(\d),(\d)";
    FULL_STOP = r"\.([^0-9]|$)";
    MARK = r"^\p{Mn}$";
    SYMBOL = r"^[\p{M}\p{S}\p{P}]$";
    AND_A_HALF = r"\band\s+a\s+half\b";
    LETTER_DIGIT = r"([a-z])([0-9])";
    DIGIT_LETTER = r"([0-9])([a-z])";
    SUFFIX = r"([0-9])\s+(st|nd|rd|th|s)\b";
    CENTS_AFTER = r"([€£$])([0-9]+) (?:and )?¢([0-9]{1,2})\b";
    CENTS_ONLY = r"[€£$]0.([0-9]{1,2})\b";
    LONE_ONE = r"\b1(s?)\b";
    LONE_PREFIX = r"[.$¢€£]([^0-9])";
    LONE_PERCENT = r"([^0-9])%";
}

static TAGS: LazyLock<HashSet<&str>> = LazyLock::new(|| NON_SPEECH_TAGS.iter().copied().collect());
static REPLACE: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| REPLACERS.iter().map(|(p, r)| (re(p), *r)).collect());
static LISTS: LazyLock<Lists> = LazyLock::new(|| serde_json::from_str(include_str!("leaderboard_words.json")).unwrap());
static COMPOUNDS: LazyLock<Vec<(Regex, &str)>> =
    LazyLock::new(|| LISTS.compounds.iter().map(|(p, r)| (re(p), r.as_str())).collect());
static NUMBERS: LazyLock<Numbers> = LazyLock::new(Numbers::new);

/// The words the leaderboard compares: no "um"s, contractions opened out, numbers as
/// digits, American spelling.
pub fn words(text: &str) -> Vec<String> {
    // Python counts these four control characters as spaces.
    let mut s = text.replace(['\x1c', '\x1d', '\x1e', '\x1f'], " ").to_lowercase();
    s = without_tags(s);
    // To Python "½" and "²" belong to the word they touch; to this crate's \b they don't.
    // So a letter stands in for them while whole words are looked for.
    const STAND_IN: char = '\u{1e7e0}';
    let held: Vec<char> = ODD_NUMBER.find_iter(&s).filter_map(|m| m.as_str().chars().next()).collect();
    if !held.is_empty() {
        s = ODD_NUMBER.replace_all(&s, NoExpand("\u{1e7e0}")).into_owned();
    }
    s = FILLER.replace_all(&s, "").into_owned();
    s = SPACED_APOSTROPHE.replace_all(&s, "'").into_owned();
    for (pattern, with) in REPLACE.iter() {
        s = pattern.replace_all(&s, *with).into_owned();
    }
    s = DIGIT_COMMA.replace_all(&s, "$1$2").into_owned();
    s = FULL_STOP.replace_all(&s, " $1").into_owned();
    if !held.is_empty() {
        let mut held = held.into_iter();
        s = s.chars().map(|c| if c == STAND_IN { held.next().unwrap_or(c) } else { c }).collect();
    }
    s = plain(&s);
    for (pattern, with) in COMPOUNDS.iter() {
        s = pattern.replace_all(&s, NoExpand(with)).into_owned();
    }
    s = NUMBERS.standardise(&s);
    let lists = &*LISTS;
    let swapped = s.split_whitespace().map(|w| {
        let w = lists.spellings.get(w).map_or(w, String::as_str);
        lists.names.get(w).map_or(w, String::as_str)
    });
    s = acronyms(&swapped.collect::<Vec<_>>());
    // Signs left with no number beside them.
    s = LONE_PREFIX.replace_all(&s, " $1").into_owned();
    s = LONE_PERCENT.replace_all(&s, "$1 ").into_owned();
    s.split_whitespace().map(str::to_string).collect()
}

/// Drops "[laughter]" and the like, innermost first; other bracketed words stay.
pub(crate) fn without_tags(mut s: String) -> String {
    loop {
        let cleaned = BRACKETED.replace_all(&s, |m: &Captures| {
            let inner = m[0].chars().count() - 2;
            let body: String = m[0].chars().skip(1).take(inner).collect();
            let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
            if TAGS.contains(body.as_str()) || SPEAKER.is_match(&body) { " ".to_string() } else { m[0].to_string() }
        });
        if cleaned == s {
            return s;
        }
        s = cleaned.into_owned();
    }
}

/// Accents dropped, symbols and punctuation to spaces, except the few that belong to numbers.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut buffer = [0; 4];
    for c in s.nfkd() {
        match c {
            '.' | '%' | '$' | '¢' | '€' | '£' => out.push(c),
            'œ' => out.push_str("oe"),
            'Œ' => out.push_str("OE"),
            'ø' => out.push('o'),
            'Ø' => out.push('O'),
            'æ' => out.push_str("ae"),
            'Æ' => out.push_str("AE"),
            'ß' => out.push_str("ss"),
            'ẞ' => out.push_str("SS"),
            'đ' | 'ð' => out.push('d'),
            'Đ' | 'Ð' => out.push('D'),
            'þ' | 'Þ' => out.push_str("th"),
            'ł' => out.push('l'),
            'Ł' => out.push('L'),
            c if c.is_ascii_punctuation() => out.push(' '),
            c if c.is_ascii() => out.push(c),
            c => {
                let one = &*c.encode_utf8(&mut buffer);
                if MARK.is_match(one) {
                } else if SYMBOL.is_match(one) {
                    out.push(' ')
                } else {
                    out.push(c)
                }
            }
        }
    }
    out
}

/// "b b c" as "bbc". A run with "a" or "i" in it needs three letters.
fn acronyms(words: &[&str]) -> String {
    let single = |w: &str| {
        let mut c = w.chars();
        c.next().is_some_and(char::is_alphanumeric) && c.next().is_none()
    };
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let run = words[i..].iter().take_while(|w| single(w)).count();
        let need = if words[i..i + run].iter().any(|w| matches!(*w, "a" | "i")) { 3 } else { 2 };
        if run >= need {
            out.push(words[i..i + run].concat());
        } else {
            out.extend(words[i..i + run.max(1)].iter().map(|w| w.to_string()));
        }
        i += run.max(1);
    }
    out.join(" ")
}

/// A number being read: whole, or as written so far ("19", "3.").
#[derive(Clone)]
enum Value {
    Whole(BigUint),
    Text(String),
}

impl Value {
    fn text(&self) -> String {
        match self {
            Value::Whole(n) => n.to_string(),
            Value::Text(s) => s.clone(),
        }
    }

    /// n if it's a whole number that `round` divides, so the next word adds to it.
    fn room(&self, round: u32) -> Option<&BigUint> {
        match self {
            Value::Whole(n) if n % round == BigUint::ZERO => Some(n),
            _ => None,
        }
    }

    /// This many hundreds, thousands...; None when that isn't a whole number.
    fn times(&self, multiplier: &BigUint) -> Option<BigUint> {
        match self {
            // Only the part under a thousand is multiplied: "two thousand three hundred".
            Value::Whole(n) => {
                let rest = n % 1000u32;
                Some(n - &rest + rest * multiplier)
            }
            Value::Text(s) => {
                let (whole, decimals) = s.split_once('.').unwrap_or((s, ""));
                let digits = format!("{whole}{decimals}");
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let product = digits.parse::<BigUint>().ok()? * multiplier;
                let scale = BigUint::from(10u32).pow(decimals.len() as u32);
                (&product % &scale == BigUint::ZERO).then(|| product / scale)
            }
        }
    }
}

/// Spelled-out numbers as digits: "nineteen oh five" as 1905, "twenty dollars" as $20.
struct Numbers {
    ones: HashMap<String, u32>,
    ones_suffixed: HashMap<String, (u32, &'static str)>,
    tens: HashMap<String, u32>,
    tens_suffixed: HashMap<String, (u32, &'static str)>,
    multipliers: HashMap<String, BigUint>,
    multipliers_suffixed: HashMap<String, (BigUint, &'static str)>,
}

fn is_zero(w: &str) -> bool {
    matches!(w, "o" | "oh" | "zero")
}

/// "12" or "12.5".
fn is_number(w: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    w.split_once('.').map_or(digits(w), |(a, b)| digits(a) && digits(b))
}

/// "minus", "plus", said before a number.
fn sign_before(w: &str) -> Option<&'static str> {
    match w {
        "minus" | "negative" => Some("-"),
        "plus" | "positive" => Some("+"),
        _ => None,
    }
}

/// "dollars", said after a number and written before it.
fn sign_after(w: &str) -> Option<&'static str> {
    match w {
        "pound" | "pounds" => Some("£"),
        "euro" | "euros" => Some("€"),
        "dollar" | "dollars" => Some("$"),
        "cent" | "cents" => Some("¢"),
        _ => None,
    }
}

impl Numbers {
    fn new() -> Numbers {
        let ones: Vec<(&str, u32)> = [
            "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen",
            "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
        ]
        .into_iter()
        .zip(1..)
        .collect();
        let tens: Vec<(&str, u32)> =
            ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"].into_iter().zip((20..).step_by(10)).collect();
        let mut multipliers = vec![("hundred", BigUint::from(100u32))];
        let big = [
            "thousand", "million", "billion", "trillion", "quadrillion", "quintillion", "sextillion", "septillion", "octillion",
            "nonillion", "decillion",
        ];
        multipliers.extend(big.into_iter().zip(1..).map(|(w, n)| (w, BigUint::from(1000u32).pow(n))));

        let mut ones_suffixed: HashMap<String, (u32, &str)> =
            [("zeroth", (0, "th")), ("first", (1, "st")), ("second", (2, "nd")), ("third", (3, "rd")), ("fifth", (5, "th")), ("twelfth", (12, "th"))]
                .map(|(w, v)| (w.to_string(), v))
                .into();
        for &(w, n) in &ones {
            ones_suffixed.insert(if n == 6 { "sixes".into() } else { format!("{w}s") }, (n, "s"));
            if n > 3 && n != 5 && n != 12 {
                ones_suffixed.insert(format!("{w}{}", if w.ends_with('t') { "h" } else { "th" }), (n, "th"));
            }
        }
        Numbers {
            ones_suffixed,
            tens_suffixed: tens
                .iter()
                .flat_map(|&(w, n)| [(w.replace('y', "ies"), (n, "s")), (w.replace('y', "ieth"), (n, "th"))])
                .collect(),
            multipliers_suffixed: multipliers
                .iter()
                .flat_map(|(w, n)| [(format!("{w}s"), (n.clone(), "s")), (format!("{w}th"), (n.clone(), "th"))])
                .collect(),
            ones: ones.into_iter().map(|(w, n)| (w.into(), n)).collect(),
            tens: tens.into_iter().map(|(w, n)| (w.into(), n)).collect(),
            multipliers: multipliers.into_iter().map(|(w, n)| (w.into(), n)).collect(),
        }
    }

    /// Can follow "point".
    fn is_decimal(&self, w: &str) -> bool {
        self.ones.contains_key(w) || self.tens.contains_key(w) || is_zero(w)
    }

    /// Any word that can be part of a number.
    fn is_word(&self, w: &str) -> bool {
        self.is_decimal(w)
            || self.ones_suffixed.contains_key(w)
            || self.tens_suffixed.contains_key(w)
            || self.multipliers.contains_key(w)
            || self.multipliers_suffixed.contains_key(w)
            || sign_before(w).is_some()
            || sign_after(w).is_some()
            || matches!(w, "per" | "percent" | "and" | "double" | "triple" | "point")
    }

    fn standardise(&self, s: &str) -> String {
        // "two and a half" as "two point five".
        let segments: Vec<&str> = AND_A_HALF.split(s).collect();
        let mut parts = Vec::new();
        for (i, segment) in segments.iter().enumerate() {
            let Some(last) = segment.split_whitespace().last() else { continue };
            parts.push(*segment);
            if i + 1 < segments.len() {
                parts.push(if self.is_decimal(last) || self.multipliers.contains_key(last) { "point five" } else { "and a half" });
            }
        }
        let s = parts.join(" ");
        let s = LETTER_DIGIT.replace_all(&s, "$1 $2");
        let s = DIGIT_LETTER.replace_all(&s, "$1 $2");
        let s = SUFFIX.replace_all(&s, "$1$2");
        let s = self.read(&s.split_whitespace().collect::<Vec<_>>()).join(" ");
        // "$2 and ¢7" as "$2.07".
        let s = CENTS_AFTER.replace_all(&s, |m: &Captures| format!("{}{}.{:0>2}", &m[1], &m[2], &m[3]));
        let s = CENTS_ONLY.replace_all(&s, |m: &Captures| format!("¢{}", m[1].parse::<u32>().unwrap()));
        LONE_ONE.replace_all(&s, "one$1").into_owned()
    }

    fn read(&self, words: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut prefix: Option<String> = None;
        let mut value: Option<Value> = None;
        let mut skip = false;
        // Python's `str(value or "")`: a zero counts as nothing yet.
        let so_far = |value: &Option<Value>| match value {
            Some(Value::Whole(n)) if *n == BigUint::ZERO => String::new(),
            Some(v) => v.text(),
            None => String::new(),
        };
        // Writes a word, with any sign waiting for it.
        macro_rules! put {
            ($text:expr) => {{
                let text = $text;
                out.push(prefix.take().unwrap_or_default() + &text);
            }};
        }
        // Writes the number so far.
        macro_rules! flush {
            () => {
                if let Some(v) = value.take() {
                    put!(v.text());
                }
            };
        }
        // The number so far, this many times; or a new number, when that isn't a whole one.
        macro_rules! multiplied {
            ($n:expr) => {
                match value.as_ref().map(|v| v.times($n)) {
                    Some(Some(product)) => product,
                    Some(None) => {
                        flush!();
                        $n.clone()
                    }
                    None => $n.clone(),
                }
            };
        }
        for (i, &w) in words.iter().enumerate() {
            if std::mem::take(&mut skip) {
                continue;
            }
            let prev = if i > 0 { words[i - 1] } else { "" };
            let next = words.get(i + 1).copied().unwrap_or("");
            let sign = w.chars().next().filter(|c| "-+£€$¢".contains(*c));
            let bare = &w[sign.map_or(0, char::len_utf8)..];
            if is_number(bare) {
                match &mut value {
                    // Decimals and the parts of an IP address.
                    Some(Value::Text(t)) if t.ends_with('.') => {
                        t.push_str(w);
                        continue;
                    }
                    _ => flush!(),
                }
                if let Some(c) = sign {
                    prefix = Some(c.to_string());
                }
                let (whole, decimals) = bare.split_once('.').unwrap_or((bare, ""));
                value = Some(if decimals.bytes().all(|b| b == b'0') {
                    Value::Whole(whole.parse().unwrap())
                } else {
                    Value::Text(bare.into())
                });
            } else if !self.is_word(w) {
                flush!();
                put!(w.to_string());
            } else if is_zero(w) {
                // "oh" is a zero only inside a run of digits.
                let digit = |w: &str| (!w.is_empty() && w.bytes().all(|b| b.is_ascii_digit())) || self.is_decimal(w);
                let in_number = digit(next) && (value.is_some() || words.get(i + 2).is_some_and(|w| digit(w)));
                if w == "oh" && !in_number {
                    flush!();
                    put!(w.to_string());
                } else {
                    value = Some(Value::Text(so_far(&value) + "0"));
                }
            } else if let Some(&n) = self.ones.get(w) {
                value = Some(self.with_ones(value.take(), n, prev));
            } else if let Some(&(n, suffix)) = self.ones_suffixed.get(w) {
                put!(self.with_ones(value.take(), n, prev).text() + suffix);
            } else if let Some(&n) = self.tens.get(w) {
                value = Some(with_tens(value.take(), n));
            } else if let Some(&(n, suffix)) = self.tens_suffixed.get(w) {
                put!(with_tens(value.take(), n).text() + suffix);
            } else if let Some(n) = self.multipliers.get(w) {
                value = Some(Value::Whole(multiplied!(n)));
            } else if let Some((n, suffix)) = self.multipliers_suffixed.get(w) {
                let product = multiplied!(n);
                value = None;
                put!(product.to_string() + suffix);
            } else if let Some(s) = sign_before(w) {
                flush!();
                if self.is_word(next) || is_number(next) {
                    prefix = Some(s.into());
                } else {
                    put!(w.to_string());
                }
            } else if let Some(s) = sign_after(w) {
                if value.is_some() {
                    prefix = Some(s.into());
                    flush!();
                } else {
                    put!(w.to_string());
                }
            } else if w == "percent" || w == "per" {
                match value.take() {
                    Some(v) if w == "percent" => put!(v.text() + "%"),
                    Some(v) if next == "cent" => {
                        put!(v.text() + "%");
                        skip = true;
                    }
                    v => {
                        value = v;
                        flush!();
                        put!(w.to_string());
                    }
                }
            } else if !self.is_word(next) && !is_number(next) {
                // "and", "double", "triple" or "point" with no number after it.
                flush!();
                put!(w.to_string());
            } else if w == "and" {
                // Dropped after "hundred", "thousand"...
                if !self.multipliers.contains_key(prev) {
                    flush!();
                    put!(w.to_string());
                }
            } else if w == "point" {
                if self.is_decimal(next) || is_number(next) {
                    value = Some(Value::Text(so_far(&value) + "."));
                }
            } else if self.ones.contains_key(next) || is_zero(next) {
                let digit = self.ones.get(next).copied().unwrap_or(0).to_string();
                value = Some(Value::Text(so_far(&value) + &digit.repeat(if w == "double" { 2 } else { 3 })));
                skip = true;
            } else {
                flush!();
                put!(w.to_string());
            }
        }
        flush!();
        out
    }

    /// `value` with one to nineteen said after it.
    fn with_ones(&self, value: Option<Value>, n: u32, prev: &str) -> Value {
        let Some(value) = value else { return Value::Whole(n.into()) };
        let mut text = value.text();
        if matches!(value, Value::Text(_)) || self.ones.contains_key(prev) {
            if self.tens.contains_key(prev) && n < 10 {
                text.pop();
            }
            return Value::Text(text + &n.to_string());
        }
        match value.room(if n < 10 { 10 } else { 100 }) {
            Some(v) => Value::Whole(v + n),
            None => Value::Text(text + &n.to_string()),
        }
    }
}

/// `value` with twenty to ninety said after it.
fn with_tens(value: Option<Value>, n: u32) -> Value {
    match &value {
        None => Value::Whole(n.into()),
        Some(v) => v.room(100).map_or_else(|| Value::Text(v.text() + &n.to_string()), |v| Value::Whole(v + n)),
    }
}

/// Fewest changes to turn one into the other, where words run together or split
/// ("white paper", "whitepaper") cost nothing. As kaldialign, merge_compounds=True.
pub fn errors(reference: &[String], hypothesis: &[String]) -> usize {
    // How many words ending at `end` make up `whole`, when at least two do.
    let joined = |list: &[String], end: usize, whole: &str| {
        let mut rest = whole;
        for k in 1..=end {
            rest = rest.strip_suffix(list[end - k].as_str())?;
            if rest.is_empty() {
                return (k > 1).then_some(k);
            }
        }
        None
    };
    let wide = hypothesis.len() + 1;
    let mut d = vec![0u32; (reference.len() + 1) * wide];
    for (j, cell) in d[..wide].iter_mut().enumerate() {
        *cell = j as u32;
    }
    for i in 1..=reference.len() {
        let r = reference[i - 1].as_str();
        d[i * wide] = i as u32;
        for j in 1..wide {
            let h = hypothesis[j - 1].as_str();
            let at = i * wide + j;
            let mut best = (d[at - wide - 1] + (r != h) as u32).min(d[at - wide] + 1).min(d[at - 1] + 1);
            if h.len() > r.len() {
                if let Some(k) = joined(reference, i, h) {
                    best = best.min(d[(i - k) * wide + j - 1]);
                }
            } else if r.len() > h.len() {
                if let Some(k) = joined(hypothesis, j, r) {
                    best = best.min(d[(i - 1) * wide + j - k]);
                }
            }
            d[at] = best;
        }
    }
    d[d.len() - 1] as usize
}

/// Errors, and words in the reference.
pub fn score_pair(reference: &str, hypothesis: &str) -> (usize, usize) {
    let reference = words(reference);
    (errors(&reference, &words(hypothesis)), reference.len())
}

/// A set's errors and reference words. Clips cut from one long recording (`sessions`)
/// are joined up first and scored against the whole of what was said. A clip whose
/// reference has no words in it isn't scored, as on the leaderboard.
pub fn score_set(refs: &[Ref], sessions: &[Session], takes: &[Take]) -> (usize, usize) {
    pairs(refs, sessions, takes).iter().fold((0, 0), |(e, n), (said, heard)| {
        let said = words(said);
        if said.is_empty() || said.join(" ") == "ignore time segment in scoring" {
            return (e, n);
        }
        (e + errors(&said, &words(heard)), n + said.len())
    })
}

/// What was said and what was heard, one pair per clip or, where there are any, per session.
pub(crate) fn pairs(refs: &[Ref], sessions: &[Session], takes: &[Take]) -> Vec<(String, String)> {
    if sessions.is_empty() {
        return refs.iter().zip(takes).map(|(r, t)| (r.text.clone(), t.text.clone())).collect();
    }
    let heard: HashMap<&str, &str> = takes.iter().map(|t| (t.file.as_str(), t.text.trim())).collect();
    sessions
        .iter()
        .map(|s| {
            let parts: Vec<&str> = s.files.iter().filter_map(|f| heard.get(f.as_str()).copied()).filter(|t| !t.is_empty()).collect();
            (s.text.clone(), parts.join(" "))
        })
        .collect()
}

fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap()
}

/// Words wrong in every 100, to two decimals as the leaderboard keeps it.
pub fn rate((errors, words): (usize, usize)) -> Option<f64> {
    (words > 0).then(|| round2(100.0 * (errors as f64 / words as f64)))
}

/// The plain mean of the sets' rates.
pub fn average(rates: &[f64]) -> Option<f64> {
    (!rates.is_empty()).then(|| round2(rates.iter().sum::<f64>() / rates.len() as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Fixture {
        words: Vec<(String, String)>,
        pairs: Vec<(String, String, usize, usize)>,
    }

    /// Every answer of the Python that ours differs from.
    fn wrong(json: &str) -> Vec<String> {
        let f: Fixture = serde_json::from_str(json).unwrap();
        let words = f.words.iter().filter_map(|(text, right)| {
            let ours = words(text).join(" ");
            (ours != *right).then(|| format!("{text:?}\n  theirs {right:?}\n  ours   {ours:?}"))
        });
        let pairs = f.pairs.iter().filter_map(|(a, b, e, n)| {
            let ours = score_pair(a, b);
            (ours != (*e, *n)).then(|| format!("{a:?} / {b:?}\n  theirs {:?}, ours {ours:?}", (e, n)))
        });
        words.chain(pairs).collect()
    }

    #[test]
    fn matches_the_leaderboard() {
        let wrong = wrong(include_str!("../tests/leaderboard.json"));
        assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// The same over every set and run on this computer, some of which can't be shared:
    /// HEYRA_BENCH_SCORING names a file made the same way.
    #[test]
    fn matches_on_everything_here() {
        let Some(path) = std::env::var_os("HEYRA_BENCH_SCORING") else { return };
        let wrong = wrong(&std::fs::read_to_string(path).unwrap());
        assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong[..wrong.len().min(40)].join("\n"));
    }

    #[test]
    fn joins_a_long_recording_up() {
        let r = |file: &str| Ref { file: file.into(), text: String::new(), clean: None };
        let t = |file: &str, text: &str| Take { file: file.into(), text: text.into(), secs: 1.0, took: 1.0, words: None };
        let sessions = [Session { id: "call".into(), text: "One two three four five.".into(), files: vec!["0.wav".into(), "1.wav".into()] }];
        let takes = [t("0.wav", "one two"), t("1.wav", "three four nine")];
        assert_eq!(score_set(&[r("0.wav"), r("1.wav")], &sessions, &takes), (1, 1));
    }

    #[test]
    fn averages() {
        assert_eq!(rate((1, 3)), Some(33.33));
        assert_eq!(rate((0, 0)), None);
        assert_eq!(average(&[1.0, 2.0, 2.0]), Some(1.67));
    }
}
