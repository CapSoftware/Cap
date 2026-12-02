//! Editing a file name template as text with tokens in it. Each `%` code is
//! one unit: the caret steps over it, Backspace removes it whole, and it can
//! be dragged to another place. The template string stays the single source
//! of truth, so typing `%y` by hand turns into a token too.

use std::ops::Range;

use super::naming::Token;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// Literal text, including `%%` and unknown codes.
    Text(Range<usize>),
    Token(Range<usize>, Token),
}

impl Piece {
    pub fn range(&self) -> Range<usize> {
        match self {
            Self::Text(range) | Self::Token(range, _) => range.clone(),
        }
    }
}

fn token_at(text: &str, at: usize) -> Option<Token> {
    let rest = text.get(at..)?;
    let mut chars = rest.chars();
    if chars.next()? != '%' {
        return None;
    }
    let next = chars.next()?;
    Token::ALL
        .into_iter()
        .find(|token| token.code().chars().nth(1) == Some(next))
}

/// The template split into literal runs and tokens, by byte range.
pub fn pieces(text: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut text_start = 0;
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with("%%") {
            at += 2;
            continue;
        }
        if let Some(token) = token_at(text, at) {
            if text_start < at {
                out.push(Piece::Text(text_start..at));
            }
            out.push(Piece::Token(at..at + 2, token));
            at += 2;
            text_start = at;
            continue;
        }
        at += text[at..].chars().next().map_or(1, char::len_utf8);
    }
    if text_start < text.len() {
        out.push(Piece::Text(text_start..text.len()));
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateEdit {
    pub text: String,
    /// Byte offset; always on a character boundary and never inside a token.
    pub caret: usize,
}

impl TemplateEdit {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let caret = text.len();
        Self { text, caret }
    }

    /// Every place the caret may stand, in order.
    pub fn stops(&self) -> Vec<usize> {
        let mut stops = vec![0];
        for piece in pieces(&self.text) {
            match piece {
                Piece::Token(range, _) => stops.push(range.end),
                Piece::Text(range) => {
                    let slice = &self.text[range.clone()];
                    stops.extend(
                        slice
                            .char_indices()
                            .skip(1)
                            .map(|(offset, _)| range.start + offset),
                    );
                    stops.push(range.end);
                }
            }
        }
        stops.dedup();
        stops
    }

    /// The nearest stop at or before `at`.
    pub fn snap(&self, at: usize) -> usize {
        self.stops()
            .into_iter()
            .take_while(|stop| *stop <= at)
            .last()
            .unwrap_or(0)
    }

    pub fn set_caret(&mut self, at: usize) {
        self.caret = self.snap(at.min(self.text.len()));
    }

    pub fn insert(&mut self, text: &str) {
        let at = self.snap(self.caret);
        self.text.insert_str(at, text);
        self.caret = at + text.len();
        self.caret = self.snap(self.caret);
    }

    pub fn insert_token_at(&mut self, token: Token, at: usize) {
        self.caret = self.snap(at.min(self.text.len()));
        self.insert(token.code());
    }

    pub fn backspace(&mut self) {
        let stops = self.stops();
        let Some(index) = stops.iter().position(|stop| *stop == self.caret) else {
            return;
        };
        if index == 0 {
            return;
        }
        let from = stops[index - 1];
        self.text.replace_range(from..self.caret, "");
        self.caret = from;
    }

    pub fn delete_forward(&mut self) {
        let stops = self.stops();
        let Some(index) = stops.iter().position(|stop| *stop == self.caret) else {
            return;
        };
        if let Some(to) = stops.get(index + 1).copied() {
            self.text.replace_range(self.caret..to, "");
        }
    }

    pub fn left(&mut self) {
        let stops = self.stops();
        if let Some(index) = stops.iter().position(|stop| *stop == self.caret)
            && index > 0
        {
            self.caret = stops[index - 1];
        }
    }

    pub fn right(&mut self) {
        let stops = self.stops();
        if let Some(index) = stops.iter().position(|stop| *stop == self.caret)
            && let Some(next) = stops.get(index + 1)
        {
            self.caret = *next;
        }
    }

    pub fn home(&mut self) {
        self.caret = 0;
    }

    pub fn end(&mut self) {
        self.caret = self.text.len();
    }

    /// Moves the token at `from` so it lands at `to` (an offset in the text
    /// as it was before the move).
    pub fn move_token(&mut self, from: Range<usize>, to: usize) {
        let Some(code) = self.text.get(from.clone()).map(str::to_string) else {
            return;
        };
        if to >= from.start && to <= from.end {
            return;
        }
        self.text.replace_range(from.clone(), "");
        let to = if to > from.end { to - code.len() } else { to };
        self.caret = self.snap(to);
        self.insert(&code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_split_text_and_tokens() {
        let text = "Cap %y-%m at 100%% %q";
        let pieces = pieces(text);
        assert_eq!(
            pieces,
            vec![
                Piece::Text(0..4),
                Piece::Token(4..6, Token::Year),
                Piece::Text(6..7),
                Piece::Token(7..9, Token::Month),
                Piece::Text(9..text.len()),
            ]
        );
    }

    #[test]
    fn the_caret_steps_over_tokens() {
        let mut edit = TemplateEdit::new("a%yb");
        assert_eq!(edit.stops(), vec![0, 1, 3, 4]);
        edit.left();
        assert_eq!(edit.caret, 3);
        edit.left();
        assert_eq!(edit.caret, 1);
        edit.right();
        assert_eq!(edit.caret, 3);
        edit.set_caret(2);
        assert_eq!(edit.caret, 1, "inside a token snaps back");
        edit.home();
        assert_eq!(edit.caret, 0);
        edit.end();
        assert_eq!(edit.caret, 4);
    }

    #[test]
    fn backspace_removes_a_token_whole() {
        let mut edit = TemplateEdit::new("Cap %y");
        edit.backspace();
        assert_eq!(edit.text, "Cap ");
        edit.backspace();
        assert_eq!(edit.text, "Cap");
        edit.home();
        edit.delete_forward();
        assert_eq!(edit.text, "ap");
        let mut edit = TemplateEdit::new("%y%m");
        edit.home();
        edit.delete_forward();
        assert_eq!(edit.text, "%m");
    }

    #[test]
    fn typing_and_dropping_insert_at_the_caret() {
        let mut edit = TemplateEdit::new("Cap ");
        edit.insert_token_at(Token::Year, 4);
        assert_eq!(edit.text, "Cap %y");
        edit.insert("-");
        edit.insert_token_at(Token::Month, 99);
        assert_eq!(edit.text, "Cap %y-%m");
        edit.insert_token_at(Token::AppName, 0);
        assert_eq!(edit.text, "%aCap %y-%m");
        assert_eq!(edit.caret, 2);
        let mut typed = TemplateEdit::new("x");
        typed.insert("%");
        typed.insert("d");
        assert_eq!(pieces(&typed.text).len(), 2, "typed %d becomes a token");
        assert_eq!(typed.caret, 3);
        let mut accents = TemplateEdit::new("é");
        accents.insert_token_at(Token::Day, "é".len());
        assert_eq!(accents.text, "é%d");
    }

    #[test]
    fn tokens_can_be_dragged_within_the_field() {
        let mut edit = TemplateEdit::new("%y-%m");
        edit.move_token(0..2, 5);
        assert_eq!(edit.text, "-%m%y");
        let mut edit = TemplateEdit::new("%y-%m");
        edit.move_token(3..5, 0);
        assert_eq!(edit.text, "%m%y-");
        let mut edit = TemplateEdit::new("%y-%m");
        edit.move_token(0..2, 1);
        assert_eq!(edit.text, "%y-%m", "dropping on itself does nothing");
    }
}
