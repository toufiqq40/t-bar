//! Single-line text field logic (editing, caret position, select-all, input filters).
//! Pure Rust so it is unit-tested; drawing the caret/selection happens in Direct2D.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Any printable character (paths, names, args).
    Text,
    /// Digits plus at most one `.` or `,` (for the Playtime in hours box).
    Number,
}

pub const MAX_FIELD_CHARS: usize = 2048;

#[derive(Debug, Clone)]
pub struct TextField {
    pub text: String,
    /// Byte index into `text`, always on a character boundary.
    pub cursor: usize,
    /// When true, the whole value is highlighted and typing replaces it.
    pub selected_all: bool,
    pub filter: Filter,
}

impl TextField {
    pub fn new(text: impl Into<String>, filter: Filter) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self { text, cursor, selected_all: false, filter }
    }

    /// Called when focus lands on this field: next keystroke replaces content.
    pub fn focus(&mut self) {
        self.selected_all = true;
    }

    pub fn blur(&mut self) {
        self.selected_all = false;
        self.cursor = self.text.len();
    }

    fn replace_all(&mut self, new_text: String) {
        self.text = new_text;
        self.cursor = self.text.len();
        self.selected_all = false;
    }

    fn insert_filtered(&mut self, input: &str) {
        let accepts_any = match self.filter {
            Filter::Text => input.chars().any(|c| !c.is_control()),
            Filter::Number => input.chars().any(|c| c.is_ascii_digit() || c == '.' || c == ','),
        };
        if !accepts_any {
            return;
        }
        if self.selected_all {
            self.text.clear();
            self.cursor = 0;
            self.selected_all = false;
        }
        let mut char_count = self.text.chars().count();
        if char_count >= MAX_FIELD_CHARS {
            return;
        }
        let mut has_dot = matches!(self.filter, Filter::Number) && self.text.contains('.');
        let mut buf = String::with_capacity(input.len().min((MAX_FIELD_CHARS - char_count) * 4));
        for c in input.chars() {
            if char_count >= MAX_FIELD_CHARS {
                break;
            }
            match self.filter {
                Filter::Text => {
                    if c.is_control() {
                        continue;
                    }
                    buf.push(c);
                    char_count += 1;
                }
                Filter::Number => match c {
                    '0'..='9' => {
                        buf.push(c);
                        char_count += 1;
                    }
                    '.' | ',' if !has_dot => {
                        buf.push('.');
                        has_dot = true;
                        char_count += 1;
                    }
                    _ => {}
                },
            }
        }
        if !buf.is_empty() {
            self.text.insert_str(self.cursor, &buf);
            self.cursor += buf.len();
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        self.insert_filtered(s);
    }

    pub fn insert_char(&mut self, c: char) {
        let mut b = [0u8; 4];
        self.insert_filtered(c.encode_utf8(&mut b));
    }

    pub fn backspace(&mut self) {
        if self.selected_all {
            self.replace_all(String::new());
            return;
        }
        if self.cursor > 0 {
            let prev = self.text[..self.cursor].chars().next_back().map(char::len_utf8).unwrap_or(0);
            self.text.drain((self.cursor - prev)..self.cursor);
            self.cursor -= prev;
        }
    }

    pub fn delete(&mut self) {
        if self.selected_all {
            self.replace_all(String::new());
            return;
        }
        if self.cursor < self.text.len() {
            let next = self.text[self.cursor..].chars().next().map(char::len_utf8).unwrap_or(0);
            self.text.drain(self.cursor..(self.cursor + next));
        }
    }

    pub fn move_left(&mut self) {
        self.selected_all = false;
        if self.cursor > 0 {
            let prev = self.text[..self.cursor].chars().next_back().map(char::len_utf8).unwrap_or(0);
            self.cursor -= prev;
        }
    }

    pub fn move_right(&mut self) {
        self.selected_all = false;
        if self.cursor < self.text.len() {
            let next = self.text[self.cursor..].chars().next().map(char::len_utf8).unwrap_or(0);
            self.cursor += next;
        }
    }

    pub fn home(&mut self) {
        self.selected_all = false;
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.selected_all = false;
        self.cursor = self.text.len();
    }

    pub fn select_all(&mut self) {
        self.selected_all = true;
    }

    /// Position of the cursor in UTF-16 code units (what DirectWrite expects).
    pub fn cursor_utf16(&self) -> u32 {
        self.text[..self.cursor].encode_utf16().count() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Set cursor from a DirectWrite UTF-16 offset.
    pub fn set_cursor_utf16(&mut self, pos: u32) {
        self.selected_all = false;
        let mut u16_seen = 0u32;
        for (byte_idx, ch) in self.text.char_indices() {
            if u16_seen >= pos {
                self.cursor = byte_idx;
                return;
            }
            u16_seen += ch.len_utf16() as u32;
            if u16_seen > pos {
                // Click landed inside a surrogate pair: snap to start of char.
                self.cursor = byte_idx;
                return;
            }
            if u16_seen == pos {
                self.cursor = byte_idx + ch.len_utf8();
                return;
            }
        }
        self.cursor = self.text.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_typing_and_editing() {
        let mut t = TextField::new("", Filter::Text);
        t.insert_str("Halo");
        assert_eq!(t.text, "Halo");
        assert_eq!(t.cursor, 4);
        t.move_left();
        t.insert_char('!');
        assert_eq!(t.text, "Hal!o");
        t.backspace();
        assert_eq!(t.text, "Halo");
        t.home();
        t.delete();
        assert_eq!(t.text, "alo");
        t.end();
        assert_eq!(t.cursor, 3);
    }

    #[test]
    fn focus_replaces_on_next_keystroke_but_arrow_keeps() {
        let mut t = TextField::new("0.0", Filter::Number);
        t.focus();
        t.insert_char('2');
        assert_eq!(t.text, "2");
        t.focus();
        t.move_left();
        assert!(!t.selected_all);
        assert_eq!(t.text, "2", "arrow key only moved caret, nothing deleted");
    }

    #[test]
    fn select_all_backspace_clears() {
        let mut t = TextField::new("abc", Filter::Text);
        t.select_all();
        t.backspace();
        assert_eq!(t.text, "");
        assert_eq!(t.cursor, 0);
    }

    #[test]
    fn unicode_carets_stay_on_boundaries() {
        // "a" = 1 byte, "😀" = 4 bytes, "é" = 2 bytes -> 7 bytes total.
        let mut t = TextField::new("a😀é", Filter::Text);
        assert_eq!(t.text.len(), 7);
        t.move_left();
        assert_eq!(t.cursor, 5, "cursor sits before 'é'");
        t.move_left();
        assert_eq!(t.cursor, 1, "cursor sits before '😀' (after 'a')");
        t.delete();
        assert_eq!(t.text, "aé");
        t.move_right();
        assert_eq!(t.cursor, 3);
        t.insert_char('😀');
        assert_eq!(t.text, "aé😀");
        t.backspace();
        assert_eq!(t.text, "aé");
        // UTF-16 offsets for DirectWrite
        let mut u = TextField::new("a😀", Filter::Text);
        u.end();
        assert_eq!(u.cursor_utf16(), 3, "'a' (1) + emoji surrogate pair (2) = 3");
    }

    #[test]
    fn paste_strips_newlines_and_controls() {
        let mut t = TextField::new("", Filter::Text);
        t.insert_str("hello\nworld\t!\u{0007}");
        assert_eq!(t.text, "helloworld!");
    }

    #[test]
    fn number_filter() {
        let mut t = TextField::new("", Filter::Number);
        t.insert_str("abc12.5");
        assert_eq!(t.text, "12.5");
        t.insert_char('.');
        assert_eq!(t.text, "12.5", "a second dot is ignored");
        t.insert_str(",7");
        assert_eq!(t.text, "12.57", "digits after an ignored comma still type normally");
        let mut t2 = TextField::new("", Filter::Number);
        t2.insert_str("1,5");
        assert_eq!(t2.text, "1.5", "comma decimal becomes a dot");
    }

    #[test]
    fn cursor_from_utf16_offsets() {
        let mut t = TextField::new("a😀bc", Filter::Text);
        t.set_cursor_utf16(0);
        assert_eq!(t.cursor, 0);
        t.set_cursor_utf16(1);
        assert_eq!(t.cursor, 1);
        t.set_cursor_utf16(3);
        assert_eq!(t.cursor, 5, "after emoji (5 bytes in)");
        t.set_cursor_utf16(2); // middle of surrogate pair -> snap to start
        assert_eq!(t.cursor, 1);
        t.set_cursor_utf16(999);
        assert_eq!(t.cursor, t.text.len());
    }

    #[test]
    fn max_length_is_capped() {
        let mut t = TextField::new("", Filter::Text);
        t.insert_str(&"x".repeat(MAX_FIELD_CHARS + 50));
        assert_eq!(t.text.chars().count(), MAX_FIELD_CHARS);
    }
}
