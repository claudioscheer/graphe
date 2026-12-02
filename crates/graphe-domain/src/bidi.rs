//! Visual order for scripts egui draws.
//!
//! `egui` (via `epaint` / `harfrust`) shapes and reorders right-to-left runs
//! natively, so Hebrew and Arabic text must stay in logical order. Isolated
//! Hebrew punctuation in otherwise LTR text is still normalized so stray marks
//! do not trigger unexpected BiDi reordering.

use std::borrow::Cow;

/// Keep RTL text in logical order for egui's native BiDi/shaping, while
/// normalizing isolated Hebrew punctuation in non-RTL text.
pub fn display_text(text: &str) -> Cow<'_, str> {
    if !text.chars().any(is_rtl_letter) && text.chars().any(is_rtl_punctuation) {
        let replaced: String = text.chars().map(normalize_rtl_punctuation).collect();
        return Cow::Owned(replaced);
    }
    Cow::Borrowed(text)
}

fn is_rtl_punctuation(ch: char) -> bool {
    matches!(
        ch,
        '\u{05BE}' | '\u{05C0}' | '\u{05C3}' | '\u{05C6}' | '\u{05F3}' | '\u{05F4}'
    )
}

fn normalize_rtl_punctuation(ch: char) -> char {
    match ch {
        '\u{05BE}' => '-',
        '\u{05C0}' => '|',
        '\u{05C3}' => ':',
        '\u{05F3}' => '\'',
        '\u{05F4}' => '"',
        _ => ch,
    }
}

fn is_rtl_letter(ch: char) -> bool {
    matches!(
        ch,
        '\u{05D0}'..='\u{05EA}'
            | '\u{05F0}'..='\u{05F2}'
            | '\u{0620}'..='\u{064A}'
            | '\u{066E}'..='\u{06D3}'
            | '\u{06D5}'
            | '\u{06EE}'..='\u{06EF}'
            | '\u{06FA}'..='\u{06FC}'
            | '\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB1D}'..='\u{FB4F}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::display_text;

    #[test]
    fn hebrew_stays_in_logical_order_with_points_on_their_letters() {
        let word = "אֱלֹהִים";
        let shown = display_text(word);
        assert_eq!(shown.as_ref(), word);
    }

    #[test]
    fn latin_around_a_hebrew_word_stays_in_logical_order() {
        let text = "H430 אֱלֹהִים plural";
        assert_eq!(display_text(text).as_ref(), text);
        assert_eq!(display_text("elohim").as_ref(), "elohim");
    }

    #[test]
    fn isolated_maqaf_in_latin_text_normalizes_to_hyphen() {
        let text = "6:48־; 12:2529־. A seriedade da apostasia";
        let shown = display_text(text);
        assert_eq!(shown.as_ref(), "6:48-; 12:2529-. A seriedade da apostasia");
    }

    #[test]
    fn hebrew_phrase_preserves_maqaf_in_logical_order() {
        let text = "אֵת־הַשָּׁמַיִם";
        let shown = display_text(text);
        assert_eq!(shown.as_ref(), text);
        assert!(shown.contains('־'), "Hebrew run preserves maqaf: {shown}");
    }
}
