use super::is_han;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Prefix,
    Root,
    Base,
    Suffix,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Prefix => "前缀",
            Self::Root => "词根",
            Self::Base => "词基",
            Self::Suffix => "后缀",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub kind: Kind,
    pub form: String,
    pub meaning: String,
}

impl Part {
    pub fn notation(&self) -> String {
        match self.kind {
            Kind::Prefix => format!("{}-", self.form),
            Kind::Root if self.form.is_ascii() => format!("-{}-", self.form),
            Kind::Suffix => format!("-{}", self.form),
            _ => self.form.clone(),
        }
    }
}

fn gloss(value: &str) -> Option<String> {
    let value = value
        .trim()
        .trim_end_matches('。')
        .replace([',', '，'], "、");
    (value.chars().count() <= 18
        && value.chars().any(is_han)
        && value.chars().all(|c| is_han(c) || matches!(c, '、' | ' '))
        && ![
            "词源",
            "来自",
            "源于",
            "演变",
            "世纪",
            "谐音",
            "发音像",
            "联想",
            "音似",
        ]
        .iter()
        .any(|marker| value.contains(marker)))
    .then_some(value)
}

fn bare(form: &str) -> &str {
    form.trim_matches('-')
}

pub(super) fn explicit_kind(form: &str) -> Option<Kind> {
    match (form.starts_with('-'), form.ends_with('-')) {
        (true, true) => Some(Kind::Root),
        (false, true) => Some(Kind::Prefix),
        (true, false) => Some(Kind::Suffix),
        _ => None,
    }
}

pub(super) fn part(form: &str, kind: Kind, meaning: &str) -> Option<Part> {
    if form.contains("--") || explicit_kind(form).is_some_and(|marker| marker != kind) {
        return None;
    }
    let form = bare(form);
    if form.is_empty()
        || form.chars().count() > 28
        || !(form.bytes().all(|b| b.is_ascii_alphabetic()) || form.chars().all(is_han))
    {
        return None;
    }
    Some(Part {
        kind,
        form: form.to_ascii_lowercase(),
        meaning: gloss(meaning)?,
    })
}

/// Require an ordered, complete decomposition of this headword. Dropping an
/// unrecognized component can turn a plausible-looking split into a false one.
pub(super) fn complete(word: &str, parts: Vec<Part>) -> Option<Vec<Part>> {
    if !(2..=6).contains(&parts.len()) {
        return None;
    }
    let mut seen_stem = false;
    let mut seen_suffix = false;
    for p in &parts {
        match p.kind {
            Kind::Prefix if !seen_stem => {}
            Kind::Root | Kind::Base if !seen_suffix => seen_stem = true,
            Kind::Suffix if seen_stem => seen_suffix = true,
            _ => return None,
        }
    }
    let headword = word.to_ascii_lowercase();
    let mut rest = headword.as_str();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            rest = rest.strip_prefix('-').unwrap_or(rest);
        }
        rest = rest.strip_prefix(&part.form)?;
    }
    (seen_stem && rest.is_empty()).then_some(parts)
}

fn annotated(text: &str) -> Option<Vec<Part>> {
    let statement = text
        .trim()
        .strip_prefix("词根词缀")?
        .trim_start()
        .strip_prefix([':', '：'])?;
    statement
        .trim()
        .split(['+', '＋'])
        .map(|item| {
            let item = item.trim();
            let start = item.find(|c: char| !c.is_ascii_alphabetic() && c != '-')?;
            let (form, meaning) = item.split_at(start);
            part(form, explicit_kind(form).unwrap_or(Kind::Base), meaning)
        })
        .collect()
}

fn bracket_gloss<'a>(chinese: &'a str, form: &str) -> Option<&'a str> {
    for (index, _) in chinese.match_indices(form) {
        if chinese[..index]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '-')
        {
            continue;
        }
        let after = chinese[index + form.len()..].trim_start();
        let (inner, close) = if let Some(s) = after.strip_prefix('（') {
            (s, '）')
        } else if let Some(s) = after.strip_prefix('(') {
            (s, ')')
        } else {
            continue;
        };
        if let Some((text, _)) = inner.split_once(close) {
            return Some(text);
        }
    }
    None
}

fn glossed_formula(formula: &str, chinese: &[&str]) -> Option<Vec<Part>> {
    let clean = formula.replace(['\u{200e}', '\u{200f}'], "");
    let clean = clean.trim().trim_end_matches('.');
    let clean = clean.strip_prefix("From ").unwrap_or(clean);
    clean
        .split('+')
        .map(|item| {
            let form = item.trim();
            let meaning = chinese.iter().find_map(|s| bracket_gloss(s, form))?;
            part(form, explicit_kind(form).unwrap_or(Kind::Base), meaning)
        })
        .collect()
}

pub(super) fn from_dictionary(word: &str, response: &Value) -> Vec<Part> {
    let etym = &response["etym"];
    let texts = |lang: &str| -> Vec<&str> {
        if !etym["word"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(word))
        {
            return vec![];
        }
        etym["etyms"][lang]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                entry["word"]
                    .as_str()?
                    .eq_ignore_ascii_case(word)
                    .then_some(())?;
                entry["value"].as_str().filter(|s| s.len() <= 8192)
            })
            .collect()
    };
    let zh = texts("zh");
    for text in &zh {
        for line in text.lines() {
            if let Some(parts) = annotated(line).and_then(|p| complete(word, p)) {
                return parts;
            }
        }
    }
    // Prefer corroborating an explicit formula to relying on mnemonic hints.
    for formula in texts("en") {
        if let Some(parts) = glossed_formula(formula, &zh).and_then(|p| complete(word, p)) {
            return parts;
        }
    }
    Vec::new()
}
