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

/// True when `text` contains any Hebrew letter, mark, or presentation form.
pub fn contains_hebrew(text: &str) -> bool {
    text.chars().any(is_hebrew_char)
}

/// Split `text` into contiguous `(slice, is_hebrew)` runs so Hebrew phrases
/// can use a dedicated Hebrew font while keeping multi-word RTL runs intact.
pub fn split_script_runs(text: &str) -> Vec<(&str, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    if !contains_hebrew(text) {
        return vec![(text, false)];
    }
    let mut runs = Vec::new();
    let mut start = 0usize;
    let mut in_hebrew = false;
    let mut idx = 0usize;
    let bytes = text.as_bytes();
    while idx < text.len() {
        let ch = text[idx..].chars().next().expect("valid char boundary");
        let ch_len = ch.len_utf8();
        if is_hebrew_char(ch) {
            if !in_hebrew && idx > start {
                runs.push((&text[start..idx], false));
                start = idx;
            }
            in_hebrew = true;
            idx += ch_len;
        } else if in_hebrew && is_hebrew_connector(ch) {
            // Keep spaces/punctuation between Hebrew words inside the same RTL run.
            let mut lookahead = idx + ch_len;
            let mut followed_by_hebrew = false;
            while lookahead < text.len() {
                let next = text[lookahead..]
                    .chars()
                    .next()
                    .expect("valid char boundary");
                if is_hebrew_char(next) {
                    followed_by_hebrew = true;
                    break;
                }
                if !is_hebrew_connector(next) {
                    break;
                }
                lookahead += next.len_utf8();
            }
            if followed_by_hebrew {
                idx = lookahead;
            } else {
                runs.push((&text[start..idx], true));
                start = idx;
                in_hebrew = false;
                idx += ch_len;
            }
        } else {
            if in_hebrew && idx > start {
                runs.push((&text[start..idx], true));
                start = idx;
            }
            in_hebrew = false;
            idx += ch_len;
        }
    }
    let _ = bytes;
    if start < text.len() {
        runs.push((&text[start..], in_hebrew));
    }
    runs
}

fn is_hebrew_char(ch: char) -> bool {
    matches!(ch, '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}')
}

fn is_hebrew_connector(ch: char) -> bool {
    ch == ' ' || ch == '\u{05BE}' || ch == '\u{05C3}' || matches!(ch, ',' | '.' | ';' | ':' | '-')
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

    #[test]
    fn splits_mixed_latin_and_hebrew_while_keeping_hebrew_phrases_together() {
        let runs = super::split_script_runs("H0430 בְּרֵאשִׁית בָּרָא ’elohiym");
        assert_eq!(
            runs,
            vec![
                ("H0430 ", false),
                ("בְּרֵאשִׁית בָּרָא", true),
                (" ’elohiym", false),
            ]
        );
    }
}
