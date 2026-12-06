use super::{
    is_han,
    morphemes::{self, Kind, Part},
    store_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, io::Read, path::PathBuf, sync::OnceLock, time::Duration};

const LIMIT: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Page {
    title: String,
    revision: u64,
    source: String,
}

pub(super) struct Dictionary {
    directory: PathBuf,
}

impl Dictionary {
    pub(super) fn new() -> Self {
        Self {
            directory: crate::storage::data_dir()
                .join("word-details")
                .join("wiktionary"),
        }
    }

    fn path(&self, lang: &str, title: &str) -> PathBuf {
        self.directory.join(format!(
            "{lang}-{}.json",
            hex::encode(Sha256::digest(title))
        ))
    }

    fn pages(
        &self,
        lang: &str,
        titles: &[&str],
        online: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> HashMap<String, Page> {
        let mut result = HashMap::new();
        let mut missing = Vec::new();
        for &title in titles {
            let path = self.path(lang, title);
            let cached = fs::File::open(path).ok().and_then(|file| {
                let meta = file.metadata().ok()?;
                if meta.len() > LIMIT {
                    return None;
                }
                let page: Page = serde_json::from_reader(file.take(LIMIT)).ok()?;
                // Missing titles may be created later. Positive records retain
                // their exact source revision and remain usable offline.
                let fresh_miss =
                    meta.modified().ok()?.elapsed().ok()? < Duration::from_secs(7 * 86400);
                (page.title == title && (page.revision > 0 || fresh_miss)).then_some(page)
            });
            if let Some(page) = cached {
                result.insert(title.to_owned(), page);
            } else if !missing.contains(&title) {
                missing.push(title);
            }
        }
        if online
            && !missing.is_empty()
            && !cancelled()
            && let Some(pages) = fetch(lang, &missing, cancelled)
        {
            for page in pages {
                if let Ok(bytes) = serde_json::to_vec(&page)
                    && bytes.len() as u64 <= LIMIT
                {
                    store_bytes(&self.path(lang, &page.title), &bytes);
                }
                result.insert(page.title.clone(), page);
            }
        }
        result
    }

    pub(super) fn parts(
        &self,
        word: &str,
        online: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<(Vec<Part>, u64)> {
        let word = word.trim().to_ascii_lowercase();
        if cancelled() || !title_ok(&word) {
            return None;
        }
        // A variant index is only a pointer. Recheck it against the cited page's
        // Alternative forms section before using it, including while offline.
        let index = self.path("variant", &word);
        let indexed = fs::File::open(index).ok().and_then(|f| {
            let name: String = serde_json::from_reader(f.take(256)).ok()?;
            if !same_spelling(&name, &word) {
                return None;
            }
            let page = self.pages("en", &[&name], false, cancelled).remove(&name)?;
            alternatives(&page.source).contains(&word).then_some(page)
        });
        let page = if let Some(canonical) = indexed {
            canonical
        } else {
            let original = self
                .pages("en", &[&word], online, cancelled)
                .remove(&word)?;
            if let Some(alias) = variant_of(&original.source).filter(|w| same_spelling(w, &word)) {
                self.pages("en", &[&alias], online, cancelled)
                    .remove(&alias)?
            } else {
                original
            }
        };
        let forms = formula(&page.source)?;
        let labels = forms.iter().map(String::as_str).collect::<Vec<_>>();
        let definitions = self.pages("zh", &labels, online, cancelled);
        let parts = labels
            .into_iter()
            .map(|form| {
                let kind = morphemes::explicit_kind(form).unwrap_or(Kind::Base);
                let meaning = chinese_definition(&definitions.get(form)?.source, kind)?;
                morphemes::part(form, kind, &meaning)
            })
            .collect::<Option<Vec<_>>>()?;
        let parts = morphemes::complete(&page.title, parts)?;
        if online && !cancelled() {
            for alias in alternatives(&page.source)
                .into_iter()
                .filter(|w| same_spelling(w, &page.title))
            {
                if let Ok(bytes) = serde_json::to_vec(&page.title) {
                    store_bytes(&self.path("variant", &alias), &bytes);
                }
            }
        }
        Some((parts, page.revision))
    }
}

fn title_ok(title: &str) -> bool {
    (1..=64).contains(&title.len())
        && title.bytes().any(|b| b.is_ascii_alphabetic())
        && title.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
}

fn same_spelling(first: &str, second: &str) -> bool {
    title_ok(first) && first != second && first.replace('-', "") == second.replace('-', "")
}

fn fetch(lang: &str, titles: &[&str], cancelled: &dyn Fn() -> bool) -> Option<Vec<Page>> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .user_agent("WinTranslater/0.2 (https://github.com/FluorescentLava/WinTranslator)")
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(8))
                .build()
                .ok()
        })
        .as_ref()?;
    let response = client
        .get(format!("https://{lang}.wiktionary.org/w/api.php"))
        .query(&[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("prop", "revisions"),
            ("rvprop", "ids|content"),
            ("rvslots", "main"),
            ("titles", &titles.join("|")),
        ])
        .send()
        .inspect_err(|_error| {
            #[cfg(test)]
            eprintln!("dictionary request failed: {_error:?}");
        })
        .ok()?
        .error_for_status()
        .ok()?;
    if cancelled() || response.content_length().is_some_and(|n| n > LIMIT) {
        return None;
    }
    let mut bytes = Vec::new();
    response.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if cancelled() || bytes.len() as u64 > LIMIT {
        return None;
    }
    let data: Value = serde_json::from_slice(&bytes).ok()?;
    Some(
        data.pointer("/query/pages")?
            .as_array()?
            .iter()
            .filter_map(|item| {
                let title = item["title"].as_str()?;
                if !titles.contains(&title) {
                    return None;
                }
                if item["missing"].as_bool() == Some(true) {
                    return Some(Page {
                        title: title.into(),
                        revision: 0,
                        source: String::new(),
                    });
                }
                let rev = &item["revisions"][0];
                Some(Page {
                    title: title.into(),
                    revision: rev["revid"].as_u64()?,
                    source: rev.pointer("/slots/main/content")?.as_str()?.into(),
                })
            })
            .collect(),
    )
}

/// Restrict evidence to the English language section and its appropriate
/// subheading. A prefix in a usage example or a different language is not an
/// analysis of this headword.
fn lines(source: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut english = false;
    let mut section = "";
    source.lines().filter_map(move |line| {
        let line = line.trim();
        let depth = line.bytes().take_while(|&b| b == b'=').count();
        if depth >= 2 && line.ends_with("==") {
            section = line.trim_matches('=').trim();
            if depth == 2 {
                english = matches!(section, "English" | "英语" | "英語");
            }
            None
        } else {
            english.then_some((section, line))
        }
    })
}

fn simple_template(s: &str) -> Option<Vec<&str>> {
    let body = s.strip_prefix("{{")?.strip_suffix("}}")?;
    (!body.contains(['{', '}'])).then(|| body.split('|').map(str::trim).collect())
}

fn formula(source: &str) -> Option<Vec<String>> {
    let mut analysis = None;
    for (_, line) in lines(source).filter(|(section, _)| *section == "Etymology") {
        let template = line
            .trim_end_matches('.')
            .strip_prefix("From ")
            .unwrap_or(line.trim_end_matches('.'));
        let Some(args) = simple_template(template) else {
            continue;
        };
        let components = match args.as_slice() {
            ["ety", "en", ":af" | ":compound", components @ ..]
            | ["af" | "affix" | "compound" | "com", "en", components @ ..] => components,
            _ => continue,
        };
        let mut forms = Vec::new();
        for &arg in components {
            if matches!(arg, "text=+" | "tree=1" | "nocap=1" | "notext=1") {
                continue;
            }
            if !title_ok(arg) || arg.contains("--") {
                return None;
            }
            forms.push(arg.to_ascii_lowercase());
        }
        if !(2..=6).contains(&forms.len()) || analysis.as_ref().is_some_and(|old| old != &forms) {
            return None;
        }
        analysis = Some(forms);
    }
    analysis
}

fn variant_of(source: &str) -> Option<String> {
    let mut target = None;
    for (_, line) in lines(source).filter(|(_, line)| line.starts_with("# ")) {
        let mut text = line.trim_start_matches("# ").trim_end_matches('.').trim();
        if text.starts_with("{{lb|en|") {
            text = text.split_once("}}")?.1.trim();
        }
        let template = simple_template(text)?;
        let [
            "alternative spelling of" | "alternative form of" | "alt sp" | "alt form",
            "en",
            word,
        ] = template.as_slice()
        else {
            return None;
        };
        if !title_ok(word) || target.as_deref().is_some_and(|old| old != *word) {
            return None;
        }
        target = Some(word.to_ascii_lowercase());
    }
    target
}

fn alternatives(source: &str) -> Vec<String> {
    lines(source)
        .filter(|(section, _)| *section == "Alternative forms")
        .filter_map(|(_, line)| {
            let template = simple_template(line.strip_prefix("* ")?)?;
            match template.as_slice() {
                ["l" | "link", "en", spelling] if title_ok(spelling) => {
                    Some(spelling.to_ascii_lowercase())
                }
                _ => None,
            }
        })
        .collect()
}

fn chinese_definition(source: &str, kind: Kind) -> Option<String> {
    for (section, line) in lines(source) {
        let appropriate = match kind {
            Kind::Prefix => matches!(section, "前缀" | "前綴"),
            Kind::Root => matches!(section, "词根" | "詞根"),
            Kind::Suffix => matches!(section, "后缀" | "後綴" | "后綴"),
            Kind::Base => matches!(
                section,
                "名词" | "名詞" | "动词" | "動詞" | "形容词" | "形容詞" | "副词" | "副詞"
            ),
        };
        if !appropriate {
            continue;
        }
        let Some(definition) = line.strip_prefix('#').or_else(|| line.strip_prefix('*')) else {
            continue;
        };
        let text = definition.trim().trim_end_matches('。');
        let gloss = if let Some(quoted) =
            text.strip_prefix("表示“").and_then(|s| s.strip_suffix('”'))
        {
            quoted.replace("”、“", "、")
        } else {
            text.trim_start_matches("[[")
                .trim_end_matches("]]")
                .to_string()
        };
        if !gloss.is_empty()
            && gloss.chars().count() <= 18
            && gloss.chars().all(|c| is_han(c) || c == '、')
        {
            return Some(gloss);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALTERNATE: &str =
        "==English==\n===Noun===\n# {{lb|en|scifi}} {{alternative spelling of|en|anti-gravity}}.";
    const ARTICLE: &str = "==English==\n===Alternative forms===\n* {{l|en|antigravity}}\n===Etymology===\n{{ety|en|:af|anti-|gravity|text=+|tree=1}}";

    #[test]
    fn wiktionary_only_uses_declared_english_formulas_and_spelling_variants() {
        assert_eq!(variant_of(ALTERNATE).as_deref(), Some("anti-gravity"));
        assert!(variant_of(&format!("{ALTERNATE}\n# An independent meaning.")).is_none());
        assert_eq!(formula(ARTICLE).unwrap(), ["anti-", "gravity"]);
        assert_eq!(alternatives(ARTICLE), ["antigravity"]);
        assert!(formula(&ARTICLE.replace("English", "French")).is_none());
        assert!(formula(&ARTICLE.replace("===Etymology===", "===Usage notes===")).is_none());
        assert!(formula(&ARTICLE.replace(":af", ":bor")).is_none());
        assert!(formula(&[ARTICLE, "{{af|en|an-|tigravity}}"].join("\n")).is_none());
        assert!(!same_spelling("antique", "anti-gravity"));
        assert!(!same_spelling("anticipate", "anti-gravity"));
    }

    #[test]
    fn wiktionary_matches_definitions_to_component_language_and_part_of_speech() {
        let prefix =
            "==英语==\n===前缀===\n#表示“反”、“反对”、“敌对”。\n==法语==\n===前缀===\n#错误";
        let base = "==英語==\n===字源===\n*重量\n===名詞===\n*重力";
        assert_eq!(
            chinese_definition(prefix, Kind::Prefix).as_deref(),
            Some("反、反对、敌对")
        );
        assert_eq!(
            chinese_definition(base, Kind::Base).as_deref(),
            Some("重力")
        );
        assert!(chinese_definition(prefix, Kind::Base).is_none());
        assert!(chinese_definition(base, Kind::Root).is_none());
    }

    #[test]
    #[ignore = "requires the public English and Chinese Wiktionary endpoints"]
    fn wiktionary_real_spellings_and_offline_reuse() {
        let directory = std::env::temp_dir().join(format!(
            "WinTranslater-wiktionary-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dictionary = Dictionary { directory };
        let (parts, revision) = dictionary
            .parts("Antigravity", true, &|| false)
            .expect("attested dictionary analysis");
        assert_eq!(
            parts
                .iter()
                .map(|p| (p.kind, p.notation()))
                .collect::<Vec<_>>(),
            [
                (Kind::Prefix, "anti-".into()),
                (Kind::Base, "gravity".into())
            ]
        );
        assert!(parts[0].meaning.contains('反'));
        assert_eq!(parts[1].meaning, "重力");
        assert!(revision > 0);
        for spelling in ["antigravity", "Antigravity", "anti-gravity"] {
            assert_eq!(
                dictionary.parts(spelling, false, &|| false),
                Some((parts.clone(), revision))
            );
        }
        for word in ["antique", "anticipate"] {
            let parts = dictionary.parts(word, true, &|| false);
            assert!(
                dictionary
                    .pages("en", &[word], false, &|| false)
                    .get(word)
                    .is_some_and(|page| page.revision > 0)
            );
            assert!(parts.is_none_or(|(parts, _)| !parts.iter().any(|p| p.form == "anti")));
        }
        for file in fs::read_dir(&dictionary.directory).unwrap().flatten() {
            if file.file_type().unwrap().is_file() {
                fs::remove_file(file.path()).unwrap();
            }
        }
        fs::remove_dir(dictionary.directory).unwrap();
    }
}
