use std::ops::Range;

pub const MAX_GUESSES: usize = 6;

pub fn is_available() -> bool {
    cfg!(target_os = "macos")
}

pub fn misspelled(text: &str) -> Vec<Range<usize>> {
    if !is_available() || text.trim().is_empty() {
        return Vec::new();
    }
    let found = platform::misspelled(text);
    if found.is_empty() {
        return found;
    }
    let offsets = byte_offsets(text);
    found
        .into_iter()
        .filter_map(|range| byte_range(&offsets, range))
        .filter(|range| !range.is_empty())
        .collect()
}

pub fn guesses(text: &str, range: Range<usize>) -> Vec<String> {
    match utf16_range(text, range) {
        Some(range) => platform::guesses(text, range)
            .into_iter()
            .take(MAX_GUESSES)
            .collect(),
        None => Vec::new(),
    }
}

pub fn learn(word: &str) {
    platform::learn(word);
}

pub fn ignore(word: &str) {
    platform::ignore(word);
}

fn byte_offsets(text: &str) -> Vec<Option<usize>> {
    let mut offsets = Vec::with_capacity(text.len() + 1);
    for (byte, character) in text.char_indices() {
        offsets.push(Some(byte));
        if character.len_utf16() == 2 {
            offsets.push(None);
        }
    }
    offsets.push(Some(text.len()));
    offsets
}

fn byte_range(offsets: &[Option<usize>], range: Range<usize>) -> Option<Range<usize>> {
    Some(offsets.get(range.start).copied().flatten()?..offsets.get(range.end).copied().flatten()?)
}

fn utf16_offset(text: &str, byte: usize) -> Option<usize> {
    text.is_char_boundary(byte)
        .then(|| text[..byte].encode_utf16().count())
}

fn utf16_range(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    Some(utf16_offset(text, range.start)?..utf16_offset(text, range.end)?)
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ops::Range;
    use std::sync::OnceLock;

    use objc2_app_kit::NSSpellChecker;
    use objc2_foundation::{NSRange, NSString, NSTextCheckingType};

    fn document_tag() -> isize {
        static TAG: OnceLock<isize> = OnceLock::new();
        *TAG.get_or_init(NSSpellChecker::uniqueSpellDocumentTag)
    }

    pub fn misspelled(text: &str) -> Vec<Range<usize>> {
        let checker = NSSpellChecker::sharedSpellChecker();
        let string = NSString::from_str(text);
        let results = unsafe {
            checker.checkString_range_types_options_inSpellDocumentWithTag_orthography_wordCount(
                &string,
                NSRange::new(0, string.length()),
                NSTextCheckingType::Spelling.bits(),
                None,
                document_tag(),
                None,
                std::ptr::null_mut(),
            )
        };
        results
            .iter()
            .filter(|result| result.resultType() == NSTextCheckingType::Spelling)
            .map(|result| {
                let range = result.range();
                range.location..range.location + range.length
            })
            .collect()
    }

    pub fn guesses(text: &str, range: Range<usize>) -> Vec<String> {
        let checker = NSSpellChecker::sharedSpellChecker();
        let string = NSString::from_str(text);
        checker
            .guessesForWordRange_inString_language_inSpellDocumentWithTag(
                NSRange::new(range.start, range.end - range.start),
                &string,
                None,
                document_tag(),
            )
            .map(|guesses| guesses.iter().map(|guess| guess.to_string()).collect())
            .unwrap_or_default()
    }

    pub fn learn(word: &str) {
        NSSpellChecker::sharedSpellChecker().learnWord(&NSString::from_str(word));
    }

    pub fn ignore(word: &str) {
        NSSpellChecker::sharedSpellChecker()
            .ignoreWord_inSpellDocumentWithTag(&NSString::from_str(word), document_tag());
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::ops::Range;

    pub fn misspelled(_: &str) -> Vec<Range<usize>> {
        Vec::new()
    }

    pub fn guesses(_: &str, _: Range<usize>) -> Vec<String> {
        Vec::new()
    }

    pub fn learn(_: &str) {}

    pub fn ignore(_: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_map_to_byte_offsets() {
        let text = "héllo 👋 wörld";
        let offsets = byte_offsets(text);
        assert_eq!(offsets.len(), 15);
        assert_eq!(offsets[0], Some(0));
        assert_eq!(offsets[6], Some(7));
        assert_eq!(offsets[7], None);
        assert_eq!(offsets[8], Some(11));
        assert_eq!(offsets[14], Some(text.len()));
        assert_eq!(byte_range(&offsets, 6..15), None);
    }

    #[test]
    fn byte_ranges_round_trip_through_utf16() {
        let text = "café 👋 teh";
        let word = text.rfind("teh").unwrap();
        let range = word..word + 3;
        let utf16 = utf16_range(text, range.clone()).unwrap();
        assert_eq!(utf16, 8..11);
        assert_eq!(byte_range(&byte_offsets(text), utf16), Some(range));
        assert_eq!(utf16_range(text, 4..5), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_flags_a_misspelled_word_and_offers_guesses() {
        let text = "This sentense has one mistake";
        let found = misspelled(text);
        assert_eq!(found, vec![5..13]);
        assert!(!guesses(text, 5..13).is_empty());
        assert!(misspelled("   ").is_empty());
    }
}
