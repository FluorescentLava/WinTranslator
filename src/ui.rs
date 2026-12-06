use crate::{api, input_layout, model::*, native, offline, storage};
use GridLength::{Auto, Star};
use HorizontalAlignment::Stretch;
use VerticalAlignment::Center;
use windows_reactor::*;
mod detail_panel;
mod speech_controls;
use speech_controls::{AudioButton, AudioChecks};

#[derive(Clone, Default)]
pub struct WindowInput {
    pub settings_window: bool,
    pub tab: String,
    pub parent: Option<LocalSender<Message>>,
    pub initial_configuration: Option<(Settings, Vec<Translation>, Option<String>)>,
}
impl PartialEq for WindowInput {
    fn eq(&self, other: &Self) -> bool {
        self.settings_window == other.settings_window && self.tab == other.tab
    }
}
#[derive(Clone)]
pub enum Message {
    Text(String),
    Translate,
    Debounced(u64),
    AiProgress(u64, crate::ai::Progress),
    Finished(
        u64,
        Result<Translation, String>,
        Option<crate::dictionary::Entry>,
    ),
    ChineseDefinitionsReady(u64, Option<crate::dictionary::Entry>),
    LocalWordDetails(u64, crate::word_details::WordDetails, bool),
    WordDetailsReady(u64, crate::word_details::WordDetails, bool),
    PlayExample(crate::word_details::Recording),
    Details(bool),
    ProseExpanded(bool),
    PopupFrame(native::PopupFrame),
    Pronounce(crate::speech::Accent),
    Pronounced(u64, u64, AudioButton, Result<(), String>),
    VoiceChecked(u64, Option<crate::speech::Accent>),
    RecordingChecked(u64, String, bool),
    LocalPhoneticReady(u64, String, String),
    PhoneticsReady(u64, String, Result<crate::speech::Phonetics, String>),
    ColorScheme(ColorScheme),
    RepairCaret(u8),
    RetryCaret(u8),
    Dismiss,
    Drag,
    Show,
    PopupActivated(u64),
    PopupFocusReady(u64),
    FocusPopupInput(u64, u8),
    InputFocusResult(u64, u8, bool),
    PopupDismissed(u64),
    PopupHidden(u64),
    CaptureSelection(crate::selection::CaptureRequest, bool),
    SelectionCaptured(u64, crate::selection::Source, Option<String>, bool),
    Quit,
    Composition(bool),
    ClearInput,
    CopyResult,
    CopyReset(u64),
    ToggleStar,
    OpenSettings,
    SettingsClosed,
    Reload,
    Tab(Option<String>),
    Swap,
    Provider(Option<usize>),
    ProviderPicker(bool),
    CloseProviderPicker(u64),
    Source(Option<usize>),
    Target(Option<usize>),
    AutoPair(bool),
    AutoStart(bool),
    SetId(Provider, String),
    SetKey(Provider, String),
    AutoOffline(bool),
    DownloadModels,
    PauseModelDownload,
    CancelModelDownload,
    UninstallModels,
    ModelsStatus(crate::model_download::Status),
    DeepLPlan(Option<usize>),
    Save,
    Theme(Option<usize>),
    Search(String),
    Restore(usize),
    Star(usize),
    CopyHistory(usize),
    Warmed,
}
pub struct Translator {
    settings_window: bool,
    parent: Option<LocalSender<Message>>,
    settings_open: bool,
    tab: String,
    text: String,
    direction: LanguageDirection,
    force_online_for_long_text: bool,
    manual_provider: bool,
    ai_preview: Option<crate::ai::Progress>,
    ai_updates: std::sync::Arc<std::sync::Mutex<Option<crate::ai::Progress>>>,
    pending_provider: Option<Provider>,
    output: Option<Translation>,
    entry: Option<crate::dictionary::Entry>,
    pending_chinese_entry: Option<crate::dictionary::Entry>,
    definitions_task: Option<ComponentTask>,
    word_details: crate::word_details::WordDetails,
    word_details_task: Option<ComponentTask>,
    word_details_complete: bool,
    details_open: bool,
    prose_expanded: bool,
    popup_frame: Option<native::PopupFrame>,
    popup_details_reveal: f64,
    popup_details_from: f64,
    popup_committed_reveal: std::rc::Rc<std::cell::Cell<f64>>,
    popup_input_from: f64,
    popup_committed_input_height: std::rc::Rc<std::cell::Cell<f64>>,
    popup_result_from: f64,
    popup_committed_result_height: std::rc::Rc<std::cell::Cell<f64>>,
    /// Changes with every edit, so the native caret can be refreshed.
    input_revision: u64,
    input_compact: bool,
    input_height: f64,
    provider_picker_open: bool,
    provider_picker_selected: Option<Provider>,
    provider_picker_revision: u64,
    color_scheme: ColorScheme,
    settings: Settings,
    settings_load_warning: Option<String>,
    history: Vec<Translation>,
    query: String,
    busy: bool,
    revision: u64,
    task: Option<ComponentTask>,
    speech_task: Option<ComponentTask>,
    speech_revision: u64,
    speech_error: Option<String>,
    audio_checks: AudioChecks,
    phonetics_word: String,
    local_phonetic: String,
    phonetics: Option<crate::speech::Phonetics>,
    phonetics_task: Option<ComponentTask>,
    selection_task: Option<ComponentTask>,
    selection_revision: u64,
    copied_revision: Option<u64>,
    copy_task: Option<ComponentTask>,
    model_download_status: crate::model_download::Status,
    model_download_watch: Option<ComponentTask>,
    offline_ready: bool,
    status: String,
    error: bool,
    input: ElementRef<TextBox>,
    provider_button: ElementRef<Button>,
    popup_surface: ElementRef<Border>,
    result_opacity: std::rc::Rc<std::cell::Cell<f64>>,
    popup_animation_revision: Option<u64>,
}
/// Width one line of text has inside the input box.
const INPUT_LINE_WIDTH: f64 =
    POPUP_CONTENT_WIDTH - input_layout::PADDING_LEFT - input_layout::PADDING_RIGHT;

/// Lines `value` occupies in the input box, from WinUI's own text layout.
fn input_wrapped_lines(value: &str, font_size: f64) -> usize {
    let scale = font_size / EDITOR_FONT_SIZE;
    wrapped_text_lines(value, EDITOR_FONT_SIZE, INPUT_LINE_WIDTH / scale)
}

fn wrapped_text_lines(value: &str, font_size: f64, width: f64) -> usize {
    let measured = || {
        let line = measure_wrapped_text_height("A", font_size, width)?;
        let height =
            measure_wrapped_text_height(&input_layout::measurable(value), font_size, width)?;
        // Lines that use a fallback font can be slightly taller than the probe.
        (line > 0.0).then(|| ((height / line) + 0.25).floor().max(1.0) as usize)
    };
    measured().unwrap_or_else(|| input_layout::estimate_lines(value, font_size, width))
}

fn caret_color(dark: bool) -> Color {
    if dark {
        Color::rgb(245, 245, 245)
    } else {
        Color::rgb(24, 24, 24)
    }
}

fn text(value: impl Into<String>, size: f64) -> TextBlock {
    TextBlock::new()
        .text(value)
        .font_size(size)
        .text_wrapping(TextWrapping::Wrap)
}
fn muted(value: impl Into<String>) -> TextBlock {
    text(value, 12.0).opacity(0.6)
}
fn popup_language(language: &Language) -> &'static str {
    if language.code == "zh" {
        "中文"
    } else {
        language.label
    }
}
fn meaning_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn meaning_parts(value: &str) -> impl Iterator<Item = &str> {
    value
        .split([',', '，', ';', '；', '、', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
}
fn display_senses(
    entry: &crate::dictionary::Entry,
    primary: &str,
) -> Vec<crate::dictionary::Sense> {
    if entry.direction == crate::dictionary::LookupDirection::ChineseToEnglish {
        let primary = meaning_key(primary);
        return entry
            .senses
            .iter()
            .filter(|sense| meaning_key(&sense.definition) != primary)
            .cloned()
            .collect();
    }
    let mut seen = std::collections::HashSet::new();
    let mut senses = Vec::new();
    for sense in &entry.senses {
        let definition = meaning_parts(&sense.definition)
            .filter(|part| part.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)))
            .filter(|part| seen.insert((sense.part_of_speech.clone(), meaning_key(part))))
            .collect::<Vec<_>>()
            .join("，");
        if !definition.is_empty() {
            senses.push(crate::dictionary::Sense {
                part_of_speech: sense.part_of_speech.clone(),
                definition,
            });
        }
    }
    senses
}
fn visual_lines(value: &str, font_size: f64, width: f64) -> usize {
    input_layout::estimate_lines(value, font_size, width)
}
fn wrapped_text_height(value: &str, font_size: f64, width: f64, line_height: f64) -> f64 {
    let trimmed = value.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return line_height;
    }
    if trimmed.chars().nth(1600).is_some() {
        return visual_lines(trimmed, font_size, width) as f64 * line_height;
    }
    measure_wrapped_text_height(trimmed, font_size, width)
        .map(|height| height.ceil())
        .unwrap_or_else(|| visual_lines(trimmed, font_size, width) as f64 * line_height)
}
fn dictionary_metadata(entry: &crate::dictionary::Entry) -> String {
    entry.parts_of_speech.join(" · ")
}

fn copy_text_to_clipboard(value: &str) -> bool {
    !value.is_empty()
        && arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(value.to_owned()))
            .is_ok()
}

fn merge_chinese_entries(
    local: Option<crate::dictionary::Entry>,
    online: Option<crate::dictionary::Entry>,
) -> Option<crate::dictionary::Entry> {
    let Some(online) = online else {
        return local;
    };
    if let Some(local) = local {
        if local.direction != online.direction || local.word != online.word {
            return Some(local);
        }
    }
    // Exact Chinese-English entries take priority over reverse-index matches,
    // which can also contain inflected words or borrowings from other languages.
    Some(online)
}
fn at(view: impl Into<View>, row: i32, column: i32) -> View {
    Grid::new()
        .grid_row(row)
        .grid_column(column)
        .children((view.into(),))
}
// Native Fluent vector glyphs use their intrinsic size and centered layout.
const TRANSLATE: &str = "\u{E8C1}";
const SETTINGS: &str = "\u{E713}";
const HISTORY: &str = "\u{E81C}";
const CLEAR: &str = "\u{E711}";
const COPY: &str = "\u{E8C8}";
const CHECK: &str = "\u{E73E}";
const STAR_OUTLINE: &str = "\u{E734}";
const STAR_FILLED: &str = "\u{E735}";
const WARNING: &str = "\u{E783}";
const POPUP_WIDTH: f64 = 480.0;
const POPUP_CONTENT_WIDTH: f64 = POPUP_WIDTH - 32.0;
const EDITOR_FONT_SIZE: f64 = input_layout::COMPACT_FONT;
const INPUT_COMPACT_KEY: u64 = 1 << 4;
const RESULT_COMPACT_KEY: u64 = 1 << 5;
const PROSE_EXPANDED_KEY: u64 = 1 << 1;
fn icon(path: &str) -> FontIcon {
    FontIcon::new().glyph(path)
}
fn speaker_icon() -> View {
    Viewbox::new()
        .width(14.0)
        .height(14.0)
        .stretch(windows_reactor::Stretch::Uniform)
        .opacity(0.7)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(Center)
        // Optical alignment: shift the glyph left 1 DIP and down 2 DIPs.
        .margin(Thickness::new(-1.0, 2.0, 1.0, -2.0))
        .slot(
            ViewboxSlot::Child,
            icon("\u{E994}")
                .width(20.0)
                .height(20.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(Center),
        )
}
fn provider_icon(provider: Provider) -> Image {
    let data: &'static [u8] = match provider {
        Provider::Ai => include_bytes!("../assets/providers/zhipu.png"),
        Provider::ArchivedTencent => include_bytes!("../assets/providers/tencent.png"),
        Provider::Baidu => include_bytes!("../assets/providers/baidu.png"),
        Provider::ArchivedYoudao => include_bytes!("../assets/providers/youdao.png"),
        Provider::DeepL => include_bytes!("../assets/providers/deepl.png"),
        Provider::Offline => include_bytes!("../assets/providers/local.png"),
        Provider::MyMemory => include_bytes!("../assets/providers/mymemory.png"),
    };
    Image::new()
        .source_data(EncodedImage::from_static(data))
        .width(18.0)
        .height(18.0)
        .stretch(windows_reactor::Stretch::Uniform)
}
fn provider_configured(settings: &Settings, provider: Provider) -> bool {
    crate::routing::has_credentials(settings, provider)
}
fn field(label: &str, control: impl Into<View>) -> View {
    StackPanel::new()
        .spacing(5.0)
        .children((text(label, 13.0), control.into()))
}
fn icon_button(path: &str, name: &str, message: Message, cx: &ViewContext<Translator>) -> View {
    Button::new()
        .style(ButtonStyle::Subtle)
        .width(32.0)
        .height(32.0)
        .min_width(0.0)
        .min_height(32.0)
        .padding(6.0)
        .horizontal_content_alignment(HorizontalAlignment::Center)
        .vertical_content_alignment(Center)
        .automation_name(name)
        .on_click(cx.message(message))
        .content(
            Viewbox::new()
                .width(16.0)
                .height(16.0)
                .stretch(windows_reactor::Stretch::Uniform)
                .slot(ViewboxSlot::Child, icon(path)),
        )
        .tooltip(name)
}
fn mini_icon_button(
    path: &str,
    name: &str,
    opacity: f64,
    message: Message,
    cx: &ViewContext<Translator>,
) -> View {
    Button::new()
        .style(ButtonStyle::Subtle)
        .width(28.0)
        .height(28.0)
        .min_width(0.0)
        .min_height(28.0)
        .padding(0.0)
        .vertical_alignment(Center)
        .horizontal_content_alignment(HorizontalAlignment::Center)
        .vertical_content_alignment(Center)
        .automation_name(name)
        .on_click(cx.message(message))
        .content(
            Viewbox::new()
                .width(13.0)
                .height(13.0)
                .opacity(opacity)
                .stretch(windows_reactor::Stretch::Uniform)
                .slot(ViewboxSlot::Child, icon(path)),
        )
        .tooltip(name)
}
fn model_action_content(glyph: &str, label: &str) -> View {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(Center)
        .children((
            Viewbox::new()
                .width(16.0)
                .height(16.0)
                .stretch(windows_reactor::Stretch::Uniform)
                .vertical_alignment(Center)
                .slot(ViewboxSlot::Child, icon(glyph)),
            text(label, 14.0).vertical_alignment(Center),
        ))
        .into()
}
fn swap_button(cx: &ViewContext<Translator>, dark: bool) -> View {
    let foreground = if dark {
        Color::rgb(255, 255, 255)
    } else {
        Color::rgb(0, 0, 0)
    };
    Button::new()
        .style(ButtonStyle::Subtle)
        .width(32.0)
        .height(32.0)
        .min_width(0.0)
        .min_height(32.0)
        .padding(5.0)
        .resource_overrides(
            [
                "TextFillColorPrimaryBrush",
                "TextFillColorSecondaryBrush",
                "ButtonForeground",
                "ButtonForegroundPointerOver",
                "ButtonForegroundPressed",
            ]
            .into_iter()
            .fold(ResourceOverrides::new(), |resources, key| {
                resources.set(key, ResourceValue::Brush(foreground))
            }),
        )
        .horizontal_content_alignment(HorizontalAlignment::Center)
        .vertical_content_alignment(Center)
        .automation_name("交换语言")
        .on_click(cx.message(Message::Swap))
        .content(
            Viewbox::new()
                .width(16.0)
                .height(16.0)
                .stretch(windows_reactor::Stretch::Uniform)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(Center)
                .slot(
                    ViewboxSlot::Child,
                    Border::new().width(24.0).height(24.0).content(
                        PathIcon::new()
                            .data(include_str!("../assets/icons/arrow-swap.path"))
                            .width(24.0)
                            .height(24.0)
                            .opacity(1.0),
                    ),
                ),
        )
        .tooltip("交换语言")
}
fn theme(settings: &Settings) -> WindowTheme {
    match settings.theme {
        1 => WindowTheme::Light,
        2 => WindowTheme::Dark,
        _ => WindowTheme::System,
    }
}
impl Translator {
    fn capture_selection(
        &mut self,
        cx: &ComponentContext<Self>,
        request: crate::selection::CaptureRequest,
        in_place: bool,
    ) {
        self.cancel_selection();
        let revision = self.selection_revision;
        self.selection_task = Some(cx.spawn_background(move |cancel| {
            Message::SelectionCaptured(
                revision,
                request.source,
                request.capture(&|| cancel.is_cancelled()),
                in_place,
            )
        }));
    }

    fn resume_translation(&mut self, cx: &ComponentContext<Self>) {
        if self.text.trim().is_empty() {
            return;
        }
        if self
            .output
            .as_ref()
            .is_none_or(|t| t.source != self.source_text().trim())
        {
            self.schedule(cx);
        } else {
            self.load_phonetics(cx);
            if self.details_open || detail_panel::missing_senses(self.entry.as_ref()) {
                self.load_word_details(cx);
            }
        }
    }

    fn cancel_selection(&mut self) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        if let Some(task) = self.selection_task.take() {
            task.cancel();
        }
    }

    fn cancel_speech(&mut self) {
        self.speech_revision = self.speech_revision.wrapping_add(1);
        if let Some(task) = self.speech_task.take() {
            task.cancel();
        }
        self.speech_error = None;
        crate::speech::stop();
    }

    /// The input as translation sees it. The text box reports Enter as a bare
    /// carriage return, which services and the paragraph splitter do not treat
    /// as a line break.
    fn source_text(&self) -> std::borrow::Cow<'_, str> {
        input_layout::unix_newlines(&self.text)
    }

    fn set_text(&mut self, text: String) {
        self.manual_provider = false;
        self.direction = self
            .settings
            .direction_for_input(&text, Some(self.direction));
        self.text = text;
        self.input_revision += 1;
        self.update_input_size();
    }

    /// Geometry follows every edit, independently of translation debounce.
    /// The native Viewbox also scales during composition without reformatting
    /// RichEdit's internal font or waiting for a window animation frame.
    fn update_input_size(&mut self) {
        if self.settings_window {
            return;
        }
        self.input_compact = input_layout::wants_compact(&self.text, &input_wrapped_lines);
        self.input_height =
            input_layout::height(&self.text, self.input_compact, &input_wrapped_lines);
    }

    fn input_height(&self) -> f64 {
        self.input_height
    }

    fn pronunciation_text(&self) -> Option<&str> {
        let translation = self.output.as_ref()?;
        if translation.from == "en" {
            Some(translation.source.trim())
        } else if translation.to == "en" {
            Some(translation.target.trim())
        } else {
            None
        }
    }

    fn load_phonetics(&mut self, cx: &ComponentContext<Self>) {
        self.check_voices(cx);
        let word = self
            .pronunciation_text()
            .filter(|text| crate::speech::supports_word_phonetics(text))
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if word != self.phonetics_word {
            if let Some(task) = self.phonetics_task.take() {
                task.cancel();
            }
            self.phonetics_word = word.clone();
            self.phonetics = None;
            self.local_phonetic.clear();
        }
        if word.is_empty()
            || self.phonetics_task.is_some()
            || self
                .phonetics
                .as_ref()
                .is_some_and(|value| !value.british.is_empty() && !value.american.is_empty())
        {
            return;
        }
        let revision = self.revision;
        self.phonetics_task = Some(cx.spawn_background(move |cancel| {
            // The English result of a Chinese lookup needs its own local IPA;
            // the translation entry contains Chinese headwords in that case.
            let local = if cancel.is_cancelled() {
                String::new()
            } else {
                crate::dictionary::lookup(&word)
                    .map(|entry| entry.phonetic)
                    .unwrap_or_default()
            };
            Message::LocalPhoneticReady(revision, word, local)
        }));
    }

    fn pronunciation_controls(&self, cx: &ViewContext<Self>) -> View {
        let Some(pronunciation) = self.pronunciation_text() else {
            return View::empty();
        };
        if !crate::speech::supports_word_phonetics(pronunciation) {
            let Some(accent) = self.audio_checks.reading_voice() else {
                return View::empty();
            };
            return Button::new()
                .style(ButtonStyle::Subtle)
                .width(32.0)
                .height(32.0)
                .min_width(0.0)
                .min_height(32.0)
                .padding(0.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .vertical_alignment(Center)
                .horizontal_content_alignment(HorizontalAlignment::Center)
                .vertical_content_alignment(Center)
                .automation_name("朗读")
                .on_click(cx.message(Message::Pronounce(accent)))
                .content(speaker_icon())
                .tooltip("朗读")
                .into();
        }
        let phonetics = self
            .phonetics
            .as_ref()
            .filter(|_| self.phonetics_word.eq_ignore_ascii_case(pronunciation));
        let common_phonetic = self.common_ipa(pronunciation, phonetics);
        let accents = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(Center)
            .spacing(8.0)
            .keyed_children(
                [
                    (crate::speech::Accent::British, "英", "英式发音"),
                    (crate::speech::Accent::American, "美", "美式发音"),
                ]
                .into_iter()
                .enumerate()
                .filter_map(|(index, (accent, label, name))| {
                    let phonetic = phonetics.map_or("", |value| match accent {
                        crate::speech::Accent::British => value.british.as_str(),
                        crate::speech::Accent::American => value.american.as_str(),
                    });
                    let phonetic = phonetic.trim().trim_matches('/');
                    let playable = self.audio_checks.has_voice(accent);
                    if !playable && phonetic.is_empty() {
                        return None;
                    }
                    let phonetic = if phonetic.is_empty() {
                        String::new()
                    } else {
                        format!("/{phonetic}/")
                    };
                    Some((
                        index,
                        Grid::new()
                            .columns(vec![
                                Auto;
                                1 + usize::from(!phonetic.is_empty())
                                    + usize::from(playable)
                            ])
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .vertical_alignment(Center)
                            .column_spacing(4.0)
                            .children((
                                text(label, 14.0)
                                    .opacity(0.65)
                                    .is_hit_test_visible(false)
                                    .vertical_alignment(Center),
                                if phonetic.is_empty() {
                                    View::empty()
                                } else {
                                    text(&phonetic, 14.0)
                                        .max_width(88.0)
                                        .text_wrapping(TextWrapping::NoWrap)
                                        .text_trimming(TextTrimming::CharacterEllipsis)
                                        .opacity(0.65)
                                        .is_hit_test_visible(false)
                                        .vertical_alignment(Center)
                                        .grid_column(1)
                                        .tooltip(&phonetic)
                                },
                                if playable {
                                    Button::new()
                                        .style(ButtonStyle::Subtle)
                                        .width(28.0)
                                        .height(28.0)
                                        .min_width(0.0)
                                        .min_height(28.0)
                                        .padding(0.0)
                                        .vertical_alignment(Center)
                                        .horizontal_content_alignment(HorizontalAlignment::Center)
                                        .vertical_content_alignment(Center)
                                        .automation_name(name)
                                        .on_click(cx.message(Message::Pronounce(accent)))
                                        .grid_column(if phonetic.is_empty() { 1 } else { 2 })
                                        .content(speaker_icon())
                                        .tooltip(format!("{name} {phonetic}"))
                                } else {
                                    View::empty()
                                },
                            )),
                    ))
                }),
            );
        Grid::new()
            .columns([Auto, Auto])
            .horizontal_alignment(HorizontalAlignment::Left)
            .children((
                if let Some(phonetic) = common_phonetic {
                    text(format!("/{phonetic}/"), 14.0)
                        .max_width(88.0)
                        .text_wrapping(TextWrapping::NoWrap)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .opacity(0.65)
                        .is_hit_test_visible(false)
                        .vertical_alignment(Center)
                        .margin(Thickness::new(0.0, 0.0, 8.0, 0.0))
                        .automation_name("词典音标，未区分口音")
                        .tooltip(format!("词典音标 /{phonetic}/（未区分口音）"))
                        .into()
                } else {
                    View::empty()
                },
                at(accents, 0, 1),
            ))
    }

    fn invalidate(&mut self) {
        self.audio_checks.cancel();
        self.ai_preview = None;
        self.copied_revision = None;
        if let Some(task) = self.copy_task.take() {
            task.cancel();
        }
        if let Some(task) = self.word_details_task.take() {
            task.cancel();
        }
        self.pending_chinese_entry = None;
        if let Some(task) = self.definitions_task.take() {
            task.cancel();
        }
        self.revision += 1;
        self.busy = false;
        // Hiding cancels work without discarding the displayed word's IPA.
        // A different pronunciation word is reset by load_phonetics instead.
        if let Some(task) = self.phonetics_task.take() {
            task.cancel();
        }
        if let Some(task) = self.task.take() {
            task.cancel();
        }
    }
    fn save(&mut self) {
        match storage::save_settings(&self.settings) {
            Ok(()) => {
                self.settings_load_warning = None;
                self.status = "已保存".into();
                self.error = false;
                if let Some(parent) = &self.parent {
                    let _ = parent.send(Message::Reload);
                }
            }
            Err(e) => {
                self.status = format!("保存失败：{e}");
                self.error = true;
            }
        }
    }
    fn schedule(&mut self, cx: &ComponentContext<Self>) {
        self.invalidate();
        if self.settings_window {
            return;
        }
        let revision = self.revision;
        self.task = Some(cx.spawn_background(move |cancel| {
            for _ in 0..7 {
                if cancel.is_cancelled() {
                    return Message::Warmed;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Message::Debounced(revision)
        }));
    }
    fn apply_language_settings(&mut self, settings: &Settings) -> bool {
        if settings.auto_pair == self.settings.auto_pair
            && settings.from_index == self.settings.from_index
            && settings.to_index == self.settings.to_index
        {
            return false;
        }
        let direction = settings.resolve_direction(&self.text);
        let changed = direction != self.direction;
        self.direction = direction;
        changed
    }

    fn select_direction(&mut self, cx: &ComponentContext<Self>) {
        self.direction = self.settings.selected_direction(&self.text);
        self.save();
        self.schedule(cx);
    }
    fn translate(&mut self, cx: &ComponentContext<Self>) {
        if native::is_composing() {
            self.schedule(cx);
            return;
        }
        self.translate_committed_text(cx);
    }
    fn translate_committed_text(&mut self, cx: &ComponentContext<Self>) {
        if self.busy || self.text.trim().is_empty() {
            return;
        }
        self.invalidate();
        self.busy = true;
        self.pending_provider = Some(
            if self.text.chars().count() > api::ONLINE_TEXT_LIMIT
                && !self.force_online_for_long_text
            {
                Provider::Offline
            } else {
                self.settings.provider
            },
        );
        let revision = self.revision;
        let text = self.source_text().into_owned();
        let settings = self.settings.clone();
        let force_online_for_long_text = self.force_online_for_long_text;
        let manual_provider = self.manual_provider;
        self.ai_updates = Default::default();
        let updates = self.ai_updates.clone();
        let direction = self.direction;
        let (from, to) = (direction.from(), direction.to());
        if from == "zh" && to == "en" {
            let query = text.clone();
            let online = settings.provider != Provider::Offline;
            self.definitions_task = Some(cx.spawn_background(move |cancel| {
                Message::ChineseDefinitionsReady(
                    revision,
                    crate::chinese_dictionary::lookup(&query, online, &|| cancel.is_cancelled()),
                )
            }));
        }
        self.task = Some(cx.spawn_background(move |cancel| {
            let entry = if from == "en" && to == "zh" {
                crate::dictionary::lookup(&text)
            } else if from == "zh" && to == "en" {
                crate::dictionary::lookup_chinese(&text)
            } else {
                None
            };
            let options = api::RequestOptions {
                force_online_for_long_text,
                manual_provider,
                dictionary_hit: entry.is_some(),
            };
            let result = api::translate_streaming(
                text,
                direction,
                settings,
                options,
                &|| cancel.is_cancelled(),
                &|progress| {
                    if !cancel.is_cancelled() {
                        *updates.lock().unwrap() = Some(progress);
                    }
                },
            );
            Message::Finished(revision, result, entry)
        }));
    }
    fn card(&self, content: impl Into<View>) -> View {
        Border::new()
            .background(ThemeBrush::CardBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(1.0)
            .corner_radius(8.0)
            .padding(14.0)
            .content(content)
    }
    fn watch_model_download(&mut self, cx: &ComponentContext<Self>) {
        if let Some(watch) = self.model_download_watch.take() {
            watch.cancel();
        }
        let previous = self.model_download_status.clone();
        self.model_download_watch = Some(cx.spawn_background(move |cancel| {
            while !cancel.is_cancelled() {
                let next = crate::model_download::status();
                if next != previous || !next.phase.is_busy() {
                    return Message::ModelsStatus(next);
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Message::Warmed
        }));
    }
    fn offline_models_controls(&self, cx: &ViewContext<Self>) -> View {
        use crate::model_download::Phase;
        let status = &self.model_download_status;
        let downloading = status.phase == Phase::Downloading;
        let pausing = status.phase == Phase::Pausing;
        let paused = status.phase == Phase::Paused;
        let cancelling = status.phase == Phase::Cancelling;
        let removing = status.phase == Phase::Removing;
        let ready = !status.phase.is_busy()
            && !matches!(status.phase, Phase::Paused | Phase::CancellationFailed)
            && crate::model_download::ready_at(&offline::models_dir());
        let progress = format!(
            "{:.1} / {:.1} MiB",
            status.downloaded as f64 / 1048576.0,
            status.total as f64 / 1048576.0
        );
        let description = match status.phase {
            Phase::Removing => "正在卸载模型…".to_owned(),
            Phase::Pausing => format!("正在暂停 · {progress}"),
            Phase::Paused => format!("已暂停 · {progress}"),
            Phase::Cancelling => "正在取消下载…".to_owned(),
            Phase::Downloading => format!("正在下载 · {progress}"),
            _ if ready => "已就绪".to_owned(),
            _ => format!(
                "下载约 {:.0} MiB",
                crate::model_download::total_bytes() as f64 / 1048576.0
            ),
        };
        let uninstall = ready || removing || status.phase == Phase::RemovalFailed;
        let (key, glyph, label, message, enabled) = if uninstall {
            (
                0,
                "\u{E74D}",
                "卸载模型",
                Message::UninstallModels,
                !removing,
            )
        } else if downloading || pausing {
            (1, "\u{E769}", "暂停", Message::PauseModelDownload, !pausing)
        } else if paused {
            (2, "\u{E768}", "继续", Message::DownloadModels, true)
        } else {
            (
                3,
                "\u{E896}",
                "下载模型",
                Message::DownloadModels,
                !cancelling,
            )
        };
        let accent = uninstall || !(downloading || pausing || paused);
        let primary = Button::new()
            .style(if accent {
                ButtonStyle::Accent
            } else {
                ButtonStyle::Default
            })
            .min_width(0.0)
            .vertical_alignment(Center)
            .is_enabled(enabled)
            .automation_name(label)
            .on_click(cx.message(message));
        let primary = if accent {
            let colors = if uninstall {
                [(196, 43, 28), (178, 37, 23), (157, 33, 20)]
            } else {
                [(0, 95, 184), (0, 84, 163), (0, 73, 143)]
            };
            primary.resource_overrides(
                [
                    ("AccentButtonBackground", colors[0]),
                    ("AccentButtonBackgroundPointerOver", colors[1]),
                    ("AccentButtonBackgroundPressed", colors[2]),
                    ("AccentButtonForeground", (255, 255, 255)),
                    ("AccentButtonForegroundPointerOver", (255, 255, 255)),
                    ("AccentButtonForegroundPressed", (255, 255, 255)),
                ]
                .into_iter()
                .fold(ResourceOverrides::new(), |resources, (name, (r, g, b))| {
                    resources.set(name, ResourceValue::Brush(Color::rgb(r, g, b)))
                }),
            )
        } else {
            primary
        };
        // Different keys prevent WinUI templates from retaining the previous action's brushes.
        let mut actions: Vec<(u32, View)> =
            vec![(key, primary.content(model_action_content(glyph, label)))];
        if downloading
            || pausing
            || paused
            || cancelling
            || status.phase == Phase::CancellationFailed
            || (status.phase == Phase::Failed && status.downloaded > 0)
        {
            actions.push((
                4,
                Button::new()
                    .min_width(0.0)
                    .vertical_alignment(Center)
                    .is_enabled(!cancelling)
                    .automation_name("取消下载")
                    .on_click(cx.message(Message::CancelModelDownload))
                    .content(model_action_content("\u{E711}", "取消下载")),
            ));
        }
        StackPanel::new()
            .spacing(8.0)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .children((
                        text("中文 ⇄ 英语", 14.0).vertical_alignment(Center),
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .keyed_children(actions),
                    )),
                muted(description),
                if downloading || pausing || paused {
                    ProgressBar::new()
                        .minimum(0.0)
                        .maximum(status.total.max(1) as f64)
                        .value(status.downloaded.min(status.total) as f64)
                        .is_indeterminate(false)
                        .height(4.0)
                        .automation_name("模型下载进度")
                        .into()
                } else {
                    View::empty()
                },
                if matches!(
                    status.phase,
                    Phase::Failed | Phase::RemovalFailed | Phase::CancellationFailed
                ) {
                    muted(status.error.as_deref().unwrap_or("模型操作失败，请重试")).into()
                } else {
                    View::empty()
                },
            ))
            .into()
    }
    fn provider_choices(&self, selected: Provider, compact: bool, cx: &ViewContext<Self>) -> View {
        NavigationView::new()
            .width(if compact { 224.0 } else { 420.0 })
            .height(if compact { 188.0 } else { 144.0 })
            .min_width(0.0)
            .min_height(0.0)
            .horizontal_alignment(HorizontalAlignment::Left)
            .pane_display_mode(NavigationViewPaneDisplayMode::Left)
            .open_pane_length(if compact { 224.0 } else { 420.0 })
            .menu_columns(if compact { 1 } else { 3 })
            .is_pane_open(true)
            .is_pane_toggle_button_visible(false)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_settings_visible(false)
            .always_show_header(false)
            .on_selected_tag_changed(cx.callback(|tag: Option<String>| {
                Message::Provider(tag.and_then(|value| value.parse::<usize>().ok()))
            }))
            .slots([SlotView::collection(
                NavigationViewSlot::MenuItems,
                Provider::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, provider)| {
                        let configured = provider_configured(&self.settings, provider);
                        let selectable = !compact || configured;
                        let missing_status = if self.settings_load_warning.is_some() {
                            "读取失败"
                        } else {
                            "未配置"
                        };
                        let label = if compact && !configured {
                            format!("{} · {missing_status}", provider.name())
                        } else {
                            provider.name().to_owned()
                        };
                        let status = match provider {
                            Provider::Offline => match crate::model_download::status().phase {
                                crate::model_download::Phase::Downloading => "下载中",
                                crate::model_download::Phase::Pausing => "正在暂停",
                                crate::model_download::Phase::Paused => "已暂停",
                                crate::model_download::Phase::Cancelling => "正在取消",
                                crate::model_download::Phase::Removing => "正在卸载",
                                _ if self.offline_ready => "已就绪",
                                _ => "未下载",
                            },
                            Provider::MyMemory => "免密钥试用",
                            _ if configured => "已配置",
                            _ => missing_status,
                        };
                        let content = if compact {
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(8.0)
                                .children((
                                    provider_icon(provider).vertical_alignment(Center),
                                    text(label.clone(), 14.0)
                                        .text_wrapping(TextWrapping::NoWrap)
                                        .vertical_alignment(Center),
                                ))
                        } else {
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(8.0)
                                .children((
                                    provider_icon(provider).vertical_alignment(Center),
                                    StackPanel::new()
                                        .spacing(2.0)
                                        .vertical_alignment(Center)
                                        .children((
                                            text(provider.name(), 13.0)
                                                .text_wrapping(TextWrapping::NoWrap),
                                            text(status, 11.0)
                                                .opacity(0.6)
                                                .text_wrapping(TextWrapping::NoWrap),
                                        )),
                                ))
                        };
                        let item = NavigationViewItem::new()
                            .tag(index.to_string())
                            .is_selected(provider == selected)
                            .selects_on_invoked(selectable)
                            .opacity(if selectable { 1.0 } else { 0.45 })
                            .automation_name(if compact {
                                label
                            } else {
                                format!("{}，{status}", provider.name())
                            });
                        let item = if compact {
                            item.height(36.0).min_height(36.0).margin(0.0)
                        } else {
                            item
                        };
                        (index, item.slot(NavigationViewItemSlot::Content, content))
                    }),
            )])
    }
    fn close_provider_picker(&mut self) {
        let _ = self.provider_button.request_hide_flyout();
        self.provider_picker_open = false;
        self.provider_picker_selected = None;
        self.provider_picker_revision = self.provider_picker_revision.wrapping_add(1);
        if !self.settings_window && native::popup_is_foreground() {
            let _ = self.input.request_focus();
        }
    }
    fn open_settings_tab(&mut self, tab: &str, cx: &ComponentContext<Self>) {
        if self.settings_open && native::activate_settings() {
            return;
        }
        self.settings_open = cx.open_window(View::component::<Self>(WindowInput {
            settings_window: true,
            tab: tab.into(),
            parent: Some(cx.sender()),
            initial_configuration: None,
        }));
    }
    fn repair_caret(&self, cx: &ComponentContext<Self>, attempt: u8) {
        let dark = self.settings.theme == 2
            || (self.settings.theme == 0 && self.color_scheme == ColorScheme::Dark);
        let sender = cx.sender();
        let _ = self
            .input
            .request_caret_color_result(caret_color(dark), move |result| {
                if matches!(result, Ok(false)) && attempt < 5 {
                    let _ = sender.send(Message::RetryCaret(attempt + 1));
                }
            });
    }
    fn focus_popup_input(&self, cx: &ComponentContext<Self>, revision: u64, attempt: u8) {
        if !native::popup_show_animation_is_current(revision)
            || !native::prepare_popup_input_focus()
        {
            return;
        }
        let sender = cx.sender();
        let accepted = self.input.request_focus_result(move |result| {
            if let Err(error) = &result {
                storage::diagnostic(serde_json::json!({
                    "event":"popup_input_focus_error", "attempt":attempt,
                    "error":format!("{error:?}"),
                }));
            }
            let _ = sender.send(Message::InputFocusResult(
                revision,
                attempt,
                matches!(result, Ok(true)),
            ));
        });
        if !accepted {
            let _ = cx
                .sender()
                .send(Message::InputFocusResult(revision, attempt, false));
        }
    }
    fn reveal_popup(&mut self, revision: u64) {
        if !native::popup_show_animation_is_current(revision)
            || self.popup_animation_revision == Some(revision)
        {
            return;
        }
        self.popup_animation_revision = Some(revision);
        let distance = native::popup_slide_distance();
        let duration = native::popup_slide_duration_ms(native::POPUP_SHOW_BASE_MS, distance);
        let _ = self
            .popup_surface
            .request_slide_y(distance, 0.0, 0.0, 1.0, duration, |result| {
                storage::diagnostic(serde_json::json!({
                    "event":"popup_show_animation",
                    "completed":matches!(result, Ok(true)),
                    "cancelled":matches!(result, Ok(false)),
                }));
            });
    }
    fn popup(&self, cx: &mut ViewContext<Self>) -> View {
        cx.on_color_scheme(cx.callback(Message::ColorScheme));
        let dark = self.settings.theme == 2
            || (self.settings.theme == 0 && self.color_scheme == ColorScheme::Dark);
        let placeholder = if dark {
            Color::argb(100, 255, 255, 255)
        } else {
            Color::argb(90, 0, 0, 0)
        };
        let preview = match self.ai_preview.as_ref() {
            Some(crate::ai::Progress::Thinking) => Some("正在思考…"),
            Some(crate::ai::Progress::Writing(text)) => Some(text.as_str()),
            _ => None,
        };
        let expanded = preview.is_some() || self.output.is_some();
        let dictionary_senses = self
            .output
            .as_ref()
            .and_then(|translation| {
                self.entry
                    .as_ref()
                    .map(|entry| display_senses(entry, &translation.target))
            })
            .unwrap_or_default();
        let detail_word = self
            .output
            .as_ref()
            .and_then(|t| crate::word_details::direction(t, self.entry.is_some()));
        let has_details = !dictionary_senses.is_empty()
            || self.word_details.has_sections()
            || (detail_word.is_some() && !self.word_details_complete);
        let details_open = self.details_open && has_details;
        let details_reveal = if !has_details {
            0.0
        } else {
            self.popup_details_reveal.clamp(0.0, 1.0)
        };
        let details_mounted = details_open || details_reveal > 0.0;
        let is_word = self.output.as_ref().is_some_and(|translation| {
            !translation.source.trim().is_empty()
                && translation
                    .source
                    .trim()
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '\'')
        });
        let dictionary_result = self.entry.is_some() || is_word || detail_word.is_some();
        // Geometry and the native editor share the current input text.
        let compact_input = self.input_compact;
        let input_height = self.input_height();
        let fixed_height = 107.0 + input_height;
        let available_result = (480.0 - fixed_height).max(80.0);
        let full_max_popup = native::popup_max_height().max(480.0);
        let full_available_result = (full_max_popup - fixed_height).max(80.0);
        let default_prose_result = (available_result * 1.5).min(full_available_result);
        let prose_limit = if self.prose_expanded {
            full_available_result
        } else {
            default_prose_result
        };
        let displayed_text = preview.or_else(|| self.output.as_ref().map(|t| t.target.as_str()));
        let streaming_word = preview.is_some()
            && !compact_input
            && crate::routing::is_word(self.source_text().trim());
        let result_font = if compact_input
            || (preview.is_some() && !streaming_word)
            || (preview.is_none()
                && displayed_text.is_some_and(|target| {
                    input_layout::wants_compact(target, &|value, font| {
                        wrapped_text_lines(value, font, POPUP_CONTENT_WIDTH - 30.0)
                    })
                })) {
            15.0
        } else {
            23.0
        };
        let result_line_height = if result_font == 15.0 { 21.0 } else { 32.0 };
        let pronunciation = self.pronunciation_text();
        let pronunciation_width =
            pronunciation.map_or(0.0, |value| self.pronunciation_width(value));
        let pronunciation = pronunciation.filter(|_| pronunciation_width > 0.0);
        let actions_width = if has_details { 82.0 } else { 60.0 };
        let summary_width = POPUP_CONTENT_WIDTH - 28.0 - 10.0 - actions_width;
        let target_metrics = self
            .output
            .as_ref()
            .filter(|_| dictionary_result)
            .map(|output| {
                measure_text(&output.target, result_font).unwrap_or(TextMetrics {
                    width: output
                        .target
                        .chars()
                        .map(|c| {
                            if c >= '\u{1100}' {
                                result_font
                            } else {
                                result_font * 0.6
                            }
                        })
                        .sum(),
                    height: result_line_height,
                    baseline: result_font,
                })
            });
        let inline_pronunciation = dictionary_result
            && pronunciation.is_some()
            && self
                .output
                .as_ref()
                .is_some_and(|output| !output.target.contains('\n'))
            && target_metrics.is_some_and(|metrics| {
                metrics.width.ceil() + 12.0 + pronunciation_width <= summary_width
            });
        let stacked_pronunciation =
            dictionary_result && pronunciation.is_some() && !inline_pronunciation;
        let summary_target_width = if inline_pronunciation {
            summary_width - pronunciation_width - 12.0
        } else {
            summary_width
        };
        thread_local! {
            static SPEECH_METRICS: std::cell::Cell<Option<Option<TextMetrics>>> =
                const { std::cell::Cell::new(None) };
        }
        let speech_metrics = SPEECH_METRICS.with(|cell| {
            if let Some(cached) = cell.get() {
                cached
            } else {
                let measured = measure_text("Ag", 14.0);
                cell.set(Some(measured));
                measured
            }
        });
        let speech_baseline = speech_metrics.map_or(20.0, |metrics| {
            metrics.baseline + (28.0 - metrics.height).max(0.0) / 2.0
        });
        let baseline_offset = if inline_pronunciation {
            target_metrics.map_or(0.0, |metrics| metrics.baseline - speech_baseline)
        } else {
            0.0
        };
        let target_top = (-baseline_offset).max(0.0);
        let speech_top = baseline_offset.max(0.0);
        let pronunciation_height: f64 = if stacked_pronunciation {
            34.0
        } else if pronunciation.is_some() && !dictionary_result {
            40.0
        } else {
            0.0
        };
        let result_notice = self.output.as_ref().and_then(|translation| {
            if translation.note.contains("后续内容未翻译") {
                Some("在线仅翻译前 5000 字符，后续内容未翻译")
            } else if translation.note.contains("在线不可用，已使用本地翻译全文") {
                Some("在线不可用，已使用本地翻译全文")
            } else if translation.note.contains("长文本已自动使用本地翻译") {
                Some("长文本已自动使用本地翻译")
            } else {
                None
            }
        });
        let notice_height = result_notice.map_or(0.0, |notice| {
            visual_lines(notice, 12.0, POPUP_CONTENT_WIDTH - 32.0) as f64 * 18.0 + 6.0
        });
        let metadata = self
            .entry
            .as_ref()
            .map(dictionary_metadata)
            .filter(|value| !value.is_empty());
        let mut target_max_height = available_result;
        let mut details_height = 0.0;
        let mut details_viewport_height = 0.0;
        let mut prose_overflows = false;
        let prose_action_height = if preview.is_none() && !dictionary_result {
            pronunciation_height.max(34.0)
        } else {
            pronunciation_height
        };
        let (result_height, content_result_height) = if let Some(draft) = preview {
            let trimmed = draft.trim_end_matches(['\r', '\n']);
            let text_height = if trimmed.is_empty() {
                result_line_height
            } else {
                visual_lines(trimmed, result_font, POPUP_CONTENT_WIDTH - 40.0) as f64
                    * result_line_height
            };
            let base = 30.0 + pronunciation_height + text_height;
            prose_overflows = base > default_prose_result + 1.0;
            let streaming_action_height = if self.prose_expanded || prose_overflows {
                pronunciation_height.max(34.0)
            } else {
                pronunciation_height
            };
            let natural = 30.0 + streaming_action_height + text_height;
            // Quantize streaming card growth to avoid per-token HWND resizes and
            // Mica backdrop surface reallocations while AI output is arriving.
            let step = 64.0;
            let h = (natural.max(116.0) / step).ceil() * step;
            let h = h.min(prose_limit);
            (h, h)
        } else if let Some(translation) = &self.output {
            if dictionary_result {
                let metadata_height = metadata.as_ref().map_or(0.0, |value| {
                    visual_lines(value, 12.0, POPUP_CONTENT_WIDTH - 56.0) as f64 * 18.0 + 6.0
                });
                let header_fixed = 30.0 + metadata_height + pronunciation_height;
                let estimated_target =
                    (visual_lines(&translation.target, result_font, summary_target_width) as f64
                        * result_line_height)
                        .max(if inline_pronunciation {
                            (28.0 + speech_top).max(
                                target_metrics.map_or(result_line_height, |metrics| metrics.height)
                                    + target_top,
                            )
                        } else {
                            28.0
                        });
                // The header keeps one layout throughout expansion. Only its
                // enclosing viewport reveals/crops the already arranged content.
                let detail_reserve = if !has_details { 0.0 } else { 72.0 };
                target_max_height = estimated_target.min(
                    (available_result - header_fixed - detail_reserve).max(result_line_height),
                );
                let header_height = header_fixed + target_max_height;
                let meanings_height = dictionary_senses
                    .iter()
                    .map(|sense| {
                        visual_lines(&sense.definition, 15.0, POPUP_CONTENT_WIDTH - 118.0) as f64
                            * 21.0
                    })
                    .sum::<f64>()
                    + dictionary_senses.len().saturating_sub(1) as f64 * 12.0;
                let extra_height = self.word_details_height(dictionary_senses.is_empty());
                details_height = (meanings_height + extra_height + 28.0)
                    .min((available_result - header_height).max(28.0));
                details_viewport_height = (details_height - 28.0).max(0.0);
                let target_height = header_height + if details_open { details_height } else { 0.0 };
                let content_height =
                    header_height + if details_mounted { details_height } else { 0.0 };
                (target_height, content_height)
            } else {
                let natural = 30.0
                    + notice_height
                    + prose_action_height
                    + wrapped_text_height(
                        &translation.target,
                        result_font,
                        POPUP_CONTENT_WIDTH - 40.0,
                        result_line_height,
                    );
                prose_overflows = natural > default_prose_result + 1.0;
                let height = natural.min(prose_limit);
                (height, height)
            }
        } else if self.error {
            let retry_reserve = if self.text.trim().is_empty() {
                44.0
            } else {
                110.0
            };
            let height = (30.0
                + (visual_lines(&self.status, 13.0, POPUP_CONTENT_WIDTH - retry_reserve).min(4)
                    as f64
                    * 19.0)
                    .max(28.0))
            .min(available_result);
            (height, height)
        } else {
            (0.0, 0.0)
        };
        let natural_height = if expanded || self.error {
            (fixed_height + result_height).clamp(172.0, full_max_popup)
        } else {
            fixed_height.max(172.0).min(full_max_popup)
        };
        let height = natural_height;
        let can_expand_prose = !dictionary_result && (self.prose_expanded || prose_overflows);
        let transition_key = u64::from(details_open)
            | if self.prose_expanded {
                PROSE_EXPANDED_KEY
            } else {
                0
            }
            | (u64::from(expanded) << 2)
            | (u64::from(self.error) << 3)
            | if compact_input { INPUT_COMPACT_KEY } else { 0 }
            | if result_font == input_layout::COMPACT_FONT {
                RESULT_COMPACT_KEY
            } else {
                0
            }
            | (((input_height * 64.0).round() as u64) << 8);
        // Native text scaling runs before text is drawn, independently of the
        // card's animated viewport. Results also use the current content size.
        let displayed_result_font = result_font;
        let editor_height = input_height;
        let frame_height = self
            .popup_frame
            .map_or(107.0 + input_layout::MIN_HEIGHT, |frame| frame.height);
        let input_viewport_height = if let Some(frame) = self.popup_frame
            && frame.transition_key == transition_key
        {
            self.popup_input_from + (input_height - self.popup_input_from) * frame.progress
        } else {
            self.popup_committed_input_height.get()
        }
        .min((frame_height - 107.0).max(0.0));
        let result_visible = expanded || self.error;
        let frame_result_height = (frame_height - 107.0 - input_viewport_height).max(0.0);
        let active_result_from = if self
            .popup_frame
            .is_some_and(|frame| !frame.finished && frame.transition_key == transition_key)
        {
            self.popup_result_from
        } else {
            self.popup_committed_result_height.get()
        };
        let prose_card_height = if !result_visible {
            content_result_height
        } else if active_result_from >= 40.0 {
            let low = active_result_from.min(content_result_height);
            let high = active_result_from.max(content_result_height);
            frame_result_height.clamp(low, high)
        } else {
            content_result_height
        };
        let details_reveal_height = details_height * details_reveal;
        cx.window_title("WinTranslater");
        cx.window_visuals(
            WindowVisuals::new()
                .client_size(
                    POPUP_WIDTH + 2.0 * f64::from(native::POPUP_SHADOW_INSET),
                    107.0 + input_layout::MIN_HEIGHT + 2.0 * f64::from(native::POPUP_SHADOW_INSET),
                )
                .backdrop(WindowBackdrop::MicaCard {
                    inset: native::POPUP_SHADOW_INSET,
                })
                .theme(theme(&self.settings)),
        );
        let dismiss = cx.message(Message::Dismiss);
        let input_revision = self.input_revision;
        cx.use_effect(
            "popup-target",
            (transition_key, height.to_bits()),
            move || {
                native::configure_popup(POPUP_WIDTH, height, transition_key, true);
                native::escape_handler(move || {
                    let _ = dismiss.call(());
                });
                None
            },
        );
        cx.use_effect("popup-render-clock", (), move || match subscribe_rendering(
            native::popup_animation_frame,
        ) {
            Ok(clock) => {
                native::set_popup_render_clock(true);
                Some(Box::new(move || {
                    native::set_popup_render_clock(false);
                    drop(clock);
                }))
            }
            Err(_) => None,
        });
        // Publish the newest cumulative delta at most once per display frame.
        // Each request has its own slot, so late frames from a superseded stream cannot cross over.
        let updates = self.ai_updates.clone();
        let stream_revision = self.busy.then_some(self.revision);
        let sender = cx.sender();
        cx.use_effect("ai-stream", stream_revision, move || {
            let revision = stream_revision?;
            let clock = subscribe_rendering(move || {
                let update = updates.lock().unwrap().take();
                if let Some(progress) = update {
                    let _ = sender.send(Message::AiProgress(revision, progress));
                }
            })
            .ok()?;
            Some(Box::new(move || drop(clock)))
        });
        let frame = self.popup_frame;
        let reveal = self.popup_details_reveal;
        let committed_reveal = self.popup_committed_reveal.clone();
        let committed_input = self.popup_committed_input_height.clone();
        let committed_result = self.popup_committed_result_height.clone();
        let committed_result_height = if result_visible {
            frame_result_height
        } else {
            0.0
        };
        cx.use_effect(
            "popup-frame-commit",
            frame.map(|frame| frame.serial),
            move || {
                if let Some(frame) = frame
                    && native::popup_frame_is_current(frame)
                {
                    native::commit_popup_frame(frame);
                    committed_reveal.set(reveal);
                    committed_input.set(input_viewport_height);
                    committed_result.set(committed_result_height);
                }
                None
            },
        );
        cx.use_effect("popup-initial-show", (), move || {
            // The first WinUI Activate can inherit SW_HIDE from silent startup.
            // Use the same committed-frame show/activation path as later opens.
            native::show_popup();
            None
        });
        // WinUI can recreate the caret while text is edited, so its colour is
        // requested again after each edit, without a second update and render.
        let caret_input = self.input.clone();
        let caret_sender = cx.sender();
        cx.use_effect("input-caret", (dark, input_revision), move || {
            let _ = caret_input.request_caret_color_result(caret_color(dark), move |result| {
                if matches!(result, Ok(false)) {
                    let _ = caret_sender.send(Message::RetryCaret(1));
                }
            });
            None
        });
        let (from, to) = self.direction.indices();
        let languages = Grid::new()
            .height(32.0)
            .columns([Auto, Auto, Auto, Auto, Star(1.0), Auto])
            .column_spacing(6.0)
            .children((
                Border::new()
                    .width(28.0)
                    .height(32.0)
                    .vertical_alignment(Center)
                    .content(
                        Viewbox::new()
                            .width(18.0)
                            .height(18.0)
                            .opacity(0.85)
                            .stretch(windows_reactor::Stretch::Uniform)
                            .horizontal_alignment(HorizontalAlignment::Center)
                            .vertical_alignment(Center)
                            .slot(ViewboxSlot::Child, icon(TRANSLATE)),
                    ),
                ComboBox::new()
                    .items_source(LANGUAGES.iter().map(popup_language))
                    .selected_index(from)
                    .width(110.0)
                    .height(32.0)
                    .min_width(0.0)
                    .min_height(32.0)
                    .vertical_alignment(Center)
                    .automation_name("源语言")
                    .on_selection_changed(cx.callback(Message::Source))
                    .grid_column(1),
                at(swap_button(cx, dark), 0, 2),
                ComboBox::new()
                    .items_source(LANGUAGES.iter().skip(1).map(popup_language))
                    .selected_index(to - 1)
                    .width(110.0)
                    .height(32.0)
                    .min_width(0.0)
                    .min_height(32.0)
                    .vertical_alignment(Center)
                    .automation_name("目标语言")
                    .on_selection_changed(cx.callback(Message::Target))
                    .grid_column(3),
                if self.text.is_empty() {
                    View::empty()
                } else {
                    at(
                        mini_icon_button(CLEAR, "清空输入", 0.65, Message::ClearInput, cx),
                        0,
                        5,
                    )
                },
            ));
        let input = TextBox::new()
            .element_ref(&self.input)
            .font_size(EDITOR_FONT_SIZE)
            .resource_overrides(
                [
                    "TextControlBackground",
                    "TextControlBackgroundPointerOver",
                    "TextControlBackgroundFocused",
                    "TextControlBackgroundDisabled",
                    "TextControlBorderBrush",
                    "TextControlBorderBrushPointerOver",
                    "TextControlBorderBrushFocused",
                    "TextControlBorderBrushDisabled",
                ]
                .into_iter()
                .fold(ResourceOverrides::new(), |resources, key| {
                    resources.set(key, ResourceValue::Brush(Color::transparent()))
                })
                .set(
                    "TextControlPlaceholderForeground",
                    ResourceValue::Brush(placeholder),
                )
                .set(
                    "TextControlPlaceholderForegroundPointerOver",
                    ResourceValue::Brush(placeholder),
                )
                .set(
                    "TextControlPlaceholderForegroundFocused",
                    ResourceValue::Brush(placeholder),
                ),
            )
            .text(&self.text)
            .placeholder_text("输入单词或文本")
            .placeholder_foreground(placeholder)
            .accepts_return(true)
            .text_wrapping(TextWrapping::Wrap)
            .background(Color::transparent())
            .border_thickness(0.0)
            .border_brush(Color::transparent())
            .padding(Thickness::new(
                input_layout::PADDING_LEFT,
                5.0,
                input_layout::PADDING_RIGHT,
                6.0,
            ))
            .adaptive_large_font(input_layout::LARGE_FONT)
            .min_height(0.0)
            .vertical_alignment(VerticalAlignment::Top)
            .horizontal_alignment(Stretch)
            .automation_name("输入单词或文本")
            .on_text_changed(cx.callback(Message::Text));
        let input = Viewbox::new()
            .width(POPUP_CONTENT_WIDTH)
            .height(editor_height)
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Top)
            .stretch(windows_reactor::Stretch::Uniform)
            .slot(ViewboxSlot::Child, input);
        let input = ScrollViewer::new()
            .height(input_viewport_height)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .content(input);
        let copied = self.copied_revision == Some(self.revision);
        let copy_button = || {
            mini_icon_button(
                if copied { CHECK } else { COPY },
                if copied {
                    "已复制译文"
                } else {
                    "复制译文"
                },
                if copied { 0.9 } else { 0.65 },
                Message::CopyResult,
                cx,
            )
        };
        let star_button = |starred: bool| {
            mini_icon_button(
                if starred { STAR_FILLED } else { STAR_OUTLINE },
                if starred { "取消收藏" } else { "收藏" },
                if starred { 0.9 } else { 0.65 },
                Message::ToggleStar,
                cx,
            )
        };
        let expand_prose_button = || {
            mini_icon_button(
                if self.prose_expanded {
                    "\u{E70E}"
                } else {
                    "\u{E70D}"
                },
                if self.prose_expanded {
                    "收起译文"
                } else {
                    "展开全文"
                },
                0.7,
                Message::ProseExpanded(!self.prose_expanded),
                cx,
            )
        };
        let result: View = if let Some(target) =
            displayed_text.filter(|_| preview.is_some() || !dictionary_result)
        {
            let streaming = preview.is_some();
            let (notice, speech) = if streaming {
                (None, None)
            } else {
                (result_notice, pronunciation)
            };
            let show_actions = !streaming || can_expand_prose;
            let target_block = text(target, displayed_result_font)
                .shimmer(streaming.then_some(dark))
                .is_text_selection_enabled(true);
            let target_block = if !streaming && displayed_result_font > 18.0 {
                target_block.font_weight(FontWeight::SEMI_BOLD)
            } else {
                target_block
            };
            let action_row = if !show_actions {
                View::empty()
            } else if streaming {
                Grid::new()
                    .height(28.0)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .columns([Auto, Star(1.0), Auto])
                    .children((View::empty(), at(expand_prose_button(), 0, 2)))
                    .into()
            } else {
                let starred = self.output.as_ref().is_some_and(|t| t.starred);
                Grid::new()
                    .height(28.0)
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .columns([Auto, Star(1.0), Auto])
                    .children((
                        speech.map_or_else(View::empty, |_| self.pronunciation_controls(cx)),
                        at(
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(4.0)
                                .children((
                                    star_button(starred),
                                    copy_button(),
                                    if can_expand_prose {
                                        expand_prose_button()
                                    } else {
                                        View::empty()
                                    },
                                )),
                            0,
                            2,
                        ),
                    ))
                    .into()
            };
            let mut card_rows = Vec::with_capacity(3);
            let mut card_items: Vec<(&'static str, View)> = Vec::with_capacity(3);
            if let Some(s) = notice {
                card_rows.push(Auto);
                card_items.push((
                    "notice",
                    text(s, 12.0)
                        .opacity(0.7)
                        .margin(Thickness::new(0.0, 0.0, 0.0, 6.0))
                        .into(),
                ));
            }
            let resizing_prose = self.popup_frame.is_some_and(|frame| !frame.finished);
            let text_row = card_rows.len() as i32;
            card_rows.push(Star(1.0));
            card_items.push((
                "text",
                ScrollViewer::new()
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .vertical_scroll_bar_visibility(if resizing_prose {
                        ScrollBarVisibility::Hidden
                    } else {
                        ScrollBarVisibility::Auto
                    })
                    .grid_row(text_row)
                    .content(
                        Border::new()
                            .padding(Thickness::new(0.0, 0.0, 10.0, 0.0))
                            .content(target_block),
                    )
                    .into(),
            ));
            if show_actions {
                let actions_row = card_rows.len() as i32;
                card_rows.push(Auto);
                card_items.push((
                    "actions",
                    Border::new()
                        .margin(Thickness::new(0.0, 6.0, 0.0, 0.0))
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .grid_row(actions_row)
                        .content(action_row)
                        .into(),
                ));
            }
            self.card(
                Grid::new()
                    .height((prose_card_height - 30.0).max(0.0))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .rows(card_rows)
                    .keyed_children(card_items),
            )
        } else if let Some(translation) = &self.output {
            let details_label = if details_open {
                "收起词典释义"
            } else {
                "展开词典释义"
            };
            let chevron = if details_open { "\u{E70E}" } else { "\u{E70D}" };
            // The card background and chevron open details; selectable
            // translation text and action buttons keep their own hit targets.
            let mut rows = vec![Auto];
            if metadata.is_some() {
                rows.push(Auto);
            }
            if stacked_pronunciation {
                rows.push(Auto);
            }
            let target_row = i32::from(metadata.is_some());
            let speech_row = if inline_pronunciation {
                target_row
            } else {
                target_row + 1
            };
            let target_view = text(&translation.target, displayed_result_font)
                .text_wrapping(TextWrapping::WrapWholeWords)
                .is_text_selection_enabled(true);
            let target_view = if displayed_result_font > 18.0 {
                target_view.font_weight(FontWeight::SEMI_BOLD)
            } else {
                target_view
            };
            let right_actions = StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(4.0)
                .vertical_alignment(Center)
                .children((
                    copy_button(),
                    star_button(translation.starred),
                    if has_details {
                        icon(chevron)
                            .opacity(0.6)
                            .is_hit_test_visible(false)
                            .vertical_alignment(Center)
                            .margin(Thickness::new(2.0, 0.0, 0.0, 0.0))
                            .into()
                    } else {
                        View::empty()
                    },
                ));
            let header_content = Grid::new()
                .rows(rows)
                .columns([Auto, Star(1.0), Auto])
                .row_spacing(6.0)
                .column_spacing(10.0)
                .margin(14.0)
                .children((
                    if let Some(value) = &metadata {
                        text(value, 12.0)
                            .font_weight(FontWeight::SEMI_BOLD)
                            .opacity(0.58)
                            .is_hit_test_visible(false)
                            .grid_column_span(3)
                            .into()
                    } else {
                        View::empty()
                    },
                    ScrollViewer::new()
                        .max_width(summary_target_width)
                        .max_height(target_max_height)
                        .horizontal_alignment(HorizontalAlignment::Left)
                        .vertical_alignment(VerticalAlignment::Top)
                        .margin(Thickness::new(0.0, target_top, 0.0, 0.0))
                        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                        .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                        .grid_row(target_row)
                        .grid_column_span(if inline_pronunciation { 1 } else { 2 })
                        .content(target_view),
                    if dictionary_result && pronunciation.is_some() {
                        Border::new()
                            .horizontal_alignment(HorizontalAlignment::Left)
                            .vertical_alignment(VerticalAlignment::Top)
                            .margin(Thickness::new(0.0, speech_top, 0.0, 0.0))
                            .grid_row(speech_row)
                            .grid_column(if inline_pronunciation { 1 } else { 0 })
                            .grid_column_span(if inline_pronunciation { 1 } else { 2 })
                            .content(self.pronunciation_controls(cx))
                    } else {
                        View::empty()
                    },
                    at(right_actions, target_row, 2),
                ));
            let header = Grid::new().children((
                if has_details {
                    Button::new()
                        .style(ButtonStyle::Subtle)
                        .min_width(0.0)
                        .min_height(0.0)
                        .horizontal_alignment(Stretch)
                        .vertical_alignment(VerticalAlignment::Stretch)
                        .horizontal_content_alignment(Stretch)
                        .padding(0.0)
                        .automation_name(details_label)
                        .on_click(cx.message(Message::Details(!details_open)))
                        .into()
                } else {
                    View::empty()
                },
                header_content,
            ));
            let details: View = if details_mounted {
                let senses = StackPanel::new().spacing(12.0).keyed_children(
                    dictionary_senses.iter().enumerate().map(|(index, sense)| {
                        (
                            index,
                            Grid::new()
                                .columns([GridLength::Pixel(56.0), Star(1.0)])
                                .column_spacing(8.0)
                                .children((
                                    text(&sense.part_of_speech, 13.0)
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .opacity(0.62)
                                        .vertical_alignment(VerticalAlignment::Top),
                                    text(&sense.definition, 15.0)
                                        .is_text_selection_enabled(true)
                                        .grid_column(1),
                                )),
                        )
                    }),
                );
                // Keep the body measured at its full size while revealing
                // only the viewport belonging to the current native frame.
                ScrollViewer::new()
                    .height(details_reveal_height)
                    .max_height(details_reveal_height)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .content(
                        Border::new()
                            .height(details_height)
                            .vertical_alignment(VerticalAlignment::Top)
                            .border_brush(ThemeBrush::CardStroke)
                            .border_thickness(Thickness::new(0.0, 1.0, 0.0, 0.0))
                            .padding(14.0)
                            .content(
                                ScrollViewer::new()
                                    .height(details_viewport_height)
                                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                                    .content(
                                        Border::new()
                                            .padding(Thickness::new(0.0, 0.0, 10.0, 0.0))
                                            .content(StackPanel::new().spacing(10.0).children((
                                                if dictionary_senses.is_empty() {
                                                    View::empty()
                                                } else {
                                                    senses
                                                },
                                                self.word_details_panel(
                                                    cx,
                                                    dictionary_senses.is_empty(),
                                                ),
                                            ))),
                                    ),
                            ),
                    )
            } else {
                View::empty()
            };
            Border::new()
                .background(ThemeBrush::CardBackground)
                .border_brush(ThemeBrush::CardStroke)
                .border_thickness(1.0)
                .corner_radius(8.0)
                .max_height(content_result_height)
                .vertical_alignment(VerticalAlignment::Top)
                .content(
                    Grid::new()
                        .rows([Auto, Auto])
                        .children((header, at(details, 1, 0))),
                )
        } else if self.error {
            self.card(
                Grid::new()
                    .columns([Auto, Star(1.0), Auto])
                    .column_spacing(8.0)
                    .children((
                        View::from(icon(WARNING).opacity(0.8).vertical_alignment(Center)),
                        ScrollViewer::new()
                            .max_height((content_result_height - 28.0).max(28.0))
                            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                            .grid_column(1)
                            .vertical_alignment(Center)
                            .content(text(&self.status, 13.0).opacity(0.85)),
                        if self.text.trim().is_empty() {
                            View::empty()
                        } else {
                            at(
                                Button::new()
                                    .style(ButtonStyle::Subtle)
                                    .height(28.0)
                                    .min_height(28.0)
                                    .min_width(0.0)
                                    .padding(Thickness::new(8.0, 0.0, 8.0, 0.0))
                                    .vertical_alignment(Center)
                                    .on_click(cx.message(Message::Translate))
                                    .content(text("重试", 12.0)),
                                0,
                                2,
                            )
                        },
                    )),
            )
        } else {
            View::empty()
        };
        let result_opacity = if result_visible {
            self.result_opacity
                .get()
                .max((frame_result_height / result_height.max(1.0)).clamp(0.0, 1.0))
        } else {
            0.0
        };
        let committed_opacity = self.result_opacity.clone();
        cx.use_effect("result-opacity", result_opacity.to_bits(), move || {
            committed_opacity.set(result_opacity);
            None
        });
        let frame_card_height =
            if preview.is_some() || (!dictionary_result && self.output.is_some()) {
                prose_card_height
            } else {
                content_result_height
            };
        let result = if result_visible {
            View::keyed_fragment([(
                "result",
                Border::new()
                    .opacity(result_opacity)
                    .height(frame_card_height)
                    .vertical_alignment(VerticalAlignment::Top)
                    .content(result),
            )])
        } else {
            View::empty()
        };
        let result = ScrollViewer::new()
            .height(frame_result_height)
            .max_height(frame_result_height)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_alignment(VerticalAlignment::Top)
            .content(result);
        let engine = self
            .output
            .as_ref()
            .map(|translation| {
                format!(
                    "{}{}",
                    translation.provider.name(),
                    if translation.note.starts_with("AI 翻译暂不可用") {
                        " · AI 暂不可用"
                    } else if translation.note.contains("已自动切换为") {
                        " · 已自动切换"
                    } else if translation.note.contains("尚未配置") {
                        " · 未配置密钥"
                    } else if translation.note.contains("网络") {
                        " · 网络不可用"
                    } else {
                        ""
                    }
                )
            })
            .unwrap_or_else(|| self.settings.provider.name().into());
        let actual_provider = self
            .output
            .as_ref()
            .map_or(self.settings.provider, |translation| translation.provider);
        let provider = self.pending_provider.unwrap_or(actual_provider);
        let closed = cx.message(Message::ProviderPicker(false));
        let state = Button::new()
            .element_ref(&self.provider_button)
            .style(ButtonStyle::Subtle)
            .height(32.0)
            .min_height(32.0)
            .padding(Thickness::new(6.0, 4.0, 6.0, 4.0))
            .horizontal_alignment(HorizontalAlignment::Left)
            .automation_name("选择翻译服务")
            .on_click(cx.message(Message::ProviderPicker(true)))
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(6.0)
                    .children((
                        provider_icon(provider),
                        muted(if let Some(pending) = self.pending_provider {
                            if self.busy {
                                format!("{} · 翻译中…", pending.name())
                            } else {
                                pending.name().to_owned()
                            }
                        } else if self.busy {
                            "翻译中…".into()
                        } else {
                            engine
                        })
                        .vertical_alignment(Center),
                    )),
            )
            .flyout_with(
                Flyout::rich(self.provider_choices(
                    self.provider_picker_selected.unwrap_or(provider),
                    true,
                    cx,
                ))
                .placement(FlyoutPlacement::TopEdgeAlignedLeft)
                .constrain_to_root_bounds(false)
                .padding(0.0)
                .min_width(0.0)
                .min_height(0.0)
                .on_closed(move || {
                    let _ = closed.call(());
                }),
            );
        let footer_status: View = if let Some(error) = &self.speech_error {
            muted("语音暂不可用")
                .max_lines(1)
                .vertical_alignment(Center)
                .grid_column(1)
                .tooltip(error)
                .into()
        } else if copied {
            text("已复制到剪贴板", 12.0)
                .opacity(0.78)
                .max_lines(1)
                .vertical_alignment(Center)
                .grid_column(1)
                .into()
        } else if let Some(translation) = &self.output {
            let meta = if translation.elapsed_ms == 0 && translation.note == "来自本次会话缓存"
            {
                "已缓存".to_owned()
            } else {
                format!("{} ms", translation.elapsed_ms)
            };
            text(meta, 11.5)
                .opacity(0.45)
                .max_lines(1)
                .vertical_alignment(Center)
                .grid_column(1)
                .into()
        } else {
            View::empty()
        };
        let footer = Grid::new()
            .columns([Auto, Star(1.0), Auto])
            .column_spacing(8.0)
            .children((
                state,
                footer_status,
                at(icon_button(SETTINGS, "设置", Message::OpenSettings, cx), 0, 2),
            ));
        let surface = Border::new()
            .element_ref(&self.popup_surface)
            .opacity(0.0)
            .height(frame_height)
            .vertical_alignment(VerticalAlignment::Bottom)
            .padding(Thickness::new(16.0, 12.0, 16.0, 10.0))
            .on_pointer_pressed(cx.callback(|point: PointerEventInfo| {
                if point.y < 12.0 {
                    Message::Drag
                } else {
                    Message::Warmed
                }
            }))
            .content(
                Grid::new().children((
                    Grid::new()
                        .rows([
                            GridLength::Pixel(32.0),
                            GridLength::Pixel(input_viewport_height),
                            Star(1.0),
                        ])
                        .row_spacing(7.0)
                        .margin(Thickness::new(0.0, 0.0, 0.0, 39.0))
                        .children((languages, at(input, 1, 0), at(result, 2, 0))),
                    Border::new()
                        .vertical_alignment(VerticalAlignment::Bottom)
                        .content(footer),
                )),
            );
        surface.into()
    }
    fn provider_settings(&self, cx: &ViewContext<Self>) -> View {
        let provider = self.settings.provider;
        let credential = self.settings.credential();
        let credentials: View = if provider.needs_key() {
            StackPanel::new().spacing(10.0).children((
                if provider != Provider::Baidu {
                    View::empty()
                } else {
                    field(
                        "APP ID",
                        TextBox::new()
                            .text(credential.id)
                            .automation_name("API 标识")
                            .on_text_changed(
                                cx.callback(move |value| Message::SetId(provider, value)),
                            ),
                    )
                },
                field(
                    "API 密钥",
                    PasswordBox::new()
                        .password(credential.key)
                        .automation_name("API 密钥")
                        .on_password_changed(
                            cx.callback(move |value| Message::SetKey(provider, value)),
                        ),
                ),
            ))
        } else if provider == Provider::Offline {
            self.offline_models_controls(cx)
        } else {
            muted("无需密钥，单次最多 450 字节").into()
        };
        let extra: View = match provider {
            Provider::Ai => StackPanel::new().spacing(2.0).children((
                text("智谱 Flash · 免费模型", 13.0),
                HyperlinkButton::new()
                    .navigate_uri("https://open.bigmodel.cn/usercenter/proj-mgmt/apikeys")
                    .expect("valid HTTPS URL")
                    .content("获取 API 密钥"),
            )),
            Provider::DeepL => field(
                "免费计划",
                ComboBox::new()
                    .items_source([
                        "Developer · 总量 100 万",
                        "API Free 旧版 · 每月 50 万",
                        "停用付费计划",
                    ])
                    .selected_index(match self.settings.effective_deepl_plan() {
                        DeepLPlan::Developer => 0,
                        DeepLPlan::LegacyFree => 1,
                        _ => 2,
                    })
                    .on_selection_changed(cx.callback(Message::DeepLPlan)),
            ),
            _ => View::empty(),
        };
        let routes = crate::routing::status(&self.settings);
        let route_rows =
            StackPanel::new()
                .spacing(12.0)
                .keyed_children(routes.into_iter().enumerate().map(|(index, route)| {
                    let note = if !route.configured {
                        if self.settings_load_warning.is_some() {
                            "凭据读取失败".to_owned()
                        } else {
                            "未配置".to_owned()
                        }
                    } else if !route.eligible {
                        format!("未启用 · {}", route.message)
                    } else if route.cooldown_seconds > 0 {
                        format!("暂不可用 · {}", route.message)
                    } else if route.remaining_characters.is_none() {
                        route.message.clone()
                    } else {
                        String::new()
                    };
                    let description = if route.allowance_characters > 0 {
                        let period = match route.allowance_period {
                            crate::routing::AllowancePeriod::Lifetime => "累计",
                            period => period.label(),
                        };
                        let used = route
                            .remaining_characters
                            .map(|remaining| {
                                route
                                    .allowance_characters
                                    .saturating_sub(remaining)
                                    .to_string()
                            })
                            .unwrap_or_else(|| "—".to_owned());
                        let mut description =
                            format!("{period}已用 {used} / {} 字符", route.allowance_characters);
                        if !note.is_empty() {
                            description.push_str(&format!(" · {note}"));
                        }
                        description
                    } else {
                        note
                    };
                    let progress: View = match route.remaining_characters {
                        Some(remaining) if route.allowance_characters > 0 => ProgressBar::new()
                            .minimum(0.0)
                            .maximum(route.allowance_characters as f64)
                            .value(route.allowance_characters.saturating_sub(remaining) as f64)
                            .is_indeterminate(false)
                            .show_paused(!route.eligible || route.cooldown_seconds > 0)
                            .height(4.0)
                            .automation_name(format!("{}，{description}", route.label))
                            .into(),
                        _ => View::empty(),
                    };
                    (
                        index,
                        StackPanel::new().spacing(6.0).children((
                            Grid::new()
                                .columns([Star(1.0), Auto])
                                .column_spacing(12.0)
                                .children((
                                    text(route.label, 13.0).vertical_alignment(Center),
                                    muted(description).vertical_alignment(Center).grid_column(1),
                                )),
                            progress,
                        )),
                    )
                }));
        let order = crate::routing::candidates(&self.settings)
            .iter()
            .map(|provider| provider.name())
            .collect::<Vec<_>>()
            .join(" → ");
        let order = if order.is_empty() {
            "手动离线".to_owned()
        } else if self.settings.auto_offline {
            format!("{order} → 本地离线")
        } else {
            order
        };
        StackPanel::new().spacing(10.0).children((
            self.card(StackPanel::new().spacing(12.0).children((
                field("默认引擎", self.provider_choices(provider, false, cx)),
                StackPanel::new().keyed_children([(provider.index(), credentials)]),
                extra,
                if provider.needs_key() {
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(cx.message(Message::Save))
                        .content("保存凭据")
                        .into()
                } else {
                    View::empty()
                },
            ))),
            self.card(
                StackPanel::new()
                    .spacing(10.0)
                    .children((text("用量明细", 14.0), route_rows)),
            ),
            StackPanel::new().spacing(4.0).children((
                text("在线路由", 12.0).opacity(0.75),
                muted(order),
                muted("整句优先使用 AI，免费额度不足时自动换服务"),
            )),
        ))
    }
    fn general_settings(&self, cx: &ViewContext<Self>) -> View {
        StackPanel::new().spacing(10.0).children((
            self.card(
                Grid::new()
                    .columns([Star(1.0), Auto])
                    .column_spacing(14.0)
                    .children((
                        StackPanel::new().spacing(4.0).children((
                            text("开机启动", 14.0),
                            muted("登录当前 Windows 用户时启动"),
                        )),
                        ToggleSwitch::new()
                            .is_on(self.settings.auto_start)
                            .min_width(0.0)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .vertical_alignment(Center)
                            .automation_name("开机启动")
                            .on_toggled(cx.callback(Message::AutoStart))
                            .grid_column(1),
                    )),
            ),
            self.card(
                Grid::new()
                    .columns([Star(1.0), Auto])
                    .column_spacing(14.0)
                    .children((
                        StackPanel::new().spacing(4.0).children((
                            text("自动选择中英方向", 14.0),
                            muted("根据输入文字切换中文与英语"),
                        )),
                        ToggleSwitch::new()
                            .is_on(self.settings.auto_pair)
                            .min_width(0.0)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .vertical_alignment(Center)
                            .automation_name("自动选择中英方向")
                            .on_toggled(cx.callback(Message::AutoPair))
                            .grid_column(1),
                    )),
            ),
            self.card(
                Grid::new()
                    .columns([Star(1.0), Auto])
                    .column_spacing(14.0)
                    .children((
                        StackPanel::new().spacing(4.0).children((
                            text("自动使用离线翻译", 14.0),
                            muted(if self.offline_ready {
                                "断网或未配置密钥时使用 · 中英模型已就绪"
                            } else {
                                "在“翻译服务”页下载中英离线模型"
                            }),
                        )),
                        ToggleSwitch::new()
                            .is_on(self.settings.auto_offline)
                            .min_width(0.0)
                            .horizontal_alignment(HorizontalAlignment::Right)
                            .vertical_alignment(Center)
                            .automation_name("自动使用离线翻译")
                            .on_toggled(cx.callback(Message::AutoOffline))
                            .grid_column(1),
                    )),
            ),
            self.card(
                Grid::new()
                    .columns([Star(1.0), Auto])
                    .column_spacing(14.0)
                    .children((
                        text("主题", 14.0).vertical_alignment(Center),
                        ComboBox::new()
                            .items_source(["跟随系统", "浅色", "深色"])
                            .selected_index(self.settings.theme.min(2))
                            .width(142.0)
                            .automation_name("主题")
                            .on_selection_changed(cx.callback(Message::Theme))
                            .grid_column(1),
                    )),
            ),
        ))
    }
    fn history_view(&self, cx: &ViewContext<Self>) -> View {
        let query = self.query.to_lowercase();
        fn lang_label(code: &str) -> &str {
            LANGUAGES
                .iter()
                .find(|l| l.code == code)
                .map_or(code, |l| popup_language(l))
        }
        let entries: Vec<(usize, View)> = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.source.to_lowercase().contains(&query) || t.target.to_lowercase().contains(&query)
            })
            .map(|(i, t)| {
                (
                    i,
                    self.card(
                        StackPanel::new().spacing(8.0).children((
                            muted(format!(
                                "{} · {} · {} → {}",
                                t.created,
                                t.provider.name(),
                                lang_label(&t.from),
                                lang_label(&t.to)
                            )),
                            text(&t.source, 14.0).max_lines(2),
                            text(&t.target, 18.0)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .is_text_selection_enabled(true),
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(8.0)
                                .children((
                                    Button::new()
                                        .on_click(cx.message(Message::Restore(i)))
                                        .content("打开"),
                                    Button::new()
                                        .on_click(cx.message(Message::CopyHistory(i)))
                                        .content("复制"),
                                    Button::new()
                                        .automation_name("收藏记录")
                                        .on_click(cx.message(Message::Star(i)))
                                        .content(if t.starred { "取消收藏" } else { "收藏" }),
                                )),
                        )),
                    ),
                )
            })
            .collect();
        let body: View = if entries.is_empty() {
            muted(if self.history.is_empty() {
                "暂无翻译记录"
            } else {
                "没有匹配的历史记录"
            })
            .margin(Thickness::new(4.0, 12.0, 4.0, 12.0))
            .into()
        } else {
            ScrollViewer::new()
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(
                    Border::new()
                        .padding(Thickness::new(0.0, 0.0, 12.0, 0.0))
                        .content(StackPanel::new().spacing(8.0).keyed_children(entries)),
                )
                .into()
        };
        Grid::new()
            .rows([Auto, Star(1.0)])
            .row_spacing(10.0)
            .children((
                TextBox::new()
                    .text(&self.query)
                    .placeholder_text("搜索记录")
                    .on_text_changed(cx.callback(Message::Search)),
                at(body, 1, 0),
            ))
    }
    fn settings_view(&self, cx: &mut ViewContext<Self>) -> View {
        cx.window_title("WinTranslater 设置");
        cx.window_visuals(
            WindowVisuals::new()
                .client_size(760.0, 540.0)
                .backdrop(WindowBackdrop::Mica)
                .theme(theme(&self.settings))
                .constraints(WindowConstraints {
                    min_width: Some(680.0),
                    min_height: Some(480.0),
                    ..Default::default()
                }),
        );
        let items = [
            ("general", "常规", SETTINGS),
            ("providers", "翻译服务", TRANSLATE),
            ("history", "历史记录", HISTORY),
        ];
        let title = items
            .iter()
            .find(|i| i.0 == self.tab)
            .map_or("常规", |i| i.1);
        let content = match self.tab.as_str() {
            "providers" => self.provider_settings(cx),
            "history" => self.history_view(cx),
            _ => self.general_settings(cx),
        };
        let content = if self.tab == "history" {
            content
        } else {
            ScrollViewer::new()
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(content)
        };
        NavigationView::new()
            .pane_display_mode(NavigationViewPaneDisplayMode::Left)
            .open_pane_length(174.0)
            .is_pane_open(true)
            .is_pane_toggle_button_visible(false)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_settings_visible(false)
            .always_show_header(false)
            .on_selected_tag_changed(cx.callback(Message::Tab))
            .slots([
                SlotView::collection(
                    NavigationViewSlot::MenuItems,
                    items.iter().map(|(tag, label, path)| {
                        (
                            *tag,
                            NavigationViewItem::new()
                                .tag(*tag)
                                .is_selected(self.tab == *tag)
                                .slots([
                                    SlotView::new(NavigationViewItemSlot::Content, *label),
                                    SlotView::new(NavigationViewItemSlot::Icon, icon(path)),
                                ]),
                        )
                    }),
                ),
                SlotView::new(
                    NavigationViewSlot::Content,
                    Grid::new()
                        .rows([Auto, Star(1.0), Auto])
                        .row_spacing(12.0)
                        .margin(16.0)
                        .children((
                            text(title, 23.0).font_weight(FontWeight::SEMI_BOLD),
                            at(content, 1, 0),
                            muted(&self.status).grid_row(2),
                        )),
                ),
            ])
    }
}
impl Component for Translator {
    type Input = WindowInput;
    type Message = Message;
    fn create(input: &WindowInput, cx: &ComponentContext<Self>) -> Self {
        let (settings, history, mut warning) = input
            .initial_configuration
            .clone()
            .unwrap_or_else(storage::load);
        let settings_load_warning = warning.clone();
        storage::diagnostic(serde_json::json!({
            "event": "settings_loaded",
            "configuration_source": if input.initial_configuration.is_some() {
                "startup_snapshot"
            } else {
                "user_profile"
            },
            "settings_window": input.settings_window,
            "selected_provider": settings.provider,
            "data_directory": storage::data_dir(),
            "load_warning": warning.is_some(),
            "configured_providers": Provider::ALL.into_iter()
                .filter(|provider| provider_configured(&settings, *provider))
                .collect::<Vec<_>>(),
        }));
        // The first hotkey already started capture. Mount the window while it runs;
        // the initial-show effect owns this first reveal.
        let startup_selection = if input.settings_window {
            None
        } else {
            native::take_startup_selection_request()
        };
        if !input.settings_window {
            let sender = cx.sender();
            native::install_handler(move |action| {
                let _ = sender.send(match action {
                    native::Action::Show => Message::Show,
                    native::Action::PopupActivated(revision) => Message::PopupActivated(revision),
                    native::Action::PopupFocusReady(revision) => Message::PopupFocusReady(revision),
                    native::Action::PopupDismissed(revision) => Message::PopupDismissed(revision),
                    native::Action::TranslateSelection(request, in_place) => {
                        Message::CaptureSelection(request, in_place)
                    }
                    native::Action::Settings => Message::OpenSettings,
                    native::Action::Quit => Message::Quit,
                    native::Action::CompositionStarted => Message::Composition(true),
                    native::Action::CompositionEnded => Message::Composition(false),
                });
            });
            let sender = cx.sender();
            native::install_popup_frame_handler(move |frame| {
                let _ = sender.send(Message::PopupFrame(frame));
            });
            if let Some(message) = native::take_startup_warning() {
                warning = Some(message);
            }
            if let Err(e) = native::set_autostart(settings.auto_start) {
                warning = Some(format!("开机启动设置失败：{e}"));
            }
            cx.spawn_background(|cancel| {
                if !cancel.is_cancelled() {
                    crate::dictionary::warm_up();
                    offline::warm_up();
                }
                Message::Warmed
            });
        }
        let mut translator = Self {
            settings_window: input.settings_window,
            parent: input.parent.clone(),
            settings_open: false,
            tab: if input.tab.is_empty() {
                "general".into()
            } else {
                input.tab.clone()
            },
            text: String::new(),
            direction: settings.resolve_direction(""),
            force_online_for_long_text: false,
            manual_provider: false,
            ai_preview: None,
            ai_updates: Default::default(),
            pending_provider: None,
            output: None,
            entry: None,
            pending_chinese_entry: None,
            definitions_task: None,
            word_details: Default::default(),
            word_details_task: None,
            word_details_complete: false,
            details_open: false,
            prose_expanded: false,
            popup_frame: None,
            popup_details_reveal: 0.0,
            popup_details_from: 0.0,
            popup_committed_reveal: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            popup_input_from: input_layout::MIN_HEIGHT,
            popup_committed_input_height: std::rc::Rc::new(std::cell::Cell::new(
                input_layout::MIN_HEIGHT,
            )),
            popup_result_from: 0.0,
            popup_committed_result_height: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            input_revision: 0,
            input_compact: false,
            input_height: input_layout::MIN_HEIGHT,
            provider_picker_open: false,
            provider_picker_selected: None,
            provider_picker_revision: 0,
            color_scheme: ColorScheme::Light,
            settings,
            settings_load_warning,
            history,
            query: String::new(),
            busy: false,
            revision: 0,
            task: None,
            speech_task: None,
            speech_revision: 0,
            speech_error: None,
            audio_checks: AudioChecks::default(),
            phonetics_word: String::new(),
            local_phonetic: String::new(),
            phonetics: None,
            phonetics_task: None,
            selection_task: None,
            selection_revision: 0,
            copied_revision: None,
            copy_task: None,
            model_download_status: crate::model_download::status(),
            model_download_watch: None,
            offline_ready: offline::ready(),
            status: warning.clone().unwrap_or_default(),
            error: warning.is_some(),
            input: ElementRef::new(),
            provider_button: ElementRef::new(),
            popup_surface: ElementRef::new(),
            result_opacity: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            popup_animation_revision: None,
        };
        if let Some(request) = startup_selection {
            translator.capture_selection(cx, request, false);
        }
        if input.settings_window && translator.model_download_status.phase.is_busy() {
            native::sync_model_download_taskbar_progress();
            translator.watch_model_download(cx);
        }
        translator
    }
    fn update(&mut self, message: Message, cx: &ComponentContext<Self>) {
        match message {
            Message::Text(value) => {
                if self.text != value {
                    self.cancel_selection();
                    self.cancel_speech();
                    self.set_text(value);
                    self.force_online_for_long_text = false;
                    self.pending_provider = None;
                    self.schedule(cx);
                }
            }
            Message::AiProgress(revision, progress) if revision == self.revision && self.busy => {
                if matches!(progress, crate::ai::Progress::Reset) {
                    self.ai_preview = None;
                    self.pending_provider = None;
                } else {
                    self.pending_provider = Some(Provider::Ai);
                    self.ai_preview = Some(progress);
                }
            }
            Message::Translate => self.translate(cx),
            Message::Debounced(revision) if revision == self.revision => {
                // IME composition delays requests, while native text layout
                // continues to follow the editor synchronously.
                if native::is_composing() {
                    self.schedule(cx);
                } else if self.text.trim().is_empty() {
                    self.update_input_size();
                    self.output = None;
                    self.entry = None;
                    self.details_open = false;
                    self.prose_expanded = false;
                    self.error = false;
                    self.status.clear();
                } else {
                    self.update_input_size();
                    self.translate(cx);
                }
            }
            Message::Details(open) => {
                self.details_open = open;
                if open {
                    self.check_recordings(cx);
                    self.load_word_details(cx);
                }
            }
            Message::ProseExpanded(open) => {
                self.prose_expanded = open;
            }
            Message::LocalWordDetails(revision, data, refresh) if revision == self.revision => {
                self.receive_local_details(cx, data, refresh);
            }
            Message::WordDetailsReady(revision, data, supplemented)
                if revision == self.revision =>
            {
                self.receive_word_details(cx, data, supplemented);
            }
            Message::PlayExample(recording) => {
                if !self.audio_checks.has_recording(&recording) {
                    return;
                }
                self.cancel_speech();
                let revision = self.speech_revision;
                let query = self.revision;
                let online = self.settings.provider != Provider::Offline;
                self.speech_task = Some(cx.spawn_background(move |cancel| {
                    Message::Pronounced(
                        revision,
                        query,
                        AudioButton::Example(recording.url().to_owned()),
                        crate::speech::play_recording(&recording, online, &|| {
                            cancel.is_cancelled()
                        }),
                    )
                }));
            }
            Message::PopupFrame(frame) if native::popup_frame_is_current(frame) => {
                if self
                    .popup_frame
                    .is_none_or(|previous| previous.revision != frame.revision)
                {
                    // A reversal starts at the last viewport committed to the
                    // HWND, including when a newer request invalidated a frame.
                    self.popup_details_from = self.popup_committed_reveal.get();
                    self.popup_input_from = self.popup_committed_input_height.get();
                    self.popup_result_from = self.popup_committed_result_height.get();
                }
                let target = if frame.transition_key & 1 != 0 {
                    1.0
                } else {
                    0.0
                };
                self.popup_details_reveal =
                    self.popup_details_from + (target - self.popup_details_from) * frame.progress;
                self.popup_frame = Some(frame);
            }
            Message::Pronounce(accent) => {
                if !self.audio_checks.has_voice(accent) {
                    return;
                }
                let Some(text) = self.pronunciation_text().map(str::to_owned) else {
                    return;
                };
                self.cancel_speech();
                let revision = self.speech_revision;
                let query = self.revision;
                let online = self.settings.provider != Provider::Offline;
                self.speech_task = Some(cx.spawn_background(move |cancel| {
                    Message::Pronounced(
                        revision,
                        query,
                        AudioButton::Voice(accent),
                        crate::speech::pronounce(&text, accent, online, &|| cancel.is_cancelled()),
                    )
                }));
            }
            Message::VoiceChecked(revision, Some(accent)) if revision == self.revision => {
                self.audio_checks.voices.insert(accent);
            }
            Message::RecordingChecked(revision, url, available) if revision == self.revision => {
                self.audio_checks.recordings.insert(url, available);
            }
            Message::Pronounced(revision, query, button, result)
                if revision == self.speech_revision =>
            {
                self.speech_task = None;
                if self.revision == query {
                    self.speech_error = result.err();
                    if self.speech_error.is_some() {
                        self.audio_checks.failed(&button);
                    }
                }
            }
            Message::LocalPhoneticReady(revision, word, phonetic)
                if revision == self.revision && word == self.phonetics_word =>
            {
                self.phonetics_task = None;
                if !phonetic.trim().is_empty() {
                    self.local_phonetic = phonetic;
                }
                let online = self.settings.provider != Provider::Offline;
                self.phonetics_task = Some(cx.spawn_background(move |cancel| {
                    let result = crate::speech::phonetics(&word, online, &|| cancel.is_cancelled());
                    Message::PhoneticsReady(revision, word, result)
                }));
            }
            Message::PhoneticsReady(revision, word, result)
                if revision == self.revision && word == self.phonetics_word =>
            {
                self.phonetics_task = None;
                storage::diagnostic(serde_json::json!({
                    "event": "word_phonetics",
                    "british": result.as_ref().is_ok_and(|value| !value.british.is_empty()),
                    "american": result.as_ref().is_ok_and(|value| !value.american.is_empty()),
                    "error": result.as_ref().err(),
                }));
                if let Ok(value) = result {
                    let current = self.phonetics.get_or_insert_with(Default::default);
                    if !value.british.is_empty() {
                        current.british = value.british;
                    }
                    if !value.american.is_empty() {
                        current.american = value.american;
                    }
                }
            }
            Message::ColorScheme(scheme) => self.color_scheme = scheme,
            Message::RepairCaret(attempt) => self.repair_caret(cx, attempt),
            Message::RetryCaret(attempt) => {
                cx.spawn_background(move |_| {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    Message::RepairCaret(attempt)
                });
            }
            Message::Finished(revision, result, entry) if revision == self.revision => {
                self.ai_preview = None;
                self.word_details = Default::default();
                self.word_details_complete = false;
                self.busy = false;
                self.pending_provider = None;
                self.task = None;
                self.entry = merge_chinese_entries(entry, self.pending_chinese_entry.take());
                match result {
                    Ok(mut t) => {
                        self.error = false;
                        if self
                            .output
                            .as_ref()
                            .is_none_or(|old| old.source != t.source)
                        {
                            self.details_open = false;
                            self.prose_expanded = false;
                        }
                        t.starred = self
                            .history
                            .iter()
                            .any(|old| old.source == t.source && old.to == t.to && old.starred);
                        self.history.retain(|old| {
                            !(old.source == t.source
                                && old.from == t.from
                                && old.to == t.to
                                && old.provider == t.provider)
                        });
                        self.history.insert(0, t.clone());
                        self.history.truncate(100);
                        self.output = Some(t);
                        self.load_phonetics(cx);
                        if self.details_open || detail_panel::missing_senses(self.entry.as_ref()) {
                            self.load_word_details(cx);
                        }
                        storage::save_history_async(self.history.clone());
                    }
                    Err(e) => {
                        if let Some(task) = self.definitions_task.take() {
                            task.cancel();
                        }
                        self.output = None;
                        self.entry = None;
                        self.details_open = false;
                        self.prose_expanded = false;
                        self.error = true;
                        self.status = e;
                    }
                }
            }
            Message::ChineseDefinitionsReady(revision, entry) if revision == self.revision => {
                self.definitions_task = None;
                if !self.busy
                    && self
                        .output
                        .as_ref()
                        .is_some_and(|output| output.source.trim() == self.source_text().trim())
                {
                    self.entry = merge_chinese_entries(self.entry.take(), entry);
                    if let Some(word) = self.output.as_ref().map(|t| t.source.trim())
                        && let Some(ai) = self
                            .word_details
                            .entry(word, crate::dictionary::LookupDirection::ChineseToEnglish)
                    {
                        detail_panel::augment_entry(&mut self.entry, ai);
                    }
                    if self.details_open || detail_panel::missing_senses(self.entry.as_ref()) {
                        self.load_word_details(cx);
                    }
                } else {
                    self.pending_chinese_entry = entry;
                }
            }
            Message::Dismiss => {
                self.cancel_selection();
                if self.provider_picker_open {
                    self.close_provider_picker();
                } else {
                    self.cancel_speech();
                    self.invalidate();
                    native::hide_popup();
                }
            }
            Message::Show => {
                self.cancel_selection();
                self.close_provider_picker();
                native::show_popup();
                self.resume_translation(cx);
            }
            Message::PopupActivated(revision)
                if native::popup_show_animation_is_current(revision) =>
            {
                // Reveal immediately for snappy hotkey response while ContentIsland focus settles.
                self.reveal_popup(revision);
                if native::popup_is_foreground() {
                    self.focus_popup_input(cx, revision, 0);
                }
            }
            Message::PopupFocusReady(revision)
                if native::popup_show_animation_is_current(revision)
                    && native::popup_is_foreground() =>
            {
                self.focus_popup_input(cx, revision, 0);
            }
            Message::FocusPopupInput(revision, attempt) => {
                self.focus_popup_input(cx, revision, attempt);
            }
            Message::InputFocusResult(revision, attempt, focused)
                if native::popup_show_animation_is_current(revision)
                    && native::popup_is_foreground() =>
            {
                let keyboard_focus = native::popup_has_keyboard_focus();
                storage::diagnostic(serde_json::json!({
                    "event":"popup_input_focus", "attempt":attempt,
                    "input_site_verified":focused, "keyboard_focused":keyboard_focus,
                }));
                if focused && keyboard_focus {
                    self.repair_caret(cx, 0);
                    self.reveal_popup(revision);
                } else if attempt < 6 {
                    if attempt >= 1 {
                        native::recover_popup_input_activation(revision);
                    }
                    cx.spawn_background(move |_| {
                        std::thread::sleep(std::time::Duration::from_millis(12));
                        Message::FocusPopupInput(revision, attempt + 1)
                    });
                } else {
                    // Still show a usable surface if an input provider fails.
                    self.reveal_popup(revision);
                }
            }
            Message::PopupDismissed(revision)
                if native::popup_hide_animation_is_current(revision) =>
            {
                self.cancel_selection();
                self.close_provider_picker();
                self.cancel_speech();
                self.invalidate();
                let sender = cx.sender();
                let distance = native::popup_slide_distance();
                let duration =
                    native::popup_slide_duration_ms(native::POPUP_HIDE_BASE_MS, distance);
                let accepted = self.popup_surface.request_slide_y(
                    0.0,
                    distance,
                    1.0,
                    1.0,
                    duration,
                    move |result| {
                        storage::diagnostic(serde_json::json!({
                            "event":"popup_hide_animation",
                            "completed":matches!(result, Ok(true)),
                            "cancelled":matches!(result, Ok(false)),
                        }));
                        if !matches!(result, Ok(false)) {
                            let _ = sender.send(Message::PopupHidden(revision));
                        }
                    },
                );
                if !accepted {
                    native::complete_popup_hide(revision);
                }
            }
            Message::PopupHidden(revision) => {
                native::complete_popup_hide(revision);
            }
            Message::CaptureSelection(request, in_place) => {
                if !request.source.allows_capture() {
                    return;
                }
                self.capture_selection(cx, request, in_place);
                if !in_place {
                    self.close_provider_picker();
                    native::show_popup();
                }
            }
            Message::SelectionCaptured(revision, request, selected, in_place)
                if revision == self.selection_revision =>
            {
                self.selection_task = None;
                if !request.allows_capture() {
                    return;
                }
                let Some(selected) = selected else {
                    if !in_place {
                        self.resume_translation(cx);
                    }
                    return;
                };
                if self.text != selected {
                    self.cancel_speech();
                    self.invalidate();
                    self.set_text(selected);
                    self.force_online_for_long_text = false;
                    self.pending_provider = None;
                }
                self.translate_committed_text(cx);
            }
            Message::Quit => {
                self.cancel_selection();
                self.cancel_speech();
                self.invalidate();
                if let Err(error) = App::quit() {
                    storage::diagnostic(serde_json::json!({
                        "event":"quit_request_failed", "error":error.to_string(),
                    }));
                }
            }
            Message::Composition(active) => {
                if active {
                    self.cancel_selection();
                    self.invalidate();
                } else {
                    self.schedule(cx);
                }
            }
            Message::Drag => native::drag_popup(),
            Message::ClearInput => {
                self.cancel_selection();
                self.cancel_speech();
                self.invalidate();
                self.set_text(String::new());
                self.output = None;
                self.entry = None;
                self.details_open = false;
                self.prose_expanded = false;
                self.error = false;
                self.status.clear();
                self.force_online_for_long_text = false;
                self.pending_provider = None;
                let _ = self.input.request_focus();
            }
            Message::CopyResult => {
                if let Some(target) = self.output.as_ref().map(|t| t.target.clone())
                    && copy_text_to_clipboard(&target)
                {
                    let revision = self.revision;
                    self.copied_revision = Some(revision);
                    if let Some(task) = self.copy_task.take() {
                        task.cancel();
                    }
                    self.copy_task = Some(cx.spawn_background(move |cancel| {
                        for _ in 0..15 {
                            if cancel.is_cancelled() {
                                return Message::Warmed;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        Message::CopyReset(revision)
                    }));
                }
            }
            Message::CopyReset(revision) => {
                if self.copied_revision == Some(revision) {
                    self.copied_revision = None;
                }
                self.copy_task = None;
            }
            Message::ToggleStar => {
                if let Some(t) = self.output.as_mut() {
                    t.starred = !t.starred;
                    for item in &mut self.history {
                        if item.source == t.source && item.to == t.to {
                            item.starred = t.starred;
                        }
                    }
                    storage::save_history_async(self.history.clone());
                }
            }
            Message::OpenSettings => {
                self.offline_ready = offline::ready();
                self.open_settings_tab("general", cx);
            }
            Message::SettingsClosed => {
                self.settings_open = false;
                self.offline_ready = offline::ready();
                let (settings, history, warning) = storage::load();
                let direction_changed = self.apply_language_settings(&settings);
                self.settings = settings;
                self.history = history;
                self.settings_load_warning = warning;
                if let Some(t) = self.output.as_mut() {
                    t.starred = self
                        .history
                        .iter()
                        .any(|old| old.source == t.source && old.to == t.to && old.starred);
                }
                if direction_changed {
                    self.schedule(cx);
                }
            }
            Message::Reload => {
                self.offline_ready = offline::ready();
                let (settings, _, warning) = storage::load();
                self.settings_load_warning = warning;
                let changed = self.apply_language_settings(&settings)
                    || settings.provider != self.settings.provider
                    || settings.credentials != self.settings.credentials
                    || settings.deepl_free != self.settings.deepl_free
                    || settings.deepl_plan != self.settings.deepl_plan
                    || settings.auto_offline != self.settings.auto_offline;
                self.settings = settings;
                if changed {
                    self.schedule(cx);
                }
            }
            Message::Tab(Some(tab)) => {
                self.tab = tab;
                if self.tab == "history" {
                    self.history = storage::load().1;
                }
            }
            Message::ProviderPicker(open) => {
                if open {
                    self.offline_ready = offline::ready();
                    // Read the shared user profile when opening the picker as well.
                    // Keep the last working credentials if a read fails mid-session.
                    let (settings, _, warning) = storage::load();
                    if warning.is_none() {
                        self.settings.credentials = settings.credentials;
                    }
                    self.settings_load_warning = warning;
                    self.provider_picker_revision = self.provider_picker_revision.wrapping_add(1);
                    self.provider_picker_selected =
                        Some(self.pending_provider.unwrap_or_else(|| {
                            self.output
                                .as_ref()
                                .map_or(self.settings.provider, |translation| translation.provider)
                        }));
                    self.provider_picker_open = true;
                } else {
                    self.close_provider_picker();
                }
            }
            Message::CloseProviderPicker(revision) if revision == self.provider_picker_revision => {
                self.close_provider_picker()
            }
            Message::Provider(Some(i)) if i < Provider::ALL.len() => {
                let provider = Provider::ALL[i];
                let selected_from_picker = self.provider_picker_open;
                if !self.settings_window
                    && (!provider_configured(&self.settings, provider)
                        || (self.provider_picker_open
                            && self.provider_picker_selected == Some(provider)))
                {
                    return;
                }
                let force_online = self.text.chars().count() > api::ONLINE_TEXT_LIMIT
                    && provider != Provider::Offline;
                let policy_changed = self.force_online_for_long_text != force_online;
                self.force_online_for_long_text = force_online;
                let changed = self.settings.provider != Provider::ALL[i];
                if changed {
                    self.settings.provider = Provider::ALL[i];
                    self.save();
                }
                if !self.settings_window {
                    if self.provider_picker_open {
                        self.provider_picker_selected = Some(provider);
                        self.provider_picker_revision =
                            self.provider_picker_revision.wrapping_add(1);
                        let revision = self.provider_picker_revision;
                        cx.spawn_background(move |_| {
                            std::thread::sleep(std::time::Duration::from_millis(180));
                            Message::CloseProviderPicker(revision)
                        });
                    } else {
                        let _ = self.input.request_focus();
                    }
                    if changed || policy_changed || selected_from_picker {
                        self.manual_provider = selected_from_picker;
                        self.pending_provider = Some(provider);
                        self.schedule(cx);
                    }
                }
            }
            Message::Source(Some(i)) if i < LANGUAGES.len() => {
                let (from, to) = self.direction.indices();
                if i != from {
                    self.settings.from_index = i;
                    self.settings.to_index = if i == to {
                        if from == 0 {
                            if to == 1 { 2 } else { 1 }
                        } else {
                            from
                        }
                    } else {
                        to
                    };
                    self.select_direction(cx);
                }
            }
            Message::Target(Some(i)) if i + 1 < LANGUAGES.len() => {
                let (from, to) = self.direction.indices();
                if i + 1 != to {
                    self.settings.from_index = if i + 1 == from { to } else { from };
                    self.settings.to_index = i + 1;
                    self.select_direction(cx);
                }
            }
            Message::Swap => {
                let (from, to) = self.direction.indices();
                self.settings.from_index = to;
                self.settings.to_index = if from == 0 {
                    LANGUAGES
                        .iter()
                        .position(|l| l.code == self.direction.from())
                        .filter(|&i| i > 0 && i != to)
                        .unwrap_or(if to == 1 { 2 } else { 1 })
                } else {
                    from
                };
                self.select_direction(cx);
            }
            Message::AutoPair(value) => {
                if self.settings.auto_pair != value {
                    self.settings.auto_pair = value;
                    if value {
                        self.settings.from_index = 1;
                        self.settings.to_index = 2;
                    }
                    self.save();
                }
            }
            Message::AutoStart(value) => {
                if self.settings.auto_start != value {
                    match native::set_autostart(value) {
                        Ok(()) => {
                            self.settings.auto_start = value;
                            self.save();
                        }
                        Err(e) => {
                            self.status = format!("开机启动设置失败：{e}");
                            self.error = true;
                        }
                    }
                }
            }
            Message::SetId(provider, id) => {
                if let Some(c) = self.settings.credentials.get_mut(provider.index()) {
                    c.id = id;
                }
            }
            Message::SetKey(provider, key) => {
                if let Some(c) = self.settings.credentials.get_mut(provider.index()) {
                    c.key = key;
                }
            }
            Message::AutoOffline(value) => {
                if self.settings.auto_offline != value {
                    self.settings.auto_offline = value;
                    self.save();
                }
            }
            Message::DownloadModels if self.settings_window => {
                crate::model_download::start();
                native::sync_model_download_taskbar_progress();
                self.model_download_status = crate::model_download::status();
                self.watch_model_download(cx);
            }
            Message::PauseModelDownload if self.settings_window => {
                crate::model_download::pause();
                native::sync_model_download_taskbar_progress();
                self.model_download_status = crate::model_download::status();
                self.watch_model_download(cx);
            }
            Message::CancelModelDownload if self.settings_window => {
                crate::model_download::cancel();
                native::sync_model_download_taskbar_progress();
                self.model_download_status = crate::model_download::status();
                self.watch_model_download(cx);
            }
            Message::UninstallModels if self.settings_window => {
                crate::model_download::uninstall();
                self.offline_ready = offline::ready();
                native::sync_model_download_taskbar_progress();
                self.model_download_status = crate::model_download::status();
                self.watch_model_download(cx);
            }
            Message::ModelsStatus(status) => {
                self.model_download_status = status;
                if !self.model_download_status.phase.is_busy() {
                    self.offline_ready = offline::ready();
                } else {
                    self.watch_model_download(cx);
                }
            }
            Message::DeepLPlan(Some(index)) if index < 3 => {
                let plan = [DeepLPlan::Developer, DeepLPlan::LegacyFree, DeepLPlan::Paid][index];
                if self.settings.effective_deepl_plan() != plan {
                    self.settings.deepl_plan = plan;
                    self.settings.deepl_free = plan.is_free();
                    self.save();
                }
            }
            Message::Theme(Some(i)) if i < 3 && self.settings.theme != i => {
                self.settings.theme = i;
                self.save();
            }
            Message::Save => self.save(),
            Message::Search(query) => self.query = query,
            Message::Restore(i) => {
                if let Some(t) = self.history.get(i).cloned() {
                    if let Some(parent) = &self.parent {
                        let _ = parent.send(Message::Text(t.source));
                        let _ = parent.send(Message::Translate);
                        let _ = cx.window().request_close();
                    }
                }
            }
            Message::Star(i) => {
                if let Some(t) = self.history.get_mut(i) {
                    t.starred = !t.starred;
                    storage::save_history_async(self.history.clone());
                }
            }
            Message::CopyHistory(i) => {
                if let Some(t) = self.history.get(i)
                    && copy_text_to_clipboard(&t.target)
                {
                    self.status = "已复制译文".into();
                    self.error = false;
                }
            }
            _ => {}
        }
    }
    fn view(&self, _: &WindowInput, cx: &mut ViewContext<Self>) -> View {
        if self.settings_window {
            self.settings_view(cx)
        } else {
            self.popup(cx)
        }
    }
}
impl Drop for Translator {
    fn drop(&mut self) {
        self.cancel_selection();
        if let Some(task) = self.copy_task.take() {
            task.cancel();
        }
        if let Some(watch) = self.model_download_watch.take() {
            watch.cancel();
        }
        if let Some(task) = self.phonetics_task.take() {
            task.cancel();
        }
        if !self.settings_window {
            self.cancel_speech();
        }
        if let Some(task) = self.task.take() {
            task.cancel();
        }
        if let Some(parent) = &self.parent {
            let _ = parent.send(Message::SettingsClosed);
        }
    }
}
