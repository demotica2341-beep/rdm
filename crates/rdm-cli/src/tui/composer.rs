//! The prompt at the bottom: a one-line editor with history and a command
//! menu.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::command::{Spec, suggestions};

/// A one-line text field. The cursor counts characters, not bytes.
#[derive(Default, Debug)]
pub struct Input {
    pub text: String,
    pub cursor: usize,
}

impl Input {
    pub fn with(text: String) -> Self {
        let cursor = text.chars().count();
        Self { text, cursor }
    }

    fn byte(&self, char_index: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_index)
            .map_or(self.text.len(), |(i, _)| i)
    }

    /// Inserts text at the cursor. Line breaks and other control characters
    /// are dropped, so a pasted link with a trailing newline stays one line.
    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars().filter(|c| !c.is_control()) {
            let at = self.byte(self.cursor);
            self.text.insert(at, c);
            self.cursor += 1;
        }
    }

    /// Handles an editing key. Returns false for keys it doesn't use.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let len = self.text.chars().count();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('u') if ctrl => *self = Self::default(),
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = len,
            KeyCode::Char('w') if ctrl => {
                // Delete the word before the cursor.
                let chars: Vec<char> = self.text.chars().collect();
                let mut i = self.cursor;
                while i > 0 && chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                while i > 0 && !chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                let (a, b) = (self.byte(i), self.byte(self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor = i;
            }
            KeyCode::Char(c) if !ctrl => self.insert_str(&c.to_string()),
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Delete if self.cursor < len => {
                let at = self.byte(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            KeyCode::Backspace | KeyCode::Delete => {}
            _ => return false,
        }
        true
    }

    /// The part of the text that fits in `width` columns, keeping the cursor
    /// in view, and the cursor's column within it.
    pub fn view(&self, width: usize) -> (String, usize) {
        let width = width.max(1);
        let start = self.cursor.saturating_sub(width);
        let visible: String = self.text.chars().skip(start).take(width).collect();
        (visible, self.cursor - start)
    }
}

/// The prompt: an [`Input`], the lines sent before, and the command menu.
#[derive(Default)]
pub struct Composer {
    pub input: Input,
    history: Vec<String>,
    /// Position while walking back through history.
    back: Option<usize>,
    /// What was typed before walking back, restored on the way forward.
    draft: String,
    /// Highlighted menu row.
    pub menu: usize,
}

impl Composer {
    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.input.text
    }

    pub fn is_empty(&self) -> bool {
        self.input.text.is_empty()
    }

    pub fn clear(&mut self) {
        self.input = Input::default();
        self.back = None;
        self.menu = 0;
    }

    /// The command menu for what is typed now. Empty when it's closed.
    pub fn menu_items(&self) -> Vec<&'static Spec> {
        // Walking through history: a recalled `/list` must not open the
        // menu and capture the arrow keys.
        if self.back.is_some() {
            return Vec::new();
        }
        suggestions(&self.input.text)
    }

    pub fn menu_selected(&self) -> Option<&'static Spec> {
        let items = self.menu_items();
        items.get(self.menu.min(items.len().saturating_sub(1))).copied()
    }

    /// Takes the typed line and remembers it.
    pub fn take(&mut self) -> String {
        let line = std::mem::take(&mut self.input.text).trim().to_owned();
        if !line.is_empty() && self.history.last() != Some(&line) {
            self.history.push(line.clone());
        }
        self.clear();
        line
    }

    /// Fills in the highlighted command, ready for its arguments.
    pub fn complete(&mut self) {
        if let Some(s) = self.menu_selected() {
            self.input = Input::with(format!("{} ", s.name));
            self.menu = 0;
        }
    }

    pub fn up(&mut self) {
        let n = self.menu_items().len();
        if n > 0 {
            self.menu = (self.menu + n - 1) % n;
            return;
        }
        if self.history.is_empty() {
            return;
        }
        let i = match self.back {
            None => {
                self.draft = self.input.text.clone();
                self.history.len() - 1
            }
            Some(i) => i.saturating_sub(1),
        };
        self.back = Some(i);
        self.input = Input::with(self.history[i].clone());
    }

    pub fn down(&mut self) {
        let n = self.menu_items().len();
        if n > 0 {
            self.menu = (self.menu + 1) % n;
            return;
        }
        let Some(i) = self.back else { return };
        if i + 1 < self.history.len() {
            self.back = Some(i + 1);
            self.input = Input::with(self.history[i + 1].clone());
        } else {
            self.back = None;
            self.input = Input::with(std::mem::take(&mut self.draft));
        }
    }

    /// Edits the text. Typing closes history browsing and resets the menu.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let used = self.input.key(k);
        if used {
            // Editing a recalled line makes it a new draft.
            self.back = None;
            self.menu = 0;
        }
        used
    }

    pub fn paste(&mut self, s: &str) {
        self.input.insert_str(s);
        self.menu = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn input_edits_in_the_middle() {
        let mut i = Input::with("https://x/f".into());
        i.key(key(KeyCode::Left));
        i.key(key(KeyCode::Char('é')));
        assert_eq!(i.text, "https://x/éf");
        i.key(key(KeyCode::Backspace));
        i.key(key(KeyCode::Home));
        i.key(key(KeyCode::Delete));
        assert_eq!(i.text, "ttps://x/f");
        i.insert_str("h\r\n");
        assert_eq!(i.text, "https://x/f");
        i.text = "/link 3 https://x/f".into();
        i.key(key(KeyCode::End));
        i.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(i.text, "/link 3 ");
    }

    #[test]
    fn long_input_scrolls_to_the_cursor() {
        let mut i = Input::with("abcdefghij".into());
        assert_eq!(i.view(4), ("ghij".into(), 4));
        i.key(key(KeyCode::Home));
        assert_eq!(i.view(4), ("abcd".into(), 0));
    }

    #[test]
    fn history_walks_back_and_restores_the_draft() {
        let mut c = Composer::default();
        for line in ["/list", "/pause 1"] {
            c.paste(line);
            c.take();
        }
        c.paste("draft");
        c.up();
        assert_eq!(c.text(), "/pause 1");
        c.up();
        assert_eq!(c.text(), "/list");
        // A recalled command doesn't open the menu, so ↑ stays in history.
        assert!(c.menu_items().is_empty());
        c.up();
        assert_eq!(c.text(), "/list");
        c.down();
        assert_eq!(c.text(), "/pause 1");
        c.down();
        assert_eq!(c.text(), "draft");
    }

    #[test]
    fn menu_moves_and_completes() {
        let mut c = Composer::default();
        c.paste("/p");
        assert_eq!(c.menu_selected().unwrap().name, "/pause");
        c.down();
        assert_eq!(c.menu_selected().unwrap().name, "/prune");
        c.down();
        assert_eq!(c.menu_selected().unwrap().name, "/pause");
        c.up();
        c.complete();
        assert_eq!(c.text(), "/prune ");
        assert!(c.menu_items().is_empty());
    }
}
