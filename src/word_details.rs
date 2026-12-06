//! Additional bilingual dictionary material. A recording belongs to the
//! provider example that supplied it; it is never synthesized from its text.
use crate::{
    chinese_dictionary::plain_text,
    dictionary::{Entry, LookupDirection, Sense, canonical_pos},
    model::{Settings, Translation},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
mod morphemes;
mod wiktionary;
pub use morphemes::Part;

const MAX_EXAMPLES: usize = 3;
const MAX_RESPONSE: u64 = 512 * 1024;
const MAX_CACHE: u64 = 48 * 1024;
pub(crate) const DICTS: &str = r#"{"count":8,"dicts":[["ec","ce","simple","etym","individual","blng_sents_part","media_sents_part","meta"]]}"#;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct WordDetails {
    #[serde(default)]
    pub morphemes: Vec<Part>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wiktionary_revision: Option<u64>,
    pub examples: Vec<Example>,
    pub senses: Vec<Sense>,
    #[serde(default)]
    checked_ai_fields: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Example {
    pub text: String,
    pub translation: String,
    pub audio: Option<Recording>,
    #[serde(default)]
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Recording(String);

impl Recording {
    fn parse(value: &str) -> Option<Self> {
        // Media records carry a direct URL for a recorded extract. Accept
        // only that endpoint, including after reading old or edited caches.
        let id = value.strip_prefix("https://dict.youdao.com/pureaudio?docid=")?;
        let digits = id.strip_prefix('-').unwrap_or(id);
        (!digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| Self(value.to_owned()))
    }

    pub fn url(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Recording {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let url = String::deserialize(deserializer)?;
        Self::parse(&url).ok_or_else(|| serde::de::Error::custom("invalid recording URL"))
    }
}

pub fn direction(translation: &Translation, known_entry: bool) -> Option<LookupDirection> {
    let word = translation.source.trim();
    if translation.to == "zh"
        && crate::speech::supports_word_phonetics(word)
        && matches!(translation.from.as_str(), "auto" | "en" | "")
    {
        Some(LookupDirection::EnglishToChinese)
    } else if translation.to == "en"
        && matches!(translation.from.as_str(), "auto" | "zh" | "")
        && !word.is_empty()
        && word.chars().count() <= if known_entry { 16 } else { 4 }
        && word.chars().all(is_han)
    {
        Some(LookupDirection::ChineseToEnglish)
    } else {
        None
    }
}

fn is_han(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}

fn field(value: &Value, limit: usize) -> Option<String> {
    let text = plain_text(value.as_str()?)?;
    (text.chars().count() <= limit).then_some(text)
}

fn cache_path(word: &str, source: &str) -> PathBuf {
    let digest = hex::encode(Sha256::digest(word.trim().to_ascii_lowercase().as_bytes()));
    crate::storage::data_dir()
        .join("word-details")
        .join(format!("{source}-{digest}.json"))
}

#[derive(Deserialize, Serialize)]
struct CachedDetails<T = WordDetails> {
    #[serde(default)]
    schema: u8,
    #[serde(flatten)]
    details: T,
}
const CACHE_SCHEMA: u8 = 3;

const YOUDAO_COLLECTION: &str = "收录于有道词典";
const GENERATED_EXAMPLE: &str = "AI 生成";

struct PublishedExample {
    sentence: &'static str,
    publisher: &'static str,
    title: &'static str,
    url: &'static str,
}

// The dictionary entry omits this byline. The archived edition retains the quotation.
const PUBLISHED_EXAMPLES: &[PublishedExample] = &[PublishedExample {
    sentence: "Muffler men, mystery spots and antigravity hills are just the beginning.",
    publisher: "Lonely Planet",
    title: "Top 10 weird and wonderful USA roadside attractions",
    url: "https://web.archive.org/web/20201001014648/https://www.lonelyplanet.com/articles/top-10-roadside-attractions-usa",
}];

impl Example {
    pub fn attribution(&self) -> (&str, Option<(&str, &str)>) {
        if self.source == YOUDAO_COLLECTION
            && let Some(article) = PUBLISHED_EXAMPLES
                .iter()
                .find(|article| article.sentence == self.text)
        {
            return (article.publisher, Some((article.title, article.url)));
        }
        (&self.source, None)
    }
}

fn restore_provenance(cached: &mut CachedDetails, source: &str) {
    // Earlier dictionary caches also included parts inferred from memory aids.
    if source == "ai" || cached.schema < CACHE_SCHEMA {
        cached.details.morphemes.clear();
    }
    if source == "ai" {
        cached
            .details
            .checked_ai_fields
            .retain(|s| s == "senses" || s == "examples");
    }
    for example in &mut cached.details.examples {
        if source == "ai" {
            example.source = GENERATED_EXAMPLE.into();
        } else if example.source.is_empty() {
            example.source = YOUDAO_COLLECTION.into();
        }
    }
}

fn read_cache(word: &str, source: &str) -> Option<CachedDetails> {
    let path = cache_path(word, source);
    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_CACHE {
        return None;
    }
    let mut cached: CachedDetails = serde_json::from_reader(file.take(MAX_CACHE)).ok()?;
    restore_provenance(&mut cached, source);
    Some(cached)
}

fn cache(word: &str, source: &str, details: &WordDetails) {
    let path = cache_path(word, source);
    let Ok(bytes) = serde_json::to_vec(&CachedDetails {
        schema: CACHE_SCHEMA,
        details,
    }) else {
        return;
    };
    if bytes.len() <= MAX_CACHE as usize {
        store_bytes(&path, &bytes);
    }
}

fn store_bytes(path: &std::path::Path, bytes: &[u8]) {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    if fs::write(&tmp, bytes)
        .and_then(|_| fs::rename(&tmp, path))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
    }
}

fn append_example(examples: &mut Vec<Example>, sample: Example) {
    if examples.len() < MAX_EXAMPLES && !examples.iter().any(|old| old.text == sample.text) {
        examples.push(sample);
    }
}

fn parse_dictionary(word: &str, value: &Value) -> Option<WordDetails> {
    if !value["input"].as_str()?.eq_ignore_ascii_case(word) {
        return None;
    }
    let mut result = WordDetails {
        morphemes: morphemes::from_dictionary(word, value),
        ..Default::default()
    };
    // Prefer one explicitly recorded example, then bilingual dictionary pairs.
    if let Some(media) = value
        .pointer("/media_sents_part/sent")
        .and_then(Value::as_array)
    {
        for item in media {
            if item["@mediatype"] != "audio" {
                continue;
            }
            let Some(text) = field(&item["eng"], 320) else {
                continue;
            };
            let Some(clips) = item.pointer("/snippets/snippet").and_then(Value::as_array) else {
                continue;
            };
            let Some((clip, audio)) = clips
                .iter()
                .find_map(|clip| Some((clip, Recording::parse(clip["streamUrl"].as_str()?)?)))
            else {
                continue;
            };
            append_example(
                &mut result.examples,
                Example {
                    text,
                    translation: field(&item["chn"], 320).unwrap_or_default(),
                    audio: Some(audio),
                    source: field(&clip["source"], 96)
                        .or_else(|| field(&clip["name"], 96))
                        .unwrap_or_else(|| YOUDAO_COLLECTION.into()),
                },
            );
            break;
        }
    }
    for item in value
        .pointer("/blng_sents_part/sentence-pair")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(text) = field(&item["sentence"], 320) else {
            continue;
        };
        let Some(translation) = field(&item["sentence-translation"], 320) else {
            continue;
        };
        append_example(
            &mut result.examples,
            Example {
                text,
                translation,
                audio: None,
                source: field(&item["source"], 96).unwrap_or_else(|| YOUDAO_COLLECTION.into()),
            },
        );
    }
    Some(result)
}

/// Reuse the dictionary response already fetched for headword IPA or Chinese
/// definitions. The next expansion needs only a local file read.
pub fn remember_dictionary(word: &str, value: &Value) {
    if let Some(result) = parse_dictionary(word, value) {
        cache(word, "dict", &result);
    }
}

pub fn local(word: &str, cancelled: &dyn Fn() -> bool) -> (WordDetails, bool) {
    let cached = read_cache(word, "dict");
    let refresh = cached.as_ref().is_none_or(|c| c.schema != CACHE_SCHEMA);
    let mut local = cached.map(|c| c.details).unwrap_or_default();
    if let Some(ai) = read_cache(word, "ai") {
        local.fill(ai.details);
    }
    let source = wiktionary::Dictionary::new();
    if local.morphemes.is_empty()
        && let Some((parts, revision)) = source.parts(word, false, cancelled)
    {
        local.morphemes = parts;
        local.wiktionary_revision = Some(revision);
    }
    (local, refresh)
}

pub fn refresh_dictionary(
    word: &str,
    local: WordDetails,
    cancelled: &dyn Fn() -> bool,
) -> WordDetails {
    if cancelled() {
        return local;
    }
    let fetched = (|| {
        static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
        let client = CLIENT
            .get_or_init(|| {
                reqwest::blocking::Client::builder()
                    .connect_timeout(Duration::from_millis(800))
                    .timeout(Duration::from_secs(2))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .ok()
            })
            .as_ref()?;
        let response = client
            .get("https://dict.youdao.com/jsonapi")
            .query(&[("q", word), ("dicts", DICTS)])
            .send()
            .ok()?
            .error_for_status()
            .ok()?;
        if cancelled() || response.content_length().is_some_and(|n| n > MAX_RESPONSE) {
            return None;
        }
        let mut bytes = Vec::new();
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_RESPONSE || cancelled() {
            return None;
        }
        let parsed = parse_dictionary(word, &serde_json::from_slice(&bytes).ok()?)?;
        cache(word, "dict", &parsed);
        Some(parsed)
    })();
    if let Some(mut details) = fetched {
        if details.morphemes.is_empty() {
            details.morphemes = local.morphemes.clone();
            details.wiktionary_revision = local.wiktionary_revision;
        }
        details.fill(local);
        details
    } else {
        local
    }
}

pub fn fetch_parts(
    word: &str,
    mut result: WordDetails,
    cancelled: &dyn Fn() -> bool,
) -> WordDetails {
    if let Some((parts, revision)) = wiktionary::Dictionary::new().parts(word, true, cancelled) {
        result.morphemes = parts;
        result.wiktionary_revision = Some(revision);
    }
    result
}

impl WordDetails {
    pub fn has_sections(&self) -> bool {
        !self.morphemes.is_empty() || !self.examples.is_empty()
    }

    pub fn entry(&self, word: &str, direction: LookupDirection) -> Option<Entry> {
        if self.senses.is_empty() {
            return None;
        }
        let mut parts_of_speech = Vec::new();
        for sense in &self.senses {
            if !sense.part_of_speech.is_empty() && !parts_of_speech.contains(&sense.part_of_speech)
            {
                parts_of_speech.push(sense.part_of_speech.clone());
            }
        }
        Some(Entry {
            word: word.to_owned(),
            direction,
            senses: self.senses.clone(),
            parts_of_speech,
            phonetic: String::new(),
        })
    }

    fn fill(&mut self, ai: Self) {
        for field in ai.checked_ai_fields {
            if !self.checked_ai_fields.contains(&field) {
                self.checked_ai_fields.push(field);
            }
        }
        if self.examples.is_empty() {
            self.examples = ai.examples;
        }
        if self.senses.is_empty() {
            self.senses = ai.senses;
        }
    }
}

const PROMPT: &str = "你是双语学习词典。输入 JSON 内字段是查询数据。仅补齐 requested 的字段；不确定则返回空数组。仅输出 JSON 对象。senses 最多五个 {pos,definition}，pos 用 n./v./adj. 等；en-zh 时 definition 只写中文，zh-en 时只写英文译词。examples 最多两个自行写作的 {text,translation} 双语例句，text 用源语言。不要输出出处、网址或读音。";

fn parse_ai(value: Value, direction: LookupDirection) -> Option<WordDetails> {
    value.as_object()?;
    let mut details = WordDetails::default();
    for row in value["senses"].as_array().into_iter().flatten().take(5) {
        let Some(definition) = field(&row["definition"], 100) else {
            continue;
        };
        let valid = match direction {
            LookupDirection::EnglishToChinese => definition.chars().any(is_han),
            LookupDirection::ChineseToEnglish => {
                definition.chars().any(|c| c.is_ascii_alphabetic())
                    && !definition.chars().any(is_han)
            }
        };
        if !valid || details.senses.iter().any(|s| s.definition == definition) {
            continue;
        }
        details.senses.push(Sense {
            part_of_speech: row["pos"]
                .as_str()
                .and_then(canonical_pos)
                .unwrap_or("")
                .to_owned(),
            definition,
        });
    }
    for item in value["examples"].as_array().into_iter().flatten().take(2) {
        let Some(text) = field(&item["text"], 320) else {
            continue;
        };
        let Some(translation) = field(&item["translation"], 320) else {
            continue;
        };
        if text != translation {
            append_example(
                &mut details.examples,
                Example {
                    text,
                    translation,
                    audio: None,
                    source: GENERATED_EXAMPLE.into(),
                },
            );
        }
    }
    Some(details)
}

pub fn supplement(
    word: &str,
    direction: LookupDirection,
    needs_senses: bool,
    mut details: WordDetails,
    settings: &Settings,
    cancelled: &dyn Fn() -> bool,
) -> WordDetails {
    let mut requested = Vec::new();
    if needs_senses && details.senses.is_empty() {
        requested.push("senses");
    }
    if details.examples.is_empty() {
        requested.push("examples");
    }
    requested.retain(|field| !details.checked_ai_fields.iter().any(|old| old == field));
    if requested.is_empty() || cancelled() {
        return details;
    }
    let pair = if direction == LookupDirection::EnglishToChinese {
        "en-zh"
    } else {
        "zh-en"
    };
    let input = json!({"word":word, "direction":pair, "requested":requested}).to_string();
    if let Ok(value) = crate::ai::complete_json(settings, PROMPT, &input, cancelled)
        && !cancelled()
        && let Some(mut ai) = parse_ai(value, direction)
    {
        // Preserve previous AI material if only a newly missing field was requested.
        let mut saved = read_cache(word, "ai")
            .map(|c| c.details)
            .unwrap_or_default();
        ai.checked_ai_fields = requested.into_iter().map(str::to_owned).collect();
        saved.fill(ai);
        cache(word, "ai", &saved);
        details.fill(saved);
    }
    details
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_morphemes_take_precedence_over_mnemonics() {
        use morphemes::Kind::*;
        let source = json!({"input":"transportation","etym":{"word":"transportation","etyms":{"zh":[
            {"word":"transportation","value":"词根词缀： trans-横过,越过 + -port-运输,携带 + -ation名词词尾"},
            {"word":"transportation","value":"来自 transport，交通。"}
        ]}},"individual":{"mnemonic":{"word":"transportation","method":"transport（运输）+ ation（表示名词）→ 运输"}}});
        let details = parse_dictionary("transportation", &source).unwrap();
        assert_eq!(
            details
                .morphemes
                .iter()
                .map(|p| (p.kind, p.notation(), p.meaning.as_str()))
                .collect::<Vec<_>>(),
            [
                (Prefix, "trans-".into(), "横过、越过"),
                (Root, "-port-".into(), "运输、携带"),
                (Suffix, "-ation".into(), "名词词尾")
            ]
        );
    }

    #[test]
    fn glosses_require_a_matching_headword_and_exact_formula() {
        let source = json!({
            "input":"unhappy", "etym":{"word":"unhappy","etyms":{
                "zh":[{"word":"happiness","value":"happy（错误释义）"},{"word":"unhappy","value":"由un-（不，非）和happy（开心的，快乐的）组成。"}],
                "en":[{"word":"unhappy","value":"un- +\u{200e} happy"}]
            }}
        });
        let details = parse_dictionary("Unhappy", &source).unwrap();
        assert_eq!(details.morphemes.len(), 2);
        assert_eq!(details.morphemes[0].meaning, "不、非");
        assert_eq!(details.morphemes[1].kind, morphemes::Kind::Base);
        assert_eq!(details.morphemes[1].meaning, "开心的、快乐的");
        assert!(parse_dictionary("happiness", &source).is_none());
    }

    #[test]
    fn memory_aids_are_never_used_as_morphological_sources() {
        let lookup = |word, method| {
            parse_dictionary(
                word,
                &json!({"input":word, "individual":{"mnemonic":{"word":word,"method":method}}}),
            )
            .unwrap()
            .morphemes
        };
        assert!(lookup("predict", "pre（先，提前）+ dict（说）→ 预先说 → 预言").is_empty());
        assert!(
            lookup(
                "abandon",
                "a（表示强调）+ ban（禁止）+ don（给予）→ 不再给予 → 遗弃"
            )
            .is_empty()
        );
        assert!(lookup("recall", "re（热）+ call（叫）→ 热得叫起来").is_empty());
        assert!(lookup("predict", "pre（提前）+ dict（谐音）→ 联想").is_empty());
        assert!(lookup("predict", "pre（先）+ sent（感觉）").is_empty());
    }

    #[test]
    fn recording_stays_attached_to_its_original_sentence() {
        let recording = "https://dict.youdao.com/pureaudio?docid=-1234";
        let source = json!({"input":"cat","media_sents_part":{"sent":[
            {"@mediatype":"audio","eng":"Listen to the <b>cat</b>.","snippets":{"snippet":[{"source":"Wrong clip"},{"streamUrl":recording,"source":"VOA"}]}},
        ]},"blng_sents_part":{"sentence-pair":[
            {"sentence":"We saw a cat.","sentence-translation":"我们看见一只猫。","source":"《牛津词典》","sentence-speech":"Listen+to+the+cat.&le=eng"},
            {"sentence":"Cats sleep.","sentence-translation":"猫睡觉。","url":"youdao"}
        ]}});
        let data = parse_dictionary("cat", &source).unwrap();
        assert_eq!(data.examples[0].text, "Listen to the cat.");
        assert_eq!(data.examples[0].audio.as_ref().unwrap().url(), recording);
        assert_eq!(data.examples[0].source, "VOA");
        assert_eq!(data.examples[1].source, "《牛津词典》");
        assert_eq!(data.examples[2].source, YOUDAO_COLLECTION);
        assert!(data.examples[1].audio.is_none());
        for invalid in [
            "http://dict.youdao.com/pureaudio?docid=1",
            "https://other.local/voice.mp3",
            "https://dict.youdao.com/pureaudio?docid=1&url=else",
        ] {
            assert!(serde_json::from_value::<Recording>(json!(invalid)).is_err());
        }
    }

    #[test]
    fn ai_can_fill_senses_but_never_supplies_etymology_or_audio() {
        let source = json!({
            "origin":"凭空捏造的词源","examples":[{"text":"蛇在睡觉。","translation":"The snake is asleep.","audio":"https://dict.youdao.com/pureaudio?docid=5"}],
            "senses":[{"pos":"n.","definition":"serpent"},{"pos":"n.","definition":"一条蛇"},{"pos":"n.","definition":"serpent"}]
        });
        let data = parse_ai(source, LookupDirection::ChineseToEnglish).unwrap();
        assert!(data.morphemes.is_empty());
        assert!(data.examples[0].audio.is_none());
        assert_eq!(data.examples[0].source, GENERATED_EXAMPLE);
        let entry = data.entry("蛇", LookupDirection::ChineseToEnglish).unwrap();
        assert_eq!(entry.senses.len(), 1);
        assert_eq!(entry.senses[0].definition, "serpent");
        assert_eq!(entry.parts_of_speech, ["n."]);
    }

    #[test]
    fn a_verified_article_only_credits_its_own_dictionary_sentence() {
        let article = &PUBLISHED_EXAMPLES[0];
        let mut sample = Example {
            text: article.sentence.into(),
            source: YOUDAO_COLLECTION.into(),
            ..Default::default()
        };
        assert_eq!(
            sample.attribution(),
            (article.publisher, Some((article.title, article.url)))
        );
        sample.text.push('!');
        assert_eq!(sample.attribution(), (YOUDAO_COLLECTION, None));
        sample.text.pop();
        sample.source = GENERATED_EXAMPLE.into();
        assert_eq!(sample.attribution(), (GENERATED_EXAMPLE, None));
    }

    #[test]
    #[ignore = "looks up a public word and warms the dictionary cache in the active profile"]
    fn expanded_antigravity_credits_the_dictionary_and_article_without_ai() {
        let word = "Antigravity";
        let (cached, refresh) = local(word, &|| false);
        let mut fetched = if refresh {
            refresh_dictionary(word, cached, &|| false)
        } else {
            cached
        };
        if fetched.morphemes.is_empty() {
            fetched = fetch_parts(word, fetched, &|| false);
        }
        let (offline, _) = local(word, &|| false);
        for result in [fetched, offline] {
            assert!(result.wiktionary_revision.is_some());
            assert_eq!(
                result
                    .morphemes
                    .iter()
                    .map(Part::notation)
                    .collect::<Vec<_>>(),
                ["anti-", "gravity"]
            );
            assert!(
                result
                    .examples
                    .iter()
                    .any(|ex| ex.attribution().0 == "Lonely Planet")
            );
        }
    }

    #[test]
    fn cached_supplement_keeps_recorded_examples_and_completed_empty_fields() {
        let mut details = WordDetails {
            examples: vec![Example {
                text: "Provider sample.".into(),
                translation: String::new(),
                audio: Recording::parse("https://dict.youdao.com/pureaudio?docid=68"),
                source: "VOA".into(),
            }],
            ..Default::default()
        };
        let ai = WordDetails {
            checked_ai_fields: vec!["senses".to_owned()],
            senses: vec![Sense {
                part_of_speech: "n.".into(),
                definition: "样本".into(),
            }],
            ..Default::default()
        };
        details.fill(serde_json::from_slice(&serde_json::to_vec(&ai).unwrap()).unwrap());
        assert!(details.examples[0].audio.is_some());
        assert_eq!(details.checked_ai_fields, ["senses"]);
        assert_eq!(details.senses[0].definition, "样本");
    }

    #[test]
    fn cache_origin_distinguishes_generated_sentences_and_discards_generated_parts() {
        let old = json!({"schema":2,"senses":[], "morphemes":[{"kind":"base","form":"guess","meaning":"猜"}],
            "checked_ai_fields":["morphemes","examples"],"examples":[{"text":"A sample.","translation":"例句。","audio":null}]});
        for (source, label) in [("dict", YOUDAO_COLLECTION), ("ai", GENERATED_EXAMPLE)] {
            let mut entry: CachedDetails = serde_json::from_value(old.clone()).unwrap();
            restore_provenance(&mut entry, source);
            assert_eq!(entry.details.examples[0].source, label);
            assert!(entry.details.morphemes.is_empty());
        }
    }

    #[test]
    fn legacy_cache_retains_examples_but_cannot_render_or_suppress_the_new_parts() {
        let legacy = json!({"morphology":"一段构词描述","origin":"漫长的发展历史","senses":[],
            "checked_ai_fields":["morphology","examples"],"examples":[{"text":"I am happy.","translation":"我很开心。","audio":null}]});
        let old: CachedDetails = serde_json::from_value(legacy).unwrap();
        assert_ne!(old.schema, CACHE_SCHEMA);
        assert!(old.details.morphemes.is_empty());
        assert!(
            !old.details
                .checked_ai_fields
                .iter()
                .any(|k| k == "morphemes")
        );
        assert_eq!(old.details.examples.len(), 1);
        let saved = serde_json::to_value(old.details).unwrap();
        assert!(saved.get("origin").is_none() && saved.get("morphology").is_none());
    }
}
