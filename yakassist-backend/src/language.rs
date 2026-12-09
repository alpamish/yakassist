//! One authoritative language decision per incoming message.
//!
//! The message text wins over the Telegram profile: a Dari sentence typed by a
//! user whose client is set to English must still get a Dari reply. The profile
//! is only a fallback when the text carries no script signal (e.g. "12345").

use yakassist_core::Language;

/// Where the language decision came from, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageSource {
    MessageText,
    ExplicitSwitch,
    Profile,
    StoredPreference,
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageDecision {
    pub language: Language,
    pub source: LanguageSource,
    /// True when the user explicitly asked to switch language.
    pub explicit: bool,
}

/// Detect the language of the message text, with explicit switch handling.
pub fn detect(text: &str, profile: Option<Language>) -> LanguageDecision {
    if let Some(lang) = explicit_switch(text) {
        return LanguageDecision {
            language: lang,
            source: LanguageSource::ExplicitSwitch,
            explicit: true,
        };
    }

    let (arabic, latin) = script_counts(text);
    if arabic > 0 && (arabic >= latin || latin == 0) {
        return LanguageDecision {
            language: Language::Dari,
            source: LanguageSource::MessageText,
            explicit: false,
        };
    }
    if latin > 0 && arabic == 0 {
        return LanguageDecision {
            language: Language::English,
            source: LanguageSource::MessageText,
            explicit: false,
        };
    }
    if let Some(lang) = profile {
        return LanguageDecision {
            language: lang,
            source: LanguageSource::Profile,
            explicit: false,
        };
    }
    LanguageDecision {
        language: Language::Dari,
        source: LanguageSource::Default,
        explicit: false,
    }
}

/// Detect an explicit request to switch reply language.
///
/// Keep this narrow: only phrases that clearly talk about the language of the
/// conversation, not a sentence that merely contains the word "English".
pub fn explicit_switch(text: &str) -> Option<Language> {
    let lower = text.to_lowercase();
    let normalized = crate::dates::normalize_fa(text);

    let english_phrases = [
        "talk in english",
        "speak english",
        "reply in english",
        "answer in english",
        "respond in english",
        "in english please",
        "english please",
        "switch to english",
        "use english",
    ];
    if english_phrases.iter().any(|p| lower.contains(p)) {
        return Some(Language::English);
    }

    let dari_phrases = [
        "به انگلیسی",
        "انگلیسی صحبت",
        "انگلیسی جواب",
        "انگلیسی پاسخ",
        "به دری",
        "دری صحبت",
        "دری جواب",
        "دری پاسخ",
        "فارسی صحبت",
        "فارسی جواب",
        "فارسی پاسخ",
    ];
    if dari_phrases
        .iter()
        .any(|p| normalized.contains(&crate::dates::normalize_fa(p)))
    {
        // The user named a language; decide which one.
        if normalized.contains(&crate::dates::normalize_fa("انگلیسی")) {
            return Some(Language::English);
        }
        return Some(Language::Dari);
    }

    None
}

fn script_counts(text: &str) -> (usize, usize) {
    let mut arabic = 0;
    let mut latin = 0;
    for c in text.chars() {
        match c as u32 {
            0x0600..=0x06FF
            | 0x0750..=0x077F
            | 0x08A0..=0x08FF
            | 0xFB50..=0xFDFF
            | 0xFE70..=0xFEFF => arabic += 1,
            _ if c.is_ascii_alphabetic() => latin += 1,
            _ => {}
        }
    }
    (arabic, latin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_message_gets_english_even_with_dari_profile() {
        let d = detect("What are today's expenses?", Some(Language::Dari));
        assert_eq!(d.language, Language::English);
        assert_eq!(d.source, LanguageSource::MessageText);
    }

    #[test]
    fn dari_message_gets_dari_even_with_english_profile() {
        let d = detect("مصارف امروز را نشان بده", Some(Language::English));
        assert_eq!(d.language, Language::Dari);
        assert_eq!(d.source, LanguageSource::MessageText);
    }

    #[test]
    fn mixed_message_uses_dari_when_arabic_script_is_present() {
        let d = detect("مصارف fuel امروز", Some(Language::English));
        assert_eq!(d.language, Language::Dari);
    }

    #[test]
    fn explicit_switch_to_english() {
        let d = detect("Please talk in English", Some(Language::Dari));
        assert_eq!(d.language, Language::English);
        assert!(d.explicit);
    }

    #[test]
    fn explicit_switch_to_dari() {
        let d = detect("لطفاً به دری جواب بده", Some(Language::English));
        assert_eq!(d.language, Language::Dari);
        assert!(d.explicit);
    }

    #[test]
    fn no_script_uses_profile() {
        let d = detect("12345", Some(Language::English));
        assert_eq!(d.language, Language::English);
        assert_eq!(d.source, LanguageSource::Profile);
    }

    #[test]
    fn no_signal_and_no_profile_defaults_to_dari() {
        let d = detect("12345", None);
        assert_eq!(d.language, Language::Dari);
        assert_eq!(d.source, LanguageSource::Default);
    }
}
