use super::*;
use crate::{
    speech::{Accent, Phonetics},
    word_details::Recording,
};
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
pub enum AudioButton {
    Voice(Accent),
    Example(String),
}

#[derive(Default)]
pub(super) struct AudioChecks {
    revision: Option<u64>,
    pub(super) voices: HashSet<Accent>,
    pub(super) recordings: HashMap<String, bool>,
    tasks: Vec<ComponentTask>,
}

impl AudioChecks {
    pub(super) fn cancel(&mut self) {
        for task in self.tasks.drain(..) {
            task.cancel();
        }
    }
    pub(super) fn has_voice(&self, accent: Accent) -> bool {
        self.voices.contains(&accent)
    }
    pub(super) fn has_recording(&self, recording: &Recording) -> bool {
        self.recordings
            .get(recording.url())
            .copied()
            .unwrap_or(false)
    }
    pub(super) fn reading_voice(&self) -> Option<Accent> {
        [Accent::American, Accent::British]
            .into_iter()
            .find(|&accent| self.has_voice(accent))
    }
    pub(super) fn failed(&mut self, button: &AudioButton) {
        match button {
            AudioButton::Voice(accent) => {
                self.voices.remove(accent);
            }
            AudioButton::Example(url) => {
                self.recordings.insert(url.clone(), false);
            }
        }
    }
}

impl Drop for AudioChecks {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Translator {
    pub(super) fn check_voices(&mut self, cx: &ComponentContext<Self>) {
        if self.audio_checks.revision == Some(self.revision) {
            self.check_recordings(cx);
            return;
        }
        self.audio_checks = AudioChecks::default();
        self.audio_checks.revision = Some(self.revision);
        let revision = self.revision;
        let online = self.settings.provider != Provider::Offline;
        use Accent::{American, British};
        if let Some(value) = self.pronunciation_text().filter(|s| !s.is_empty()) {
            let text = std::sync::Arc::<str>::from(value);
            let groups: &[&'static [Accent]] = if crate::speech::supports_word_phonetics(&text) {
                &[&[British], &[American]]
            } else {
                &[&[American, British]]
            };
            for &group in groups {
                let text = text.clone();
                self.audio_checks
                    .tasks
                    .push(cx.spawn_background(move |cancel| {
                        Message::VoiceChecked(
                            revision,
                            crate::speech::available_voice(&text, group, online, &|| {
                                cancel.is_cancelled()
                            }),
                        )
                    }));
            }
        }
        self.check_recordings(cx);
    }

    pub(super) fn check_recordings(&mut self, cx: &ComponentContext<Self>) {
        if !self.details_open || self.audio_checks.revision != Some(self.revision) {
            return;
        }
        let revision = self.revision;
        let online = self.settings.provider != Provider::Offline;
        for audio in self
            .word_details
            .examples
            .iter()
            .filter_map(|e| e.audio.as_ref())
        {
            if self.audio_checks.recordings.contains_key(audio.url()) {
                continue;
            }
            self.audio_checks
                .recordings
                .insert(audio.url().to_owned(), false);
            let audio = audio.clone();
            self.audio_checks
                .tasks
                .push(cx.spawn_background(move |cancel| {
                    let available = crate::speech::recording_available(&audio, online, &|| {
                        cancel.is_cancelled()
                    });
                    Message::RecordingChecked(revision, audio.url().to_owned(), available)
                }));
        }
    }

    pub(super) fn common_ipa<'a>(
        &'a self,
        pronunciation: &str,
        precise: Option<&Phonetics>,
    ) -> Option<&'a str> {
        if precise.is_some_and(|value| !value.british.is_empty() || !value.american.is_empty()) {
            return None;
        }
        self.phonetics_word
            .eq_ignore_ascii_case(pronunciation)
            .then_some(self.local_phonetic.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.entry
                    .as_ref()
                    .filter(|e| {
                        e.direction == crate::dictionary::LookupDirection::EnglishToChinese
                            && e.word.eq_ignore_ascii_case(pronunciation)
                    })
                    .map(|e| e.phonetic.as_str())
            })
            .map(|s| s.trim().trim_matches('/').trim())
            .filter(|s| !s.is_empty())
    }

    pub(super) fn pronunciation_width(&self, pronunciation: &str) -> f64 {
        if !crate::speech::supports_word_phonetics(pronunciation) {
            return if self.audio_checks.reading_voice().is_some() {
                32.0
            } else {
                0.0
            };
        }
        let precise = self
            .phonetics
            .as_ref()
            .filter(|_| self.phonetics_word.eq_ignore_ascii_case(pronunciation));
        let ipa_width = |value: &str| {
            let value = format!("/{}/", value.trim_matches('/'));
            measure_text(&value, 14.0).map_or(88.0, |metrics| metrics.width.ceil().min(88.0))
        };
        let mut width = self
            .common_ipa(pronunciation, precise)
            .map_or(0.0, ipa_width);
        for accent in [Accent::British, Accent::American] {
            let ipa = precise.map_or("", |p| match accent {
                Accent::British => p.british.as_str(),
                Accent::American => p.american.as_str(),
            });
            let playable = self.audio_checks.has_voice(accent);
            if !playable && ipa.is_empty() {
                continue;
            }
            if width > 0.0 {
                width += 8.0;
            }
            width += 14.0;
            if !ipa.is_empty() {
                width += 4.0 + ipa_width(ipa);
            }
            if playable {
                width += 32.0;
            }
        }
        width
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unverified_and_failed_sources_do_not_enable_other_buttons() {
        let mut checks = AudioChecks::default();
        assert_eq!(checks.reading_voice(), None);
        checks.voices.insert(Accent::British);
        checks.recordings.insert("first".into(), true);
        checks.recordings.insert("second".into(), true);
        assert!(!checks.has_voice(Accent::American));
        assert_eq!(checks.reading_voice(), Some(Accent::British));
        checks.failed(&AudioButton::Example("first".into()));
        assert_eq!(checks.recordings["first"], false);
        assert_eq!(checks.recordings["second"], true);
        assert!(checks.has_voice(Accent::British));
        checks.failed(&AudioButton::Voice(Accent::British));
        assert_eq!(checks.reading_voice(), None);
    }
}
