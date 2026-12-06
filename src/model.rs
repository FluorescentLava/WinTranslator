use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Provider {
    Ai,
    Baidu,
    DeepL,
    Offline,
    #[default]
    MyMemory,
    // Old history items retain the service that produced their translation.
    #[serde(rename = "Tencent")]
    ArchivedTencent,
    #[serde(rename = "Youdao")]
    ArchivedYoudao,
}
impl Provider {
    pub const ALL: [Self; 5] = [
        Self::Ai,
        Self::Baidu,
        Self::DeepL,
        Self::MyMemory,
        Self::Offline,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Ai => "AI 翻译",
            Self::Baidu => "百度翻译",
            Self::DeepL => "DeepL",
            Self::Offline => "本地离线",
            Self::MyMemory => "MyMemory",
            Self::ArchivedTencent => "腾讯翻译",
            Self::ArchivedYoudao => "有道翻译",
        }
    }
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|x| *x == self)
            .unwrap_or(usize::MAX)
    }
    pub fn needs_key(self) -> bool {
        matches!(self, Self::Ai | Self::Baidu | Self::DeepL)
    }
}
fn active_provider<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Provider, D::Error> {
    Ok(match Provider::deserialize(d)? {
        Provider::ArchivedTencent | Provider::ArchivedYoudao => Provider::DeepL,
        provider => provider,
    })
}

#[derive(Clone, Copy)]
pub struct Language {
    pub label: &'static str,
    pub code: &'static str,
}
pub const LANGUAGES: [Language; 12] = [
    Language {
        label: "自动检测",
        code: "auto",
    },
    Language {
        label: "中文(简体)",
        code: "zh",
    },
    Language {
        label: "英语",
        code: "en",
    },
    Language {
        label: "日语",
        code: "ja",
    },
    Language {
        label: "韩语",
        code: "ko",
    },
    Language {
        label: "法语",
        code: "fr",
    },
    Language {
        label: "德语",
        code: "de",
    },
    Language {
        label: "西班牙语",
        code: "es",
    },
    Language {
        label: "俄语",
        code: "ru",
    },
    Language {
        label: "葡萄牙语",
        code: "pt",
    },
    Language {
        label: "意大利语",
        code: "it",
    },
    Language {
        label: "阿拉伯语",
        code: "ar",
    },
];
/// A snapshot of the direction for one input, shared by the pickers and the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanguageDirection {
    source_index: usize,
    target_index: usize,
    source: &'static str,
}

impl LanguageDirection {
    pub fn indices(self) -> (usize, usize) {
        (self.source_index, self.target_index)
    }

    pub fn from(self) -> &'static str {
        self.source
    }

    pub fn to(self) -> &'static str {
        LANGUAGES[self.target_index].code
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Credential {
    pub id: String,
    pub key: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeepLPlan {
    /// Existing settings without a plan retain the meaning of `deepl_free`.
    #[default]
    Auto,
    Developer,
    LegacyFree,
    Paid,
}
impl DeepLPlan {
    pub fn is_free(self) -> bool {
        matches!(self, Self::Developer | Self::LegacyFree)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Developer => "DeepL Developer",
            Self::LegacyFree => "DeepL API Free（旧版）",
            Self::Paid => "DeepL 付费计划",
            Self::Auto => "DeepL 旧设置兼容",
        }
    }

    pub fn api_base_url(self) -> Option<&'static str> {
        match self {
            Self::Developer | Self::LegacyFree => Some("https://api-free.deepl.com"),
            Self::Auto | Self::Paid => None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "active_provider")]
    pub provider: Provider,
    pub theme: usize,
    pub auto_offline: bool,
    pub deepl_free: bool,
    #[serde(default)]
    pub deepl_plan: DeepLPlan,
    pub from_index: usize,
    pub to_index: usize,
    // The legacy `auto_pair` also recorded temporary swaps and was reset on the next edit.
    // Only the settings switch writes this preference.
    #[serde(rename = "auto_bilingual_input")]
    pub auto_pair: bool,
    pub auto_start: bool,
    #[serde(skip)]
    pub credentials: [Credential; 3],
    #[serde(skip)]
    pub ai_environment_key: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: Provider::MyMemory,
            theme: 0,
            auto_offline: true,
            deepl_free: true,
            deepl_plan: DeepLPlan::Developer,
            from_index: 1,
            to_index: 2,
            auto_pair: true,
            auto_start: true,
            credentials: Default::default(),
            ai_environment_key: String::new(),
        }
    }
}
impl Settings {
    pub fn effective_deepl_plan(&self) -> DeepLPlan {
        match self.deepl_plan {
            DeepLPlan::Auto if self.deepl_free => DeepLPlan::LegacyFree,
            DeepLPlan::Auto => DeepLPlan::Paid,
            plan => plan,
        }
    }

    pub fn resolve_direction(&self, text: &str) -> LanguageDirection {
        self.direction_for_input(text, None)
    }

    pub fn direction_for_input(
        &self,
        text: &str,
        previous: Option<LanguageDirection>,
    ) -> LanguageDirection {
        if self.auto_pair && self.from_index <= 2 && matches!(self.to_index, 1 | 2) {
            let detected = crate::language_detection::detect(text, true);
            if let Some(index) =
                detected.and_then(|code| LANGUAGES.iter().position(|l| l.code == code))
            {
                return LanguageDirection {
                    source_index: index,
                    target_index: if index == 1 { 2 } else { 1 },
                    source: LANGUAGES[index].code,
                };
            }
            if let Some(previous) = previous {
                return previous;
            }
            let source = if self.to_index == 1 { 2 } else { 1 };
            return LanguageDirection {
                source_index: source,
                target_index: self.to_index,
                source: LANGUAGES[source].code,
            };
        }
        self.selected_direction(text)
    }

    pub fn selected_direction(&self, text: &str) -> LanguageDirection {
        let source_index = self.from_index.min(LANGUAGES.len() - 1);
        LanguageDirection {
            source_index,
            target_index: self.to_index.clamp(1, LANGUAGES.len() - 1),
            source: if source_index == 0 {
                crate::language_detection::detect(text, false).unwrap_or("auto")
            } else {
                LANGUAGES[source_index].code
            },
        }
    }

    pub fn credential(&self) -> Credential {
        self.credentials
            .get(self.provider.index())
            .cloned()
            .unwrap_or_default()
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Translation {
    pub source: String,
    pub target: String,
    pub from: String,
    pub to: String,
    pub provider: Provider,
    pub elapsed_ms: u64,
    pub created: String,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub note: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepl_plan_migrates_old_settings_without_enabling_paid_accounts() {
        let old_free: Settings = serde_json::from_str(r#"{"deepl_free":true}"#).unwrap();
        assert_eq!(old_free.deepl_plan, DeepLPlan::Auto);
        assert_eq!(old_free.effective_deepl_plan(), DeepLPlan::LegacyFree);
        let old_paid: Settings = serde_json::from_str(r#"{"deepl_free":false}"#).unwrap();
        assert_eq!(old_paid.effective_deepl_plan(), DeepLPlan::Paid);
        assert!(!old_paid.effective_deepl_plan().is_free());
        let developer: Settings =
            serde_json::from_str(r#"{"deepl_free":false,"deepl_plan":"developer"}"#).unwrap();
        assert_eq!(developer.effective_deepl_plan(), DeepLPlan::Developer);
        assert_eq!(
            Settings::default().effective_deepl_plan(),
            DeepLPlan::Developer
        );
        assert_eq!(
            serde_json::from_str::<Settings>(&serde_json::to_string(&old_free).unwrap())
                .unwrap()
                .effective_deepl_plan(),
            DeepLPlan::LegacyFree
        );
    }

    #[test]
    fn first_selection_edits_and_provider_changes_share_the_same_direction() {
        let mut settings = Settings::default();
        let input = "Please look at the character 水 on the map.";
        let first = settings.resolve_direction(input);
        assert_eq!(first.indices(), (2, 1));
        settings.provider = Provider::Ai;
        assert_eq!(settings.resolve_direction(input), first);
        let chinese = settings.direction_for_input("在 Steam Deck 上运行。", Some(first));
        assert_eq!((chinese.from(), chinese.to()), ("zh", "en"));
        assert_eq!(settings.direction_for_input("123!", Some(chinese)), chinese);
        assert_eq!(settings.direction_for_input(input, Some(chinese)), first);
    }

    #[test]
    fn manual_swap_lasts_for_this_input_and_an_explicitly_fixed_pair_survives_edits() {
        let mut settings = Settings {
            from_index: 2,
            to_index: 1,
            ..Settings::default()
        };
        let source = "这是一段中文。";
        assert_eq!(settings.selected_direction(source).indices(), (2, 1));
        assert_eq!(settings.resolve_direction(source).indices(), (1, 2));
        settings.from_index = 3;
        settings.to_index = 1;
        assert_eq!(settings.resolve_direction(source).indices(), (3, 1));
        settings.from_index = 2;
        settings.auto_pair = false;
        assert_eq!(settings.resolve_direction(source).indices(), (2, 1));
        settings.from_index = 0;
        settings.to_index = 6;
        let direction = settings.resolve_direction(source);
        assert_eq!(direction.indices(), (0, 6));
        assert_eq!((direction.from(), direction.to()), ("zh", "de"));
    }

    #[test]
    fn old_temporary_swap_and_new_saved_opt_out_are_distinct() {
        let old: Settings =
            serde_json::from_str(r#"{"from_index":2,"to_index":1,"auto_pair":false}"#).unwrap();
        assert_eq!(old.resolve_direction("请打开设置").indices(), (1, 2));
        let fixed = Settings {
            auto_pair: false,
            ..old
        };
        let saved: Settings =
            serde_json::from_str(&serde_json::to_string(&fixed).unwrap()).unwrap();
        assert_eq!(saved.resolve_direction("请打开设置").indices(), (2, 1));
    }
}
