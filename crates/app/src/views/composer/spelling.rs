use std::ops::Range;

use app_base::{spell_check, theme};
use gpui_kit::component::input::{TextDecoration, TextDecorationCollection, TextareaMode};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::*;
use serde::Deserialize;
use teams_core::{Draft, LineKind, MarkKind};

use crate::i18n::tr;

#[derive(Action, Clone, PartialEq, Eq, Deserialize)]
#[action(namespace = composer, no_json)]
pub struct ReplaceMisspelling {
    pub range: Range<usize>,
    pub word: String,
    pub replacement: String,
}

#[derive(Action, Clone, PartialEq, Eq, Deserialize)]
#[action(namespace = composer, no_json)]
pub struct IgnoreSpelling {
    pub word: String,
}

#[derive(Action, Clone, PartialEq, Eq, Deserialize)]
#[action(namespace = composer, no_json)]
pub struct LearnSpelling {
    pub word: String,
}

pub struct Spelling {
    decorations: TextDecorationCollection<TextareaMode>,
    checked_text: Option<String>,
    found: Vec<Range<usize>>,
    flagged: Vec<Range<usize>>,
    shown: Vec<Range<usize>>,
}

impl Spelling {
    pub fn new(decorations: TextDecorationCollection<TextareaMode>) -> Self {
        Spelling {
            decorations,
            checked_text: None,
            found: Vec::new(),
            flagged: Vec::new(),
            shown: Vec::new(),
        }
    }

    pub fn refresh(
        &mut self,
        text: &str,
        skipped: &[Range<usize>],
        typing_at: Option<usize>,
        cx: &mut App,
    ) {
        if !spell_check::is_available() {
            return;
        }
        let text_changed = self.checked_text.as_deref() != Some(text);
        if text_changed {
            self.found = spell_check::misspelled(text);
            self.checked_text = Some(text.to_owned());
        }
        self.flagged = flagged(&self.found, skipped);
        let shown = shown(&self.flagged, typing_at);
        if text_changed || shown != self.shown {
            self.decorations.set(decorations(&shown), cx);
            self.shown = shown;
        }
    }

    pub fn forget(&mut self) {
        self.checked_text = None;
    }

    pub fn misspelling_at(&self, offset: usize) -> Option<Range<usize>> {
        self.flagged
            .iter()
            .find(|range| range.start <= offset && offset <= range.end)
            .cloned()
    }
}

pub fn skipped_ranges(
    draft: &Draft,
    tokens: impl Iterator<Item = Range<usize>>,
) -> Vec<Range<usize>> {
    let marks = draft
        .marks()
        .iter()
        .filter(|mark| matches!(mark.kind, MarkKind::Code | MarkKind::Link(_)))
        .map(|mark| mark.range.clone());
    let code_lines = draft
        .line_ranges()
        .into_iter()
        .zip(draft.lines())
        .filter(|(_, kind)| matches!(kind, LineKind::Code(_)))
        .map(|(range, _)| range);
    marks.chain(code_lines).chain(tokens).collect()
}

fn flagged(found: &[Range<usize>], skipped: &[Range<usize>]) -> Vec<Range<usize>> {
    found
        .iter()
        .filter(|range| {
            !skipped
                .iter()
                .any(|skip| skip.start < range.end && range.start < skip.end)
        })
        .cloned()
        .collect()
}

fn shown(flagged: &[Range<usize>], typing_at: Option<usize>) -> Vec<Range<usize>> {
    flagged
        .iter()
        .filter(|range| Some(range.end) != typing_at)
        .cloned()
        .collect()
}

fn decorations(ranges: &[Range<usize>]) -> Vec<TextDecoration> {
    ranges
        .iter()
        .map(|range| {
            TextDecoration::new(
                range.clone(),
                HighlightStyle {
                    underline: Some(UnderlineStyle {
                        color: Some(theme::red()),
                        thickness: px(1.),
                        wavy: true,
                    }),
                    ..Default::default()
                },
            )
        })
        .collect()
}

pub fn menu(menu: NativeMenu, text: &str, range: Range<usize>) -> NativeMenu {
    let Some(word) = text.get(range.clone()).map(str::to_owned) else {
        return menu;
    };
    let guesses = spell_check::guesses(text, range.clone());
    let mut menu = menu;
    if guesses.is_empty() {
        menu = menu.menu_with_disabled(
            tr("composer.spelling.no_guesses"),
            true,
            Box::new(IgnoreSpelling { word: word.clone() }),
        );
    }
    for guess in guesses {
        menu = menu.menu(
            guess.clone(),
            Box::new(ReplaceMisspelling {
                range: range.clone(),
                word: word.clone(),
                replacement: guess,
            }),
        );
    }
    menu.separator()
        .menu(
            tr("composer.spelling.ignore"),
            Box::new(IgnoreSpelling { word: word.clone() }),
        )
        .menu(
            tr("composer.spelling.learn"),
            Box::new(LearnSpelling { word }),
        )
}

#[cfg(test)]
mod tests {
    use super::{flagged, shown};

    #[test]
    fn skipped_ranges_hide_overlapping_misspellings() {
        let found = vec![0..4, 10..14, 20..24];
        assert_eq!(flagged(&found, &[9..12, 24..30]), vec![0..4, 20..24]);
    }

    #[test]
    fn the_word_being_typed_is_not_underlined_yet() {
        let flagged = vec![0..4, 10..14];
        assert_eq!(shown(&flagged, Some(14)), vec![0..4]);
        assert_eq!(shown(&flagged, Some(15)), vec![0..4, 10..14]);
        assert_eq!(shown(&flagged, None), vec![0..4, 10..14]);
    }
}
