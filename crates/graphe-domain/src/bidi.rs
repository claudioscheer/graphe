//! Visual order for scripts egui draws.
//!
//! `egui` (via `epaint` / `harfrust`) shapes and reorders right-to-left runs
//! natively, so Hebrew and Arabic text must stay in logical order. Isolated
//! Hebrew punctuation in otherwise LTR text is still normalized so stray marks
//! do not trigger unexpected BiDi reordering.

use std::borrow::Cow;
use unicode_normalization::char::is_combining_mark;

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

/// Count strong right-to-left and left-to-right letters in `text`.
pub fn direction_counts(text: &str) -> (usize, usize) {
    let mut rtl = 0usize;
    let mut ltr = 0usize;
    for ch in text.chars() {
        // Rust treats many Hebrew vowel points as alphabetic.
        if is_combining_mark(ch) {
            continue;
        }
        if is_rtl_letter(ch) {
            rtl += 1;
        } else if ch.is_alphabetic() {
            ltr += 1;
        }
    }
    (rtl, ltr)
}

/// Decide paragraph direction from accumulated strong letter counts.
pub fn predominantly_rtl(rtl: usize, ltr: usize) -> bool {
    rtl > 0 && rtl >= ltr
}

/// True when `text` has strong RTL letters and at least as many RTL letters as
/// LTR letters, indicating an RTL paragraph base direction.
pub fn is_rtl_paragraph(text: &str) -> bool {
    let (rtl, ltr) = direction_counts(text);
    predominantly_rtl(rtl, ltr)
}

/// True when a verse's primary text (`Text` and `Jesus` spans) is right-to-left.
/// Strong's codes, annotations, and footnotes do not flip the verse direction.
pub fn is_rtl_verse(spans: &[crate::markup::VerseSpan]) -> bool {
    let mut rtl = 0usize;
    let mut ltr = 0usize;
    for span in spans {
        if let crate::markup::VerseSpan::Text(text) | crate::markup::VerseSpan::Jesus(text) = span {
            let (r, l) = direction_counts(text);
            rtl += r;
            ltr += l;
        }
    }
    predominantly_rtl(rtl, ltr)
}

/// Directional class of an inline run inside an RTL paragraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunDir {
    /// Contains strong RTL letters (Hebrew, Arabic, etc.).
    Rtl,
    /// Contains strong LTR letters or digits (Strong's codes, Latin, numbers).
    Ltr,
    /// Neutral separator (whitespace or punctuation without strong letters or digits).
    Neutral,
}

/// Classify an inline run for visual line reordering inside an RTL paragraph.
pub fn classify_run(text: &str) -> RunDir {
    let (rtl, ltr) = direction_counts(text);
    if rtl > 0 {
        RunDir::Rtl
    } else if ltr > 0 || text.bytes().any(|byte| byte.is_ascii_digit()) {
        RunDir::Ltr
    } else {
        RunDir::Neutral
    }
}

/// Return the visual left-to-right index order of logical runs on one line of
/// an RTL paragraph (UAX #9 base-RTL level resolution and L2 reordering).
///
/// Neutral runs strictly between two LTR runs join the LTR span (level 2) so
/// multi-word LTR phrases and references keep left-to-right word order. All
/// other neutral runs stay at the RTL paragraph level (level 1).
pub fn rtl_visual_order(dirs: &[RunDir]) -> Vec<usize> {
    let n = dirs.len();
    if n == 0 {
        return Vec::new();
    }
    let mut levels = vec![1u8; n];
    for (i, dir) in dirs.iter().enumerate() {
        if *dir == RunDir::Ltr {
            levels[i] = 2;
        }
    }
    let mut i = 0;
    while i < n {
        if dirs[i] == RunDir::Neutral {
            let start = i;
            while i < n && dirs[i] == RunDir::Neutral {
                i += 1;
            }
            let left_is_ltr = start > 0 && levels[start - 1] == 2;
            let right_is_ltr = i < n && levels[i] == 2;
            if left_is_ltr && right_is_ltr {
                for level in &mut levels[start..i] {
                    *level = 2;
                }
            }
        } else {
            i += 1;
        }
    }
    let mut order: Vec<usize> = (0..n).rev().collect();
    let mut pos = 0;
    while pos < n {
        if levels[order[pos]] == 2 {
            let start = pos;
            while pos < n && levels[order[pos]] == 2 {
                pos += 1;
            }
            order[start..pos].reverse();
        } else {
            pos += 1;
        }
    }
    order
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

    #[test]
    fn vowel_points_do_not_change_the_direction_of_genesis_2_25() {
        let verse = "וַיִּֽהְי֤וּ<S>1961</S> שְׁנֵיהֶם֙<S>8147</S> עֲרוּמִּ֔ים<S>6174</S> הָֽאָדָ֖ם<S>120</S> וְאִשְׁתּ֑וֹ<S>802</S> וְלֹ֖א<S>3808</S> יִתְבֹּשָֽׁשׁוּ׃<S>954</S>";
        for show_strongs in [false, true] {
            let (spans, _) = crate::markup::verse_spans(verse, show_strongs, "H");
            assert!(super::is_rtl_verse(&spans));
        }
        assert_eq!(super::direction_counts("וַיִּֽהְי֤וּ"), (5, 0));
        assert_eq!(super::classify_run("ִַּ"), super::RunDir::Neutral);
    }

    #[test]
    fn detects_rtl_verses_with_and_without_strongs_or_annotations() {
        use crate::markup::VerseSpan;

        let hebrew_with_strongs = vec![
            VerseSpan::Text("בְּרֵאשִׁית".into()),
            VerseSpan::Strong {
                display: "H7225".into(),
                morph: None,
                lemma: None,
            },
            VerseSpan::Text("בָּרָא".into()),
            VerseSpan::Strong {
                display: "H1254".into(),
                morph: None,
                lemma: None,
            },
            VerseSpan::Annotation {
                original: None,
                transliteration: Some("bara".into()),
                pronunciation: None,
                glosses: vec!["created".into()],
                references: vec![],
            },
            VerseSpan::Footnote("English footnote text".into()),
        ];
        assert!(super::is_rtl_verse(&hebrew_with_strongs));

        let hebrew_plain = vec![VerseSpan::Text("בְּרֵאשִׁית בָּרָא אֱלֹהִים".into())];
        assert!(super::is_rtl_verse(&hebrew_plain));

        let english_interlinear = vec![
            VerseSpan::Text("In the beginning".into()),
            VerseSpan::Strong {
                display: "H7225".into(),
                morph: None,
                lemma: None,
            },
            VerseSpan::Annotation {
                original: Some("בְּרֵאשִׁית".into()),
                transliteration: None,
                pronunciation: None,
                glosses: vec![],
                references: vec![],
            },
        ];
        assert!(!super::is_rtl_verse(&english_interlinear));
    }

    #[test]
    fn detects_rtl_paragraphs_without_flipping_ltr_paragraphs_quoting_hebrew() {
        assert!(super::is_rtl_paragraph("בְּרֵאשִׁית אָמַר רַבִּי יִצְחָק Gn 1:1"));
        assert!(!super::is_rtl_paragraph(
            "בְּרֵאשִׁית (bereshit) significa no princípio, quando Deus criou os céus."
        ));
        assert!(!super::is_rtl_paragraph("1:1"));
    }

    #[test]
    fn reorders_hebrew_with_strongs_right_to_left_keeping_strongs_attached() {
        use super::{classify_run, rtl_visual_order};

        let tokens = [
            "בְּרֵאשִׁית",
            "H7225",
            " ",
            "בָּרָא",
            "H1254",
            " ",
            "אֱלֹהִים",
            "H430",
        ];
        let dirs: Vec<_> = tokens.iter().map(|t| classify_run(t)).collect();
        let visual: Vec<&str> = rtl_visual_order(&dirs).into_iter().map(|i| tokens[i]).collect();
        assert_eq!(
            visual,
            vec![
                "H430",
                "אֱלֹהִים",
                " ",
                "H1254",
                "בָּרָא",
                " ",
                "H7225",
                "בְּרֵאשִׁית",
            ]
        );
    }

    #[test]
    fn keeps_inline_multi_word_ltr_phrases_left_to_right_inside_rtl_line() {
        use super::{classify_run, rtl_visual_order};

        let tokens = ["בְּרֵאשִׁית", " ", "Gn", " ", "1:1", " ", "אָמַר"];
        let dirs: Vec<_> = tokens.iter().map(|t| classify_run(t)).collect();
        let visual: Vec<&str> = rtl_visual_order(&dirs).into_iter().map(|i| tokens[i]).collect();
        assert_eq!(
            visual,
            vec!["אָמַר", " ", "Gn", " ", "1:1", " ", "בְּרֵאשִׁית"]
        );
    }

    #[test]
    fn keeps_adjacent_strongs_tags_in_ltr_order_left_of_their_hebrew_word() {
        use super::{classify_run, rtl_visual_order};

        let tokens = ["בָּרָא", "H1254", "H8804", " ", "אֱלֹהִים", "H430"];
        let dirs: Vec<_> = tokens.iter().map(|t| classify_run(t)).collect();
        let visual: Vec<&str> = rtl_visual_order(&dirs).into_iter().map(|i| tokens[i]).collect();
        assert_eq!(
            visual,
            vec!["H430", "אֱלֹהִים", " ", "H1254", "H8804", "בָּרָא"]
        );
    }
}
