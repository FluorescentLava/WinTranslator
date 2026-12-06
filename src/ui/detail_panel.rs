use super::*;
use crate::{dictionary::Entry, word_details::WordDetails};

impl Translator {
    pub(super) fn load_word_details(&mut self, cx: &ComponentContext<Self>) {
        if self.word_details_complete || self.word_details_task.is_some() {
            return;
        }
        let Some(output) = &self.output else { return };
        if output.source.trim() != self.source_text().trim()
            || crate::word_details::direction(output, self.entry.is_some()).is_none()
        {
            return;
        }
        let revision = self.revision;
        let word = output.source.trim().to_owned();
        self.word_details_task = Some(cx.spawn_background(move |token| {
            let (data, refresh) = crate::word_details::local(&word, &|| token.is_cancelled());
            Message::LocalWordDetails(revision, data, refresh)
        }));
    }

    pub(super) fn receive_local_details(
        &mut self,
        cx: &ComponentContext<Self>,
        data: WordDetails,
        refresh: bool,
    ) {
        if self.settings.provider == Provider::Offline || (!refresh && !data.morphemes.is_empty()) {
            return self.receive_word_details(cx, data, false);
        }
        let Some(output) = &self.output else { return };
        let revision = self.revision;
        let word = output.source.trim().to_owned();
        self.word_details = data.clone();
        self.check_recordings(cx);
        self.word_details_task = Some(cx.spawn_background(move |token| {
            if refresh {
                let data =
                    crate::word_details::refresh_dictionary(&word, data, &|| token.is_cancelled());
                return Message::LocalWordDetails(revision, data, false);
            }
            let data = crate::word_details::fetch_parts(&word, data, &|| token.is_cancelled());
            Message::WordDetailsReady(revision, data, false)
        }));
    }

    pub(super) fn receive_word_details(
        &mut self,
        cx: &ComponentContext<Self>,
        data: WordDetails,
        supplemented: bool,
    ) {
        self.word_details_task = None;
        let Some(output) = &self.output else { return };
        let Some(direction) = crate::word_details::direction(output, self.entry.is_some()) else {
            return;
        };
        let word = output.source.trim().to_owned();
        if let Some(ai_entry) = data.entry(&word, direction) {
            augment_entry(&mut self.entry, ai_entry);
        }
        self.word_details = data;
        self.check_recordings(cx);
        self.word_details_complete = true;
        if supplemented
            || self.settings.provider == Provider::Offline
            || !crate::ai::available(&self.settings)
        {
            return;
        }
        let needs_senses = missing_senses(self.entry.as_ref());
        let revision = self.revision;
        let settings = self.settings.clone();
        let data = self.word_details.clone();
        self.word_details_complete = false;
        self.word_details_task = Some(cx.spawn_background(move |cancel| {
            let data = crate::word_details::supplement(
                &word,
                direction,
                needs_senses,
                data,
                &settings,
                &|| cancel.is_cancelled(),
            );
            Message::WordDetailsReady(revision, data, true)
        }));
    }

    pub(super) fn word_details_height(&self, no_senses: bool) -> f64 {
        let data = &self.word_details;
        if !data.has_sections() {
            return if no_senses { 24.0 } else { 0.0 };
        }
        let width = POPUP_CONTENT_WIDTH - 60.0;
        let mut height = if data.morphemes.is_empty() {
            0.0
        } else {
            32.0 + data
                .morphemes
                .iter()
                .map(|part| {
                    visual_lines(
                        &format!("{}　{}", part.notation(), part.meaning),
                        14.0,
                        width - 42.0,
                    ) as f64
                        * 21.0
                })
                .sum::<f64>()
                + data.morphemes.len().saturating_sub(1) as f64 * 2.0
        };
        if !data.examples.is_empty() {
            height += 26.0;
            for ex in &data.examples {
                let playable = ex
                    .audio
                    .as_ref()
                    .is_some_and(|r| self.audio_checks.has_recording(r));
                let available = width - if playable { 32.0 } else { 0.0 };
                height +=
                    8.0 + (visual_lines(&ex.text, 14.0, available) as f64 * 21.0)
                        .max(if playable { 28.0 } else { 0.0 });
                if !ex.translation.is_empty() {
                    height += 2.0 + visual_lines(&ex.translation, 13.0, width) as f64 * 19.0;
                }
                let (source, article) = ex.attribution();
                if !source.is_empty() {
                    height += 2.0
                        + if article.is_some() {
                            32.0
                        } else {
                            visual_lines(&format!("—— {source}"), 12.0, width) as f64 * 17.0
                        };
                }
            }
        }
        height + if no_senses { 0.0 } else { 10.0 }
    }

    pub(super) fn word_details_panel(&self, cx: &ViewContext<Self>, no_senses: bool) -> View {
        let data = &self.word_details;
        if !data.has_sections() {
            return if no_senses {
                muted(if self.word_details_task.is_some() {
                    "正在查词典…"
                } else {
                    "暂无更多释义"
                })
                .into()
            } else {
                View::empty()
            };
        }
        let parts = if data.morphemes.is_empty() {
            View::empty()
        } else {
            let heading = if self.output.as_ref().is_some_and(|out| out.to == "en") {
                "构词"
            } else {
                "词根词缀"
            };
            let rows = StackPanel::new().spacing(2.0).keyed_children(
                data.morphemes.iter().enumerate().map(|(index, p)| {
                    (
                        index,
                        Grid::new()
                            .columns([GridLength::Pixel(36.0), Star(1.0)])
                            .column_spacing(6.0)
                            .children((
                                muted(p.kind.label()).vertical_alignment(Center),
                                text(format!("{}　{}", p.notation(), p.meaning), 14.0)
                                    .is_text_selection_enabled(true)
                                    .grid_column(1),
                            )),
                    )
                }),
            );
            let citation = data.wiktionary_revision.and_then(|revision| {
                HyperlinkButton::new()
                    .navigate_uri(format!(
                        "https://en.wiktionary.org/w/index.php?oldid={revision}"
                    ))
                    .ok()
            });
            let reference: View = match citation {
                Some(link) => link
                    .height(28.0)
                    .min_height(0.0)
                    .grid_column(1)
                    .automation_name("查看维基词典构词出处")
                    .content(muted("维基词典"))
                    .tooltip("查看构词出处"),
                None => muted("有道词典")
                    .grid_column(1)
                    .vertical_alignment(Center)
                    .into(),
            };
            let heading = Grid::new()
                .height(28.0)
                .columns([Star(1.0), Auto])
                .children((muted(heading).vertical_alignment(Center), reference));
            StackPanel::new().spacing(4.0).children((heading, rows))
        };
        let examples = if data.examples.is_empty() {
            View::empty()
        } else {
            let rows = StackPanel::new().spacing(8.0).keyed_children(
                data.examples.iter().enumerate().map(|(id, sample)| {
                    let row = Grid::new()
                        .columns([Star(1.0), Auto])
                        .column_spacing(4.0)
                        .children((
                            text(&sample.text, 14.0)
                                .is_text_selection_enabled(true)
                                .vertical_alignment(Center),
                            if let Some(audio) = sample
                                .audio
                                .as_ref()
                                .filter(|r| self.audio_checks.has_recording(r))
                            {
                                Button::new()
                                    .style(ButtonStyle::Subtle)
                                    .width(28.0)
                                    .height(28.0)
                                    .min_height(0.0)
                                    .min_width(0.0)
                                    .padding(0.0)
                                    .horizontal_content_alignment(HorizontalAlignment::Center)
                                    .vertical_content_alignment(Center)
                                    .automation_name("播放例句录音")
                                    .on_click(cx.message(Message::PlayExample(audio.clone())))
                                    .grid_column(1)
                                    .content(speaker_icon())
                                    .tooltip("播放例句录音")
                            } else {
                                View::empty()
                            },
                        ));
                    let (source, article) = sample.attribution();
                    let credit = muted(format!("—— {source}"))
                        .horizontal_alignment(HorizontalAlignment::Right);
                    let source_line: View = if let Some((title, url)) = article
                        && let Ok(link) = HyperlinkButton::new().navigate_uri(url)
                    {
                        link.height(32.0)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .automation_name(format!("{source} · {title}"))
                            .content(credit)
                            .tooltip(title)
                    } else if source.is_empty() {
                        View::empty()
                    } else {
                        credit.is_text_selection_enabled(true).into()
                    };
                    (
                        id,
                        StackPanel::new().spacing(2.0).children((
                            row,
                            if sample.translation.is_empty() {
                                View::empty()
                            } else {
                                text(&sample.translation, 13.0)
                                    .opacity(0.72)
                                    .is_text_selection_enabled(true)
                                    .into()
                            },
                            source_line,
                        )),
                    )
                }),
            );
            StackPanel::new()
                .spacing(4.0)
                .children((muted("例句"), rows))
        };
        StackPanel::new().spacing(8.0).children((parts, examples))
    }
}

fn lacks_definitions(entry: &Entry) -> bool {
    match entry.direction {
        crate::dictionary::LookupDirection::EnglishToChinese => !entry.senses.iter().any(|s| {
            s.definition
                .chars()
                .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
        }),
        crate::dictionary::LookupDirection::ChineseToEnglish => entry.senses.is_empty(),
    }
}

pub(super) fn missing_senses(entry: Option<&Entry>) -> bool {
    entry.is_none_or(|e| e.parts_of_speech.is_empty() || lacks_definitions(e))
}

pub(super) fn augment_entry(entry: &mut Option<Entry>, ai: Entry) {
    let Some(old) = entry else {
        *entry = Some(ai);
        return;
    };
    if old.direction != ai.direction || !old.word.eq_ignore_ascii_case(&ai.word) {
        return;
    }
    if lacks_definitions(old) {
        old.senses.extend(ai.senses);
    } else if old.parts_of_speech.is_empty() {
        for sense in &mut old.senses {
            if let Some(pos) = ai.senses.iter().find(|s| s.definition == sense.definition)
                && sense.part_of_speech.is_empty()
            {
                sense.part_of_speech = pos.part_of_speech.clone();
            }
        }
    }
    if old.parts_of_speech.is_empty() {
        old.parts_of_speech = ai.parts_of_speech;
    }
}
