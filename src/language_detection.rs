#[derive(Default)]
struct ScriptCounts {
    han: usize,
    kana: usize,
    hangul: usize,
    latin_words: usize,
    cyrillic_words: usize,
    arabic_words: usize,
}

impl ScriptCounts {
    fn count(&mut self, sample: &str) {
        let mut previous = None;
        for c in sample.chars() {
            // Digits and combining marks inside an identifier or word do not start a new word.
            if c.is_ascii_digit() || matches!(c, '\u{0300}'..='\u{036f}' | '\'' | '’') {
                continue;
            }
            let script = if c.is_ascii_alphabetic() {
                Some("latin")
            } else {
                match c as u32 {
                    0x3400..=0x4dbf
                    | 0x4e00..=0x9fff
                    | 0xf900..=0xfaff
                    | 0x20000..=0x2ee5f
                    | 0x2f800..=0x2fa1f
                    | 0x30000..=0x3347f => {
                        self.han += 1;
                        None
                    }
                    0x3041..=0x3096 | 0x30a1..=0x30fa | 0x31f0..=0x31ff | 0xff66..=0xff9d => {
                        self.kana += 1;
                        None
                    }
                    0x1100..=0x11ff
                    | 0x3131..=0x318e
                    | 0xa960..=0xa97c
                    | 0xac00..=0xd7a3
                    | 0xd7b0..=0xd7fb => {
                        self.hangul += 1;
                        None
                    }
                    0x00c0..=0x024f | 0x1e00..=0x1eff | 0xff21..=0xff3a | 0xff41..=0xff5a
                        if c.is_alphabetic() =>
                    {
                        Some("latin")
                    }
                    0x0400..=0x052f if c.is_alphabetic() => Some("ru"),
                    0x0600..=0x06ff | 0x0750..=0x077f | 0x08a0..=0x08ff if c.is_alphabetic() => {
                        Some("ar")
                    }
                    _ => None,
                }
            };
            if previous != script {
                match script {
                    Some("latin") => self.latin_words += 1,
                    Some("ru") => self.cyrillic_words += 1,
                    Some("ar") => self.arabic_words += 1,
                    _ => {}
                }
            }
            previous = script;
        }
    }
}

/// Count words in spaced scripts and characters in unspaced scripts so an embedded
/// product name or a short quotation does not determine a paragraph's direction.
pub fn detect(text: &str, bilingual: bool) -> Option<&'static str> {
    const SAMPLE_BYTES: usize = 2048;
    let mut counts = ScriptCounts::default();
    if text.len() <= 3 * SAMPLE_BYTES {
        counts.count(text);
    } else {
        for start in [
            0,
            (text.len() - SAMPLE_BYTES) / 2,
            text.len() - SAMPLE_BYTES,
        ] {
            let start_boundary = text.ceil_char_boundary(start);
            let end_boundary = text.floor_char_boundary(start + SAMPLE_BYTES);
            counts.count(&text[start_boundary..end_boundary]);
        }
    }

    // Han is shared by Chinese and Japanese. Kana in running Japanese text is
    // evidence for assigning the adjoining kanji to Japanese as well.
    let (han_language, han_score) = if counts.kana > 0 && counts.kana * 4 >= counts.han {
        ("ja", counts.han + counts.kana)
    } else {
        ("zh", counts.han)
    };
    let candidates = [
        ("en", counts.latin_words),
        ("ru", counts.cyrillic_words),
        ("ar", counts.arabic_words),
        ("ko", counts.hangul),
        (han_language, han_score),
    ];
    let (language, score) = candidates.into_iter().max_by_key(|(_, score)| *score)?;
    // Latin script alone cannot distinguish English from French, German, etc.
    (score != 0 && (language != "en" || bilingual)).then_some(language)
}

#[cfg(test)]
mod tests {
    use super::detect;

    #[test]
    fn direction_follows_the_sentence_around_quotes_and_product_names() {
        let english = "After the workshop the group followed the river across the valley. \
                       The notes on the screen displayed the character 水 beside a small map. \
                       Several students copied the map into their notebooks and took it to \
                       the library so that everyone could find the route again next week.";
        assert_eq!(detect(english, true), Some("en"));
        assert_eq!(detect("“水” is the label on the map.", true), Some("en"));
        assert_eq!(
            detect("请在 Windows Terminal 里运行这个命令。", true),
            Some("zh")
        );
        assert_eq!(detect("WinTranslater支持英译中", true), Some("zh"));
        assert_eq!(detect("𠀀", true), Some("zh"));
    }

    #[test]
    fn uninformative_or_ambiguous_input_can_defer_to_the_language_setting() {
        for input in ["", "123,456.7", "？ 🙂 １２３", "١٢٣"] {
            assert_eq!(detect(input, true), None);
        }
        assert_eq!(detect("running", true), Some("en"));
        assert_eq!(detect("les mots de la phrase", false), None);
        assert_eq!(detect("今日はいい天気", false), Some("ja"));
        assert_eq!(detect("안녕하세요", false), Some("ko"));
        assert_eq!(detect("Добрый день", false), Some("ru"));
        assert_eq!(detect("مرحبا", false), Some("ar"));
    }

    #[test]
    fn long_document_sampling_remains_on_character_boundaries() {
        let input = format!("{}\n{}", "🙂".repeat(1500), "请使用 Windows。".repeat(450));
        assert_eq!(detect(&input, true), Some("zh"));
    }
}
