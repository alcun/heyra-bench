//! Whole numbers in words, for the languages whose test clips have them: "21" and
//! "einundzwanzig" have to count as the same word. Up to a trillion; past that, None.
//!
//! The Open ASR Leaderboard spells numbers with Python's num2words. This is separate code
//! made to give the same words, odd ones included ("veintiuno mil"), and is tested
//! against its answers: see tests/multilingual.json.

pub type Speller = fn(u64) -> Option<String>;

/// Billions, millions, thousands and the rest.
fn split(n: u64) -> Option<[usize; 4]> {
    (n < 1_000_000_000_000).then(|| [n / 1_000_000_000, n / 1_000_000 % 1000, n / 1000 % 1000, n % 1000].map(|n| n as usize))
}

fn spaced(words: &[String]) -> String {
    words.iter().filter(|w| !w.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" ")
}

/// "1", "2 to 4" and the rest, as Slavic languages count. `last` goes by the last digit, so 21 is as 1.
fn plural(n: usize, last: bool, forms: [&str; 3]) -> String {
    let teen = (11..=14).contains(&(n % 100));
    match n % 10 {
        _ if n == 1 => forms[0],
        1 if last && !teen => forms[0],
        2..=4 if !teen => forms[1],
        _ => forms[2],
    }
    .into()
}

pub fn german(n: u64) -> Option<String> {
    const ONES: [&str; 20] = [
        "", "eins", "zwei", "drei", "vier", "fünf", "sechs", "sieben", "acht", "neun", "zehn", "elf", "zwölf", "dreizehn", "vierzehn",
        "fünfzehn", "sechzehn", "siebzehn", "achtzehn", "neunzehn",
    ];
    const TENS: [&str; 10] = ["", "", "zwanzig", "dreißig", "vierzig", "fünfzig", "sechzig", "siebzig", "achtzig", "neunzig"];
    let one = |n: usize| if n == 1 { "ein" } else { ONES[n] };
    let small = |n: usize| {
        let hundreds = if n >= 100 { format!("{}hundert", one(n / 100)) } else { String::new() };
        hundreds
            + &match n % 100 {
                n if n < 20 => ONES[n].to_string(),
                n if n % 10 == 0 => TENS[n / 10].to_string(),
                n => format!("{}und{}", one(n % 10), TENS[n / 10]),
            }
    };
    let big = |n: usize, single: &str, many: &str| match n {
        0 => String::new(),
        1 => format!("eine {single}"),
        n => format!("{} {many}", small(n)),
    };
    let [b, m, t, r] = split(n)?;
    let thousands = match t {
        0 => String::new(),
        1 => "eintausend".into(),
        t => small(t) + "tausend",
    };
    let words = spaced(&[big(b, "Milliarde", "Milliarden"), big(m, "Million", "Millionen"), thousands + &small(r)]);
    Some(if n == 0 { "null".into() } else { words })
}

/// With spaces where French writes hyphens, as the scoring wants it.
pub fn french(n: u64) -> Option<String> {
    const ONES: [&str; 20] = [
        "", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix", "onze", "douze", "treize", "quatorze", "quinze",
        "seize", "dix sept", "dix huit", "dix neuf",
    ];
    const TENS: [&str; 10] = ["", "", "vingt", "trente", "quarante", "cinquante", "soixante", "soixante", "quatre vingt", "quatre vingt"];
    // "quatre vingts" and "deux cents", but "quatre vingt mille" and "deux cent un".
    let small = |n: usize, s: bool| {
        let (h, rest) = (n / 100, n % 100);
        let mut words = match h {
            0 => vec![],
            1 => vec!["cent".to_string()],
            h => vec![ONES[h].into(), if rest == 0 && s { "cents" } else { "cent" }.into()],
        };
        let (ten, one) = if rest < 20 { (0, rest) } else if matches!(rest / 10, 7 | 9) { (rest / 10, rest % 10 + 10) } else { (rest / 10, rest % 10) };
        words.push(if rest == 80 && s { "quatre vingts".into() } else { TENS[ten].into() });
        if ten > 0 && ten < 8 && matches!(one, 1 | 11) {
            words.push("et".into());
        }
        words.push(ONES[one].into());
        spaced(&words)
    };
    let big = |n: usize, name: &str| match n {
        0 => String::new(),
        1 => format!("un {name}"),
        n => format!("{} {name}s", small(n, true)),
    };
    let [b, m, t, r] = split(n)?;
    let thousands = match t {
        0 => String::new(),
        1 => "mille".into(),
        t => small(t, false) + " mille",
    };
    Some(if n == 0 { "zéro".into() } else { spaced(&[big(b, "milliard"), big(m, "million"), thousands, small(r, true)]) })
}

/// "deuxième".
pub fn french_place(n: u64) -> Option<String> {
    if n == 1 {
        return Some("premier".into());
    }
    let words = french(n)?;
    Some(match words.as_str() {
        w if w.ends_with("cinq") => format!("{w}uième"),
        w if w.ends_with("neuf") => format!("{}vième", &w[..w.len() - 1]),
        w => format!("{}ième", w.strip_suffix('e').unwrap_or(w)),
    })
}

pub fn spanish(n: u64) -> Option<String> {
    const ONES: [&str; 30] = [
        "", "uno", "dos", "tres", "cuatro", "cinco", "seis", "siete", "ocho", "nueve", "diez", "once", "doce", "trece", "catorce", "quince",
        "dieciséis", "diecisiete", "dieciocho", "diecinueve", "veinte", "veintiuno", "veintidós", "veintitrés", "veinticuatro",
        "veinticinco", "veintiséis", "veintisiete", "veintiocho", "veintinueve",
    ];
    const TENS: [&str; 10] = ["", "", "", "treinta", "cuarenta", "cincuenta", "sesenta", "setenta", "ochenta", "noventa"];
    const HUNDREDS: [&str; 10] = [
        "", "ciento", "doscientos", "trescientos", "cuatrocientos", "quinientos", "seiscientos", "setecientos", "ochocientos", "novecientos",
    ];
    let small = |n: usize| {
        let tail = match n % 100 {
            n if n < 30 => ONES[n].to_string(),
            n if n % 10 == 0 => TENS[n / 10].to_string(),
            n => format!("{} y {}", TENS[n / 10], ONES[n % 10]),
        };
        if n == 100 { "cien".into() } else { spaced(&[HUNDREDS[n / 100].into(), tail]) }
    };
    let six = |t: usize, r: usize| {
        let thousands = match t {
            0 => String::new(),
            1 => "mil".into(),
            t => small(t) + " mil",
        };
        spaced(&[thousands, small(r)])
    };
    let [b, m, t, r] = split(n)?;
    let millions = match (b, m) {
        (0, 0) => String::new(),
        (0, 1) => "un millón".into(),
        (b, m) => six(b, m) + " millones",
    };
    Some(if n == 0 { "cero".into() } else { spaced(&[millions, six(t, r)]) })
}

pub fn italian(n: u64) -> Option<String> {
    const ONES: [&str; 20] = [
        "", "uno", "due", "tre", "quattro", "cinque", "sei", "sette", "otto", "nove", "dieci", "undici", "dodici", "tredici", "quattordici",
        "quindici", "sedici", "diciassette", "diciotto", "diciannove",
    ];
    const TENS: [&str; 10] = ["", "", "venti", "trenta", "quaranta", "cinquanta", "sessanta", "settanta", "ottanta", "novanta"];
    // It's "ventitré" and "centoventitré". But num2words puts the accent on, and takes it off
    // again, each time a part goes in front, and the scores to match were made with it.
    let accent = |word: String| match (word.strip_suffix("tré"), word.strip_suffix("tre")) {
        (Some(start), _) => format!("{start}tre"),
        (_, Some(start)) if !start.is_empty() => format!("{start}tré"),
        _ => word,
    };
    let small = |n: usize| {
        let two = match n % 100 {
            n if n < 20 => ONES[n].to_string(),
            n => {
                // "ventuno", "ventotto".
                let ten = if matches!(n % 10, 1 | 8) { &TENS[n / 10][..TENS[n / 10].len() - 1] } else { TENS[n / 10] };
                accent(ten.to_string() + ONES[n % 10])
            }
        };
        match n / 100 {
            0 => two,
            h => {
                // "centotto", "centottanta". Its "centodicotto" is a slip, kept for the same reason.
                let hundred = if two.starts_with("ot") { "cent" } else { "cento" };
                let two = if two == "diciotto" { "dicotto" } else { &two };
                accent(ONES[if h == 1 { 0 } else { h }].to_string() + hundred + two)
            }
        }
    };
    let big = |n: usize, single: &str, many: &str| match n {
        0 => String::new(),
        1 => format!("un {single}"),
        n => format!("{} {many}", accent(small(n))),
    };
    let [b, m, t, r] = split(n)?;
    let mut millions = big(m, "milione", "milioni");
    let mut rest = match t {
        0 => small(r),
        1 => accent("mille".to_string() + &small(r)),
        t => accent(small(t).replace('é', "e") + "mila" + &small(r)),
    };
    if m > 0 {
        rest = accent(rest);
    }
    if b > 0 {
        rest = accent(rest);
        millions = if m > 3 { small(m) + " milioni" } else { millions };
    }
    let mut parts: Vec<String> = [big(b, "miliardo", "miliardi"), millions, rest].into_iter().filter(|p| !p.is_empty()).collect();
    let last = parts.pop();
    Some(last.map_or("zero".into(), |last| if parts.is_empty() { last } else { format!("{} e {last}", parts.join(", ")) }))
}

pub fn polish(n: u64) -> Option<String> {
    const ONES: [&str; 20] = [
        "", "jeden", "dwa", "trzy", "cztery", "pięć", "sześć", "siedem", "osiem", "dziewięć", "dziesięć", "jedenaście", "dwanaście",
        "trzynaście", "czternaście", "piętnaście", "szesnaście", "siedemnaście", "osiemnaście", "dziewiętnaście",
    ];
    const TENS: [&str; 10] = [
        "", "", "dwadzieścia", "trzydzieści", "czterdzieści", "pięćdziesiąt", "sześćdziesiąt", "siedemdziesiąt", "osiemdziesiąt",
        "dziewięćdziesiąt",
    ];
    const HUNDREDS: [&str; 10] = ["", "sto", "dwieście", "trzysta", "czterysta", "pięćset", "sześćset", "siedemset", "osiemset", "dziewięćset"];
    let small = |n: usize| slavic(n, &ONES, &TENS, &HUNDREDS);
    let big = |n: usize, forms: [&str; 3]| match n {
        0 => String::new(),
        1 => forms[0].into(),
        n => format!("{} {}", small(n), plural(n, false, forms)),
    };
    let [b, m, t, r] = split(n)?;
    let words = [
        big(b, ["miliard", "miliardy", "miliardów"]),
        big(m, ["milion", "miliony", "milionów"]),
        big(t, ["tysiąc", "tysiące", "tysięcy"]),
        small(r),
    ];
    Some(if n == 0 { "zero".into() } else { spaced(&words) })
}

/// Without the apostrophes, which the scoring drops: "пять" for "п'ять".
pub fn ukrainian(n: u64) -> Option<String> {
    const ONES: [&str; 20] = [
        "", "один", "два", "три", "чотири", "пять", "шість", "сім", "вісім", "девять", "десять", "одинадцять", "дванадцять", "тринадцять",
        "чотирнадцять", "пятнадцять", "шістнадцять", "сімнадцять", "вісімнадцять", "девятнадцять",
    ];
    const TENS: [&str; 10] =
        ["", "", "двадцять", "тридцять", "сорок", "пятдесят", "шістдесят", "сімдесят", "вісімдесят", "девяносто"];
    const HUNDREDS: [&str; 10] = ["", "сто", "двісті", "триста", "чотириста", "пятсот", "шістсот", "сімсот", "вісімсот", "девятсот"];
    // A thousand is feminine: "одна тисяча", "дві тисячі".
    let mut hers = ONES;
    (hers[1], hers[2]) = ("одна", "дві");
    let big = |n: usize, ones: &[&str; 20], forms: [&str; 3]| match n {
        0 => String::new(),
        n => format!("{} {}", slavic(n, ones, &TENS, &HUNDREDS), plural(n, true, forms)),
    };
    let [b, m, t, r] = split(n)?;
    let words = [
        big(b, &ONES, ["мільярд", "мільярди", "мільярдів"]),
        big(m, &ONES, ["мільйон", "мільйони", "мільйонів"]),
        big(t, &hers, ["тисяча", "тисячі", "тисяч"]),
        slavic(r, &ONES, &TENS, &HUNDREDS),
    ];
    Some(if n == 0 { "нуль".into() } else { spaced(&words) })
}

fn slavic(n: usize, ones: &[&str; 20], tens: &[&str; 10], hundreds: &[&str; 10]) -> String {
    let (ten, one) = if n % 100 < 20 { (0, n % 100) } else { (n / 10 % 10, n % 10) };
    spaced(&[hundreds[n / 100].into(), tens[ten].into(), ones[one].into()])
}
