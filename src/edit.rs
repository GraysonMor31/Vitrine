//! The words in a text box, with a caret and a selection. No Windows calls.

/// Undo steps kept.
const UNDO: usize = 100;

#[derive(Default)]
pub struct Editor {
    text: String,
    /// Byte positions, always on a character boundary. They are equal when
    /// nothing is selected.
    caret: usize,
    anchor: usize,
    /// The first half of a character that arrives in two.
    half: Option<u16>,
    undo: Vec<(String, usize)>,
    /// Whether the last change was typing, which undoes a word at a time.
    typing: bool,
}

/// Where a key moves the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

impl Editor {
    /// Holding `text`, with the caret after it.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let end = text.len();
        Self { text, caret: end, anchor: end, ..Default::default() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The selected range, empty when nothing is.
    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    pub fn selected(&self) -> &str {
        let (start, end) = self.selection();
        &self.text[start..end]
    }

    /// Puts the caret at a byte position; `extend` keeps the other end of the
    /// selection where it is.
    pub fn place(&mut self, at: usize, extend: bool) {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        self.caret = at;
        if !extend {
            self.anchor = at;
        }
        self.typing = false;
    }

    fn before(&self, at: usize) -> usize {
        self.text[..at].char_indices().next_back().map_or(0, |(start, _)| start)
    }

    fn after(&self, at: usize) -> usize {
        self.text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
    }

    /// The start of the word before `at`.
    fn word_before(&self, at: usize) -> usize {
        let head = self.text[..at].trim_end();
        head.char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(start, c)| start + c.len_utf8())
    }

    /// The start of the word after the one at `at`.
    fn word_after(&self, at: usize) -> usize {
        let tail = &self.text[at..];
        let past_word = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let rest = &tail[past_word..];
        let past_space = rest.find(|c: char| !c.is_whitespace()).unwrap_or(rest.len());
        at + past_word + past_space
    }

    pub fn go(&mut self, way: Go, extend: bool) {
        let (start, end) = self.selection();
        // An arrow with a selection goes to that end of it.
        let held = !extend && start != end;
        let at = match way {
            Go::Left if held => start,
            Go::Right if held => end,
            Go::Left => self.before(self.caret),
            Go::Right => self.after(self.caret),
            Go::WordLeft => self.word_before(self.caret),
            Go::WordRight => self.word_after(self.caret),
            Go::Start => 0,
            Go::End => self.text.len(),
        };
        self.place(at, extend);
    }

    pub fn select_all(&mut self) {
        self.place(self.text.len(), false);
        self.anchor = 0;
    }

    fn remember(&mut self) {
        if self.undo.len() == UNDO {
            self.undo.remove(0);
        }
        self.undo.push((self.text.clone(), self.caret));
    }

    fn replace(&mut self, start: usize, end: usize, with: &str) {
        self.text.replace_range(start..end, with);
        self.caret = start + with.len();
        self.anchor = self.caret;
    }

    /// Puts `words` where the selection is.
    pub fn insert(&mut self, words: &str) {
        let (start, end) = self.selection();
        if words.is_empty() && start == end {
            return;
        }
        let letter = words.chars().count() == 1 && !words.starts_with(char::is_whitespace);
        if !(letter && self.typing && start == end) {
            self.remember();
        }
        self.replace(start, end, words);
        self.typing = letter;
    }

    /// Takes one half of a character as the keyboard sends them.
    pub fn unit(&mut self, unit: u16) {
        if (0xd800..0xdc00).contains(&unit) {
            self.half = Some(unit);
            return;
        }
        let units = [self.half.take().unwrap_or(0), unit];
        let units = if units[0] == 0 { &units[1..] } else { &units[..] };
        if let Ok(words) = String::from_utf16(units) {
            self.insert(&words);
        }
    }

    /// Deletes the selection, or else from the caret to `to`.
    fn erase(&mut self, to: usize) {
        let (mut start, mut end) = self.selection();
        if start == end {
            (start, end) = (self.caret.min(to), self.caret.max(to));
        }
        if start == end {
            return;
        }
        self.remember();
        self.replace(start, end, "");
        self.typing = false;
    }

    pub fn backspace(&mut self, word: bool) {
        let at = self.caret;
        self.erase(if word { self.word_before(at) } else { self.before(at) });
    }

    pub fn delete(&mut self, word: bool) {
        let at = self.caret;
        self.erase(if word { self.word_after(at) } else { self.after(at) });
    }

    /// Takes the selected words out.
    pub fn cut(&mut self) -> String {
        let words = self.selected().to_string();
        if !words.is_empty() {
            self.erase(self.caret);
        }
        words
    }

    pub fn undo(&mut self) {
        if let Some((text, caret)) = self.undo.pop() {
            self.text = text;
            self.place(caret, false);
        }
    }

    /// Empties the box, returning what was in it.
    pub fn take(&mut self) -> String {
        std::mem::take(self).text
    }

    /// How many UTF-16 units come before a byte position, as Windows counts.
    pub fn units(&self, at: usize) -> u32 {
        self.text[..at].encode_utf16().count() as u32
    }

    /// The byte position `units` UTF-16 units in.
    pub fn byte(&self, units: u32) -> usize {
        let mut passed = 0;
        for (at, c) in self.text.char_indices() {
            if passed >= units {
                return at;
            }
            passed += c.len_utf16() as u32;
        }
        self.text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(words: &str) -> Editor {
        let mut editor = Editor::default();
        words.encode_utf16().for_each(|unit| editor.unit(unit));
        editor
    }

    #[test]
    fn typing_keeps_characters_that_arrive_in_two_halves_whole() {
        let mut editor = typed("a😀é");
        assert_eq!(editor.text(), "a😀é");
        editor.go(Go::Left, false);
        editor.backspace(false);
        assert_eq!(editor.text(), "aé");
        assert_eq!(editor.units(editor.caret()), 1);
    }

    #[test]
    fn a_selection_is_replaced_and_undone() {
        let mut editor = typed("one two");
        editor.go(Go::WordLeft, true);
        assert_eq!(editor.selected(), "two");
        editor.insert("six");
        assert_eq!(editor.text(), "one six");
        editor.undo();
        assert_eq!(editor.text(), "one two");
    }

    #[test]
    fn typing_undoes_a_word_at_a_time() {
        let mut editor = typed("one two");
        editor.undo();
        assert_eq!(editor.text(), "one ");
        editor.undo();
        assert_eq!(editor.text(), "one");
    }

    #[test]
    fn words_are_jumped_and_deleted() {
        let mut editor = Editor::new("alpha  beta gamma");
        editor.go(Go::Start, false);
        editor.go(Go::WordRight, false);
        assert_eq!(editor.caret(), 7);
        editor.delete(true);
        assert_eq!(editor.text(), "alpha  gamma");
        editor.backspace(true);
        assert_eq!(editor.text(), "gamma");
        editor.backspace(true);
        assert_eq!(editor.text(), "gamma");
    }

    #[test]
    fn an_arrow_collapses_a_selection_to_its_end() {
        let mut editor = Editor::new("abc");
        editor.select_all();
        editor.go(Go::Left, false);
        assert_eq!(editor.selection(), (0, 0));
        assert_eq!(editor.cut(), "");
        editor.select_all();
        assert_eq!(editor.cut(), "abc");
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn positions_stay_on_character_boundaries() {
        let mut editor = Editor::new("é😀x");
        editor.place(1, false);
        assert_eq!(editor.caret(), 0);
        assert_eq!(editor.byte(1), 2);
        assert_eq!(editor.byte(3), 6);
        assert_eq!(editor.byte(99), 7);
    }
}
