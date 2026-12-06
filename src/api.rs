use crate::{
    model::*,
    offline,
    routing::{self, Failure, FailureKind},
    storage,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const ONLINE_TEXT_LIMIT: usize = 5_000;
const LONG_LOCAL_NOTICE: &str = "长文本已自动使用本地翻译";
const LONG_FALLBACK_NOTICE: &str = "在线不可用，已使用本地翻译全文";
const PARTIAL_ONLINE_NOTICE: &str = "在线仅翻译前5000字符，后续内容未翻译";

static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
fn client() -> &'static reqwest::blocking::Client {
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_millis(900))
            .timeout(Duration::from_secs(3))
            .pool_idle_timeout(Duration::from_secs(90))
            .user_agent(concat!("WinTranslater/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("HTTP client initialization failed")
    })
}
fn send(request: reqwest::blocking::RequestBuilder, timeout: Duration) -> Result<Value, Failure> {
    let response = request.timeout(timeout).send().map_err(|_| {
        storage::diagnostic(json!({"event":"http_error", "reason":"connection_or_timeout"}));
        Failure::new(FailureKind::Transient, "网络连接失败或请求超时")
    })?;
    let status = response.status();
    storage::diagnostic(
        json!({"event":"http_response", "host":response.url().host_str(), "status":status.as_u16()}),
    );
    let retry_after_secs = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok());
    let body = response.json::<Value>();
    if !status.is_success() {
        let mut failure = http_failure(status.as_u16());
        failure.retry_after_secs = retry_after_secs;
        return Err(failure);
    }
    body.map_err(|_| {
        Failure::new(
            FailureKind::Transient,
            format!("服务返回了无效数据（HTTP {status}）"),
        )
    })
}

pub(crate) fn http_failure(status: u16) -> Failure {
    let (kind, message) = match status {
        402 | 456 => (FailureKind::Quota, "服务免费额度已用完"),
        429 => (FailureKind::RateLimited, "服务请求过于频繁"),
        401 | 403 => (FailureKind::Auth, "服务鉴权失败，请检查 API 凭据"),
        408 | 500..=599 => (FailureKind::Transient, "服务暂不可用或请求超时"),
        _ => (FailureKind::InvalidRequest, "服务不支持本次请求"),
    };
    Failure::new(kind, format!("{message}（HTTP {status}）"))
}

fn provider_failure(provider: Provider, code: &str, message: &str) -> Failure {
    let lower = format!("{code} {message}").to_ascii_lowercase();
    let kind = match provider {
        Provider::Baidu => match code {
            "54004" => FailureKind::Quota,
            "54003" | "54005" => FailureKind::RateLimited,
            "52003" | "54001" | "58000" | "58002" | "90107" => FailureKind::Auth,
            "52001" | "52002" => FailureKind::Transient,
            _ => FailureKind::InvalidRequest,
        },
        Provider::MyMemory
            if lower.contains("daily")
                || lower.contains("quota")
                || lower.contains("used all")
                || lower.contains("next available") =>
        {
            FailureKind::Quota
        }
        Provider::MyMemory if code == "429" || lower.contains("too many") => {
            FailureKind::RateLimited
        }
        Provider::MyMemory if code.starts_with('5') => FailureKind::Transient,
        Provider::MyMemory => FailureKind::InvalidRequest,
        _ => FailureKind::Transient,
    };
    storage::diagnostic(json!({
        "event":"provider_error", "provider":provider, "code":code, "category":kind
    }));
    Failure::new(kind, format!("{code} · {message}"))
}
fn digest(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data))
}
fn mapped<'a>(provider: Provider, code: &'a str) -> &'a str {
    match (provider, code) {
        (Provider::Baidu, "ja") => "jp",
        (Provider::Baidu, "ko") => "kor",
        (Provider::Baidu, "fr") => "fra",
        (Provider::Baidu, "es") => "spa",
        (Provider::Baidu, "ar") => "ara",
        _ => code,
    }
}
fn online(
    p: Provider,
    text: &str,
    from: &str,
    to: &str,
    settings: &Settings,
    timeout: Duration,
) -> Result<(String, String), Failure> {
    let cred = settings
        .credentials
        .get(p.index())
        .cloned()
        .unwrap_or_default();
    if p.needs_key()
        && (cred.key.trim().is_empty() || (p != Provider::DeepL && cred.id.trim().is_empty()))
    {
        return Err(Failure::new(
            FailureKind::Auth,
            format!("请先在设置中填写{}的 API 凭据", p.name()),
        ));
    }
    let timestamp = chrono::Utc::now().timestamp();
    storage::diagnostic(
        json!({"event":"online_attempt", "provider":p, "from":from, "to":to, "characters":text.chars().count()}),
    );
    let (translated, detected) = match p {
        Provider::Baidu => {
            let salt = chrono::Utc::now()
                .timestamp_nanos_opt()
                .unwrap_or(timestamp)
                .to_string();
            let sign = format!(
                "{:x}",
                md5::compute(format!("{}{text}{salt}{}", cred.id.trim(), cred.key.trim()))
            );
            let value = send(
                client()
                    .post("https://fanyi-api.baidu.com/api/trans/vip/translate")
                    .form(&[
                        ("q", text),
                        ("from", mapped(p, from)),
                        ("to", mapped(p, to)),
                        ("appid", cred.id.trim()),
                        ("salt", &salt),
                        ("sign", &sign),
                    ]),
                timeout,
            )?;
            if let Some(code) = value["error_code"].as_str() {
                return Err(provider_failure(
                    p,
                    code,
                    value["error_msg"].as_str().unwrap_or("请求失败"),
                ));
            }
            (
                value["trans_result"]
                    .as_array()
                    .map(|v| {
                        v.iter()
                            .filter_map(|i| i["dst"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default(),
                value["from"].as_str().unwrap_or(from).to_owned(),
            )
        }
        Provider::DeepL => {
            let base = settings
                .effective_deepl_plan()
                .api_base_url()
                .ok_or_else(|| {
                    Failure::new(FailureKind::InvalidRequest, "当前 DeepL 计划不支持免费请求")
                })?;
            let url = format!("{base}/v2/translate");
            let mut payload = json!({"text": [text], "target_lang": to.to_uppercase()});
            if from != "auto" {
                payload["source_lang"] = json!(from.to_uppercase());
            }
            let value = send(
                client()
                    .post(url)
                    .header(
                        "Authorization",
                        format!("DeepL-Auth-Key {}", cred.key.trim()),
                    )
                    .json(&payload),
                timeout,
            )?;
            (
                value["translations"][0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .into(),
                value["translations"][0]["detected_source_language"]
                    .as_str()
                    .unwrap_or(from)
                    .to_lowercase(),
            )
        }
        Provider::MyMemory => {
            if text.len() > 450 {
                return Err(Failure::new(
                    FailureKind::InvalidRequest,
                    "免密钥试用单次限 450 个 UTF-8 字节",
                ));
            }
            let source = if from == "auto" { "autodetect" } else { from };
            let value = send(
                client()
                    .get("https://api.mymemory.translated.net/get")
                    .query(&[("q", text), ("langpair", &format!("{source}|{to}"))]),
                timeout,
            )?;
            if value["responseStatus"].as_i64() != Some(200) {
                return Err(provider_failure(
                    p,
                    &value["responseStatus"].to_string(),
                    value["responseDetails"].as_str().unwrap_or("服务请求失败"),
                ));
            }
            (
                html_escape::decode_html_entities(
                    value["responseData"]["translatedText"]
                        .as_str()
                        .unwrap_or(""),
                )
                .into_owned(),
                value["responseData"]["detectedLanguage"]
                    .as_str()
                    .unwrap_or(from)
                    .into(),
            )
        }
        _ => {
            return Err(Failure::new(
                FailureKind::InvalidRequest,
                "不支持此在线服务",
            ));
        }
    };
    if translated.trim().is_empty() {
        return Err(Failure::new(FailureKind::Transient, "服务没有返回译文"));
    }
    Ok((translated, detected))
}
const MAX_CACHE_ENTRIES: usize = 512;

#[derive(Default)]
struct SessionCache {
    entries: HashMap<String, Translation>,
    order: VecDeque<String>,
}

impl SessionCache {
    fn get(&mut self, key: &str) -> Option<Translation> {
        let value = self.entries.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.to_owned());
        }
        Some(value)
    }

    fn insert(&mut self, key: String, value: Translation) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        }
        self.entries.insert(key.clone(), value);
        self.order.push_back(key);
        while self.entries.len() > MAX_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }
}

static CACHE: OnceLock<Mutex<SessionCache>> = OnceLock::new();

fn provider_cache_key(
    provider: Provider,
    settings: &Settings,
    from: &str,
    to: &str,
    input: &str,
) -> String {
    let cred = settings
        .credentials
        .get(provider.index())
        .map(|c| format!("{}:{}", c.id.trim(), c.key.trim()))
        .unwrap_or_default();
    let plan = if provider == Provider::DeepL {
        settings.effective_deepl_plan().name()
    } else {
        ""
    };
    format!(
        "{provider:?}|{plan}|{}|{from}|{to}|{input}",
        digest(cred.as_bytes())
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextRoute {
    Standard,
    FullLocal,
    OnlinePrefix,
}

#[derive(Debug)]
struct TextPolicy<'a> {
    source: &'a str,
    input: &'a str,
    route: TextRoute,
}
impl TextPolicy<'_> {
    fn cache_allowed(&self) -> bool {
        self.route == TextRoute::Standard
    }
    fn fallback_input(&self) -> &str {
        // A failed online attempt must not limit a capable local engine to the
        // prefix that was eligible for the online request.
        self.source
    }
    fn result_note(&self, actual_provider: Provider, note: String) -> String {
        match self.route {
            TextRoute::FullLocal => LONG_LOCAL_NOTICE.into(),
            TextRoute::OnlinePrefix if actual_provider == Provider::Offline => {
                LONG_FALLBACK_NOTICE.into()
            }
            TextRoute::OnlinePrefix if note.is_empty() => PARTIAL_ONLINE_NOTICE.into(),
            TextRoute::OnlinePrefix => format!("{note}；{PARTIAL_ONLINE_NOTICE}"),
            TextRoute::Standard => note,
        }
    }
}

fn choose_text_policy(
    text: &str,
    selected_provider: Provider,
    force_online_for_long_text: bool,
) -> TextPolicy<'_> {
    // The first character beyond the limit gives a safe UTF-8 boundary without
    // allocating a truncated document or imposing a new local document limit.
    let Some((online_end, _)) = text.char_indices().nth(ONLINE_TEXT_LIMIT) else {
        let text = text.trim();
        return TextPolicy {
            source: text,
            input: text,
            route: TextRoute::Standard,
        };
    };
    if !force_online_for_long_text || selected_provider == Provider::Offline {
        TextPolicy {
            source: text,
            input: text,
            route: TextRoute::FullLocal,
        }
    } else {
        TextPolicy {
            source: text,
            input: &text[..online_end],
            route: TextRoute::OnlinePrefix,
        }
    }
}

#[derive(Default, Clone, Copy)]
pub struct RequestOptions {
    pub force_online_for_long_text: bool,
    pub manual_provider: bool,
    pub dictionary_hit: bool,
}

impl RequestOptions {
    fn prefers_ai(self, input: &str, from: &str, to: &str) -> bool {
        if self.manual_provider {
            return false;
        }
        if self.dictionary_hit {
            // English dictionaries also contain multi-word phrases. Treat those as prose;
            // Chinese dictionary headwords can have several characters without separators.
            return from == "en" && !routing::is_word(input);
        }
        !routing::is_word(input) || matches!((from, to), ("en", "zh") | ("zh", "en"))
    }
}

pub fn translate_streaming(
    text: String,
    direction: LanguageDirection,
    settings: Settings,
    options: RequestOptions,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(crate::ai::Progress),
) -> Result<Translation, String> {
    let force_online_for_long_text = options.force_online_for_long_text;
    if cancelled() {
        return Err("已取消".into());
    }
    if text.trim().is_empty() {
        return Err("请输入要翻译的文本".into());
    }
    let (from, to) = (direction.from(), direction.to());
    if from == to {
        return Err("请选择不同的源语言和目标语言".into());
    }
    let policy = choose_text_policy(&text, settings.provider, force_online_for_long_text);
    let input = policy.input;
    let prefer_ai = options.prefers_ai(input, from, to);
    let ai_only = options.manual_provider && settings.provider == Provider::Ai;
    let candidates = if ai_only {
        vec![Provider::Ai]
    } else {
        routing::candidates_for(&settings, prefer_ai)
    };
    let preferred = candidates.first().copied().unwrap_or(settings.provider);
    let credentials_present = routing::has_credentials(&settings, settings.provider);
    let key = policy
        .cache_allowed()
        .then(|| provider_cache_key(preferred, &settings, from, to, input));
    storage::diagnostic(
        json!({"event":"translation_start", "selected_provider":settings.provider, "credentials_present":credentials_present, "from":from, "to":to, "characters":policy.source.chars().count(), "input_characters":input.chars().count(), "long_text_route":match policy.route { TextRoute::Standard => "standard", TextRoute::FullLocal => "local_full_document", TextRoute::OnlinePrefix => "online_prefix" }}),
    );
    let cached = key.as_ref().and_then(|key| {
        CACHE
            .get_or_init(|| Mutex::new(SessionCache::default()))
            .lock()
            .unwrap()
            .get(key)
    });
    if let Some(mut cached) = cached {
        if cancelled() {
            return Err("已取消".into());
        }
        cached.note = "来自本次会话缓存".into();
        cached.elapsed_ms = 0;
        storage::diagnostic(
            json!({"event":"translation_result", "selected_provider":settings.provider, "actual_provider":cached.provider, "cache_hit":true}),
        );
        return Ok(cached);
    }
    let start = Instant::now();
    let mut provider = if policy.route == TextRoute::FullLocal {
        Provider::Offline
    } else {
        settings.provider
    };
    let mut note = String::new();
    let (target, detected) = if provider == Provider::Offline {
        (
            offline::translate_cancellable(input, from, to, cancelled)
                .map_err(|e| format!("离线翻译失败：{e}"))?,
            from.to_owned(),
        )
    } else {
        let result = routing::translate_online(
            input,
            from,
            to,
            &settings,
            &candidates,
            cancelled,
            |candidate, chunk, timeout| {
                if policy.cache_allowed() && chunk == input {
                    let chunk_key = provider_cache_key(candidate, &settings, from, to, chunk);
                    if let Some(cached) = CACHE
                        .get_or_init(|| Mutex::new(SessionCache::default()))
                        .lock()
                        .unwrap()
                        .get(&chunk_key)
                    {
                        return Ok((cached.target, cached.from));
                    }
                }
                if candidate == Provider::Ai {
                    let result =
                        crate::ai::translate(&settings, chunk, direction, cancelled, progress);
                    if result.is_err() && !cancelled() {
                        progress(crate::ai::Progress::Reset);
                    }
                    return result;
                }
                online(candidate, chunk, from, to, &settings, timeout)
            },
        );
        match result {
            Ok(result) => {
                provider = result.provider;
                note = result.note;
                (result.target, result.detected)
            }
            Err(error) if error.cancelled => return Err("已取消".into()),
            Err(error) if settings.auto_offline && !ai_only => {
                if cancelled() {
                    return Err("已取消".into());
                }
                let reason = error.message();
                storage::diagnostic(
                    json!({"event":"offline_fallback", "selected_provider":settings.provider, "reason":"all_free_online_unavailable"}),
                );
                let fallback_input = policy.fallback_input();
                let translated =
                    offline::translate_cancellable(fallback_input, from, to, cancelled)
                        .map_err(|e| format!("{reason}；离线翻译不可用：{e}"))?;
                provider = Provider::Offline;
                note = reason;
                (translated, from.to_owned())
            }
            Err(error) => return Err(error.message()),
        }
    };
    if cancelled() {
        return Err("已取消".into());
    }
    let translation = Translation {
        source: policy.source.into(),
        target,
        from: if from == "auto" {
            detected
        } else {
            from.to_owned()
        },
        to: to.to_owned(),
        provider,
        elapsed_ms: start.elapsed().as_millis() as u64,
        created: chrono::Local::now().format("%m-%d %H:%M").to_string(),
        starred: false,
        note: policy.result_note(provider, note),
    };
    storage::diagnostic(
        json!({"event":"translation_result", "selected_provider":settings.provider, "actual_provider":provider, "cache_hit":false, "elapsed_ms":translation.elapsed_ms, "target_characters":translation.target.chars().count()}),
    );
    // Cache every successful standard online result under its actual provider
    // key so switching or retrying avoids duplicate quota consumption, while
    // keeping fallback results separate from preferred-provider recovery.
    if policy.cache_allowed() && provider != Provider::Offline {
        let mut c = CACHE
            .get_or_init(|| Mutex::new(SessionCache::default()))
            .lock()
            .unwrap();
        let actual_key = provider_cache_key(provider, &settings, from, &translation.to, input);
        c.insert(actual_key, translation.clone());
        if from == "auto" && !translation.from.is_empty() && translation.from != "auto" {
            let detected_key = provider_cache_key(
                provider,
                &settings,
                &translation.from,
                &translation.to,
                input,
            );
            c.insert(detected_key, translation.clone());
        }
        if provider == preferred
            && let Some(key) = key
        {
            c.insert(key, translation.clone());
        }
    }
    Ok(translation)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_ai_preference_distinguishes_dictionary_words_from_phrases() {
        let known = RequestOptions {
            dictionary_hit: true,
            ..Default::default()
        };
        assert!(known.prefers_ai("all at once", "en", "zh"));
        assert!(!known.prefers_ai("antigravity", "en", "zh"));
        assert!(!known.prefers_ai("反重力", "zh", "en"));
        let manual = RequestOptions {
            manual_provider: true,
            ..Default::default()
        };
        assert!(!manual.prefers_ai("Translate this sentence.", "en", "zh"));
    }
    #[test]
    #[ignore = "sends two synthetic mixed-language sentences to the configured free AI service"]
    fn configured_ai_translates_mixed_text_in_both_directions() {
        let (mut settings, _, _) = storage::load();
        settings.provider = Provider::Ai;
        settings.auto_pair = true;
        settings.from_index = 2;
        settings.to_index = 1;
        let mut failures = Vec::new();
        for (text, expected, manual) in [
            ("我把火车票保存在 Steam Deck 上了。", ("zh", "en"), true),
            (
                "The train stops beside a sign displaying the character 山.",
                ("en", "zh"),
                false,
            ),
        ] {
            let direction = settings.resolve_direction(text);
            let result = translate_streaming(
                text.to_owned(),
                direction,
                settings.clone(),
                RequestOptions {
                    manual_provider: manual,
                    ..Default::default()
                },
                &|| false,
                &|_| {},
            );
            match result {
                Ok(t)
                    if t.provider == Provider::Ai
                        && (t.from.as_str(), t.to.as_str()) == expected
                        && crate::language_detection::detect(&t.target, true)
                            == Some(expected.1) => {}
                Ok(t) => failures.push(format!(
                    "{expected:?}: {:?}, {}→{}",
                    t.provider, t.from, t.to
                )),
                Err(error) => failures.push(format!("{expected:?}: {error}")),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    #[ignore = "requires locally configured credentials and a confirmed free allowance"]
    fn configured_provider_translates_through_the_free_router() {
        let provider = match std::env::var("TRANSLATION_VERIFY_PROVIDER").as_deref() {
            Ok("Baidu") => Provider::Baidu,
            Ok("DeepL") => Provider::DeepL,
            _ => panic!("set TRANSLATION_VERIFY_PROVIDER to the provider to verify"),
        };
        let (mut settings, _, warning) = storage::load();
        assert!(warning.is_none(), "local settings could not be loaded");
        settings.provider = provider;
        assert!(
            routing::candidates(&settings).contains(&provider),
            "provider has no usable configured free allowance"
        );
        for (source, from, to) in [
            ("snake", "en", "zh"),
            ("你好", "zh", "en"),
            ("apologize to me", "en", "zh"),
            ("三梦奇缘，给我道歉", "zh", "en"),
        ] {
            let result = routing::translate_online(
                source,
                from,
                to,
                &settings,
                &routing::candidates_for(&settings, false),
                &|| false,
                |candidate, chunk, timeout| {
                    if candidate != provider {
                        return Err(Failure::new(
                            FailureKind::InvalidRequest,
                            "fallback disabled during provider verification",
                        ));
                    }
                    online(candidate, chunk, from, to, &settings, timeout)
                },
            )
            .unwrap_or_else(|error| panic!("{}", error.message()));
            assert_eq!(result.provider, provider);
            assert!(!result.target.trim().is_empty());
            if source == "snake" {
                assert!(result.target.contains('蛇'));
            } else if source == "你好" {
                let target = result.target.to_ascii_lowercase();
                assert!(target.contains("hello") || target.contains("hi"));
            } else if source == "apologize to me" {
                assert!(result.target.contains("道歉"));
                assert!(!result.target.contains("对不起"));
            } else {
                assert_ne!(
                    result.target.trim().to_ascii_lowercase(),
                    "apologize to me."
                );
            }
            println!("{}: {source} → {}", provider.name(), result.target);
        }
    }
    #[test]
    fn http_errors_keep_quota_rate_and_auth_distinct() {
        assert_eq!(http_failure(456).kind, FailureKind::Quota);
        assert_eq!(http_failure(429).kind, FailureKind::RateLimited);
        assert_eq!(http_failure(403).kind, FailureKind::Auth);
        assert_eq!(http_failure(503).kind, FailureKind::Transient);
    }
    #[test]
    fn cancelled_translation_makes_no_request() {
        let result = translate_streaming(
            "sad".into(),
            Settings::default().resolve_direction("sad"),
            Settings::default(),
            RequestOptions::default(),
            &|| true,
            &|_| {},
        );
        assert_eq!(result.err().unwrap(), "已取消");
    }
    #[test]
    fn exactly_five_thousand_unicode_characters_keep_the_standard_route() {
        let text = "中🦀".repeat(ONLINE_TEXT_LIMIT / 2);
        for force in [false, true] {
            let policy = choose_text_policy(&text, Provider::MyMemory, force);
            assert_eq!(policy.route, TextRoute::Standard);
            assert_eq!(policy.input, text);
            assert!(policy.cache_allowed());
            assert_eq!(policy.result_note(Provider::MyMemory, String::new()), "");
        }
    }
    #[test]
    fn long_documents_default_to_complete_local_input_without_an_extra_limit() {
        let text = format!("\n  {}\nend\n", "文".repeat(100_000));
        let policy = choose_text_policy(&text, Provider::Baidu, false);
        assert_eq!(policy.route, TextRoute::FullLocal);
        assert_eq!(policy.input, text);
        assert_eq!(policy.source, text);
        assert_eq!(policy.fallback_input(), text);
        assert!(!policy.cache_allowed());
        assert_eq!(
            policy.result_note(Provider::Offline, String::new()),
            LONG_LOCAL_NOTICE
        );
    }
    #[test]
    fn forced_online_uses_a_unicode_safe_prefix_and_preserves_the_document() {
        let prefix = "中🦀".repeat(ONLINE_TEXT_LIMIT / 2);
        let text = format!("{prefix}后续文档\n");
        let policy = choose_text_policy(&text, Provider::Baidu, true);
        assert_eq!(policy.route, TextRoute::OnlinePrefix);
        assert_eq!(policy.input, prefix);
        assert_eq!(policy.input.chars().count(), ONLINE_TEXT_LIMIT);
        assert_eq!(policy.source, text);
        assert!(!policy.cache_allowed());
        assert_eq!(
            policy.result_note(Provider::Baidu, String::new()),
            PARTIAL_ONLINE_NOTICE
        );
        let switched = policy.result_note(Provider::MyMemory, "已切换服务".into());
        assert!(switched.contains("已切换服务"));
        assert!(switched.contains(PARTIAL_ONLINE_NOTICE));
    }
    #[test]
    fn forced_online_failure_falls_back_to_the_whole_document_with_a_truthful_note() {
        let text = format!("{}这是后续内容", "a".repeat(ONLINE_TEXT_LIMIT));
        let policy = choose_text_policy(&text, Provider::MyMemory, true);
        assert_eq!(policy.input.chars().count(), ONLINE_TEXT_LIMIT);
        assert_eq!(policy.fallback_input(), text);
        let note = policy.result_note(Provider::Offline, "在线服务失败".into());
        assert_eq!(note, LONG_FALLBACK_NOTICE);
        assert!(!note.contains("后续内容未翻译"));
    }
    #[test]
    fn session_cache_evicts_least_recently_used_without_clearing_hot_entries() {
        let mut cache = SessionCache::default();
        let sample = |label: &str| Translation {
            source: label.into(),
            target: label.into(),
            from: "en".into(),
            to: "zh".into(),
            provider: Provider::Ai,
            elapsed_ms: 10,
            created: "00-00 00:00".into(),
            starred: false,
            note: String::new(),
        };
        for i in 0..MAX_CACHE_ENTRIES {
            cache.insert(format!("k{i}"), sample(&format!("v{i}")));
        }
        // Refresh k0 so k1 becomes the oldest entry.
        assert!(cache.get("k0").is_some());
        cache.insert("k_new".into(), sample("new"));
        assert!(cache.get("k0").is_some());
        assert!(cache.get("k1").is_none());
        assert!(cache.get("k_new").is_some());
        assert_eq!(cache.entries.len(), MAX_CACHE_ENTRIES);
    }
    #[test]
    fn provider_cache_key_ignores_unrelated_provider_credentials() {
        let mut a = Settings::default();
        let mut b = Settings::default();
        a.provider = Provider::Baidu;
        b.provider = Provider::Ai;
        a.credentials[Provider::Baidu.index()].key = "baidu-1".into();
        b.credentials[Provider::Baidu.index()].key = "baidu-2".into();
        a.credentials[Provider::Ai.index()].key = "ai-same".into();
        b.credentials[Provider::Ai.index()].key = "ai-same".into();
        assert_eq!(
            provider_cache_key(Provider::Ai, &a, "en", "zh", "hello"),
            provider_cache_key(Provider::Ai, &b, "en", "zh", "hello")
        );
    }
    #[test]
    fn explicit_local_selection_keeps_full_document_even_with_online_force() {
        let text = "x".repeat(ONLINE_TEXT_LIMIT + 1);
        let policy = choose_text_policy(&text, Provider::Offline, true);
        assert_eq!(policy.route, TextRoute::FullLocal);
        assert_eq!(policy.input, text);
        assert_eq!(policy.source, text);
    }
}
