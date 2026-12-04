//! Dialogs: centered overlay windows that capture all input until closed.
//!
//! A Dialog is a generic form (text inputs, checkboxes, an optional list and a
//! row of buttons). What happens on submit is decided by the App based on the
//! Dialog's [`DialogKind`].

use std::path::PathBuf;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

/// A single-line text input with a cursor (in chars).
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub label: String,
    pub text: String,
    pub cursor: usize,
    /// Scroll offset in chars, maintained by the renderer.
    pub scroll: usize,
}

impl Input {
    pub fn new(label: &str, text: &str) -> Self {
        Input { label: label.into(), text: text.into(), cursor: text.chars().count(), scroll: 0 }
    }

    fn byte_index(&self, char_idx: usize) -> usize {
        self.text.char_indices().nth(char_idx).map_or(self.text.len(), |(i, _)| i)
    }

    /// Returns true if the text changed.
    pub fn handle_key(&mut self, key: &KeyEvent) -> bool {
        let len = self.text.chars().count();
        let ctrl = key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER);
        match key.code {
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = len,
            KeyCode::Char('u') if ctrl => {
                self.text.clear();
                self.cursor = 0;
                return true;
            }
            KeyCode::Char(c) if !ctrl => {
                let i = self.byte_index(self.cursor);
                self.text.insert(i, c);
                self.cursor += 1;
                return true;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let i = self.byte_index(self.cursor - 1);
                self.text.remove(i);
                self.cursor -= 1;
                return true;
            }
            KeyCode::Delete if self.cursor < len => {
                let i = self.byte_index(self.cursor);
                self.text.remove(i);
                return true;
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => {}
        }
        false
    }

    /// Inserts pasted text in one step (newlines become spaces), so long
    /// pastes stay linear instead of rescanning the text for every character.
    pub fn paste(&mut self, text: &str) {
        let clean: String = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
        if clean.is_empty() {
            return;
        }
        let at = self.byte_index(self.cursor);
        self.cursor += clean.chars().count();
        self.text.insert_str(at, &clean);
    }
}

#[derive(Clone, Debug)]
pub struct Checkbox {
    pub label: String,
    pub checked: bool,
}

/// One row of a Dialog list: main text plus a dimmer detail.
#[derive(Clone, Debug)]
pub struct ListItem {
    pub text: String,
    pub detail: String,
    /// Char indices in `text` to highlight (e.g. fuzzy-match positions).
    pub highlights: Vec<usize>,
}

impl ListItem {
    pub fn new(text: impl Into<String>, detail: impl Into<String>) -> Self {
        ListItem { text: text.into(), detail: detail.into(), highlights: Vec::new() }
    }
}

#[derive(Clone, Debug, Default)]
pub struct List {
    pub items: Vec<ListItem>,
    pub selected: usize,
    pub scroll: usize,
    /// Visible rows, set by the renderer.
    pub height: usize,
}

impl List {
    pub fn set_items(&mut self, items: Vec<ListItem>) {
        self.items = items;
        self.selected = 0;
        self.scroll = 0;
    }

    pub fn move_by(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(self.items.len() - 1);
        self.keep_visible();
    }

    pub fn keep_visible(&mut self) {
        let h = self.height.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + h {
            self.scroll = self.selected + 1 - h;
        }
    }
}

/// What the App should do when the Dialog is submitted.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogKind {
    Message,
    About,
    /// Asks whether a project-defined language server command may run.
    TrustCommand(crate::config::ProjectCommand),
    /// Theme picker; `original` is restored on cancel.
    Theme {
        original: String,
    },
    OpenFile,
    SaveAs {
        tab: u64,
        then: crate::app::AfterSave,
    },
    GoToLine,
    Find,
    Replace,
    QuickOpen,
    FindInProject,
    Problems,
    Help,
    /// Unsaved changes when closing a Tab: Save / Don't Save / Cancel.
    ConfirmClose {
        tab: u64,
    },
    /// Unsaved changes when quitting without Session restore.
    ConfirmQuit,
    /// The file changed on disk while it has unsaved changes.
    ConfirmReload {
        tab: u64,
    },
    /// Unsaved work from a crashed session was found.
    Recover,
    NewFile {
        dir: PathBuf,
    },
    NewFolder {
        dir: PathBuf,
    },
    Rename {
        path: PathBuf,
    },
    Delete {
        path: PathBuf,
    },
    Definitions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogAction {
    None,
    /// Escape / Cancel / clicking outside.
    Close,
    /// A button was activated (index into `buttons`).
    Submit(usize),
    /// An input's text or a checkbox changed (for live filtering).
    Changed,
}

/// Focusable parts of a Dialog, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Input(usize),
    Check(usize),
    List,
    Button(usize),
}

pub struct Dialog {
    pub kind: DialogKind,
    pub title: String,
    pub message: Vec<String>,
    pub inputs: Vec<Input>,
    pub checks: Vec<Checkbox>,
    pub list: Option<List>,
    pub buttons: Vec<String>,
    pub focus: Focus,
    pub width: u16,
    /// Screen rect, set by the renderer (for mouse hit-testing).
    pub area: Rect,
    /// Clickable rects set by the renderer.
    pub hit_boxes: Vec<(Rect, Focus)>,
    /// First list row on screen, set by the renderer.
    pub list_area: Rect,
}

impl Dialog {
    pub fn new(kind: DialogKind, title: &str) -> Self {
        Dialog {
            kind,
            title: title.into(),
            message: Vec::new(),
            inputs: Vec::new(),
            checks: Vec::new(),
            list: None,
            buttons: vec!["OK".into()],
            focus: Focus::Button(0),
            width: 60,
            area: Rect::default(),
            hit_boxes: Vec::new(),
            list_area: Rect::default(),
        }
    }

    pub fn message(mut self, lines: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.message = lines.into_iter().map(Into::into).collect();
        self
    }

    pub fn input(mut self, label: &str, text: &str) -> Self {
        if self.inputs.is_empty() {
            self.focus = Focus::Input(0);
        }
        self.inputs.push(Input::new(label, text));
        self
    }

    pub fn check(mut self, label: &str, checked: bool) -> Self {
        self.checks.push(Checkbox { label: label.into(), checked });
        self
    }

    pub fn list(mut self, items: Vec<ListItem>) -> Self {
        let mut list = List::default();
        list.set_items(items);
        if self.inputs.is_empty() {
            self.focus = Focus::List;
        }
        self.list = Some(list);
        self
    }

    pub fn buttons(mut self, buttons: &[&str]) -> Self {
        self.buttons = buttons.iter().map(|b| b.to_string()).collect();
        self
    }

    pub fn width(mut self, width: u16) -> Self {
        self.width = width;
        self
    }

    pub fn text(&self, input: usize) -> &str {
        self.inputs.get(input).map_or("", |i| i.text.as_str())
    }

    pub fn checked(&self, check: usize) -> bool {
        self.checks.get(check).is_some_and(|c| c.checked)
    }

    pub fn selected(&self) -> Option<usize> {
        self.list.as_ref().filter(|l| !l.items.is_empty()).map(|l| l.selected)
    }

    fn focus_order(&self) -> Vec<Focus> {
        let mut order: Vec<Focus> = (0..self.inputs.len()).map(Focus::Input).collect();
        order.extend((0..self.checks.len()).map(Focus::Check));
        if self.list.as_ref().is_some_and(|l| !l.items.is_empty()) && self.inputs.is_empty() {
            order.push(Focus::List);
        }
        order.extend((0..self.buttons.len()).map(Focus::Button));
        order
    }

    fn cycle_focus(&mut self, forward: bool) {
        let order = self.focus_order();
        if order.is_empty() {
            return;
        }
        let i = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        let n = order.len();
        self.focus = order[if forward { (i + 1) % n } else { (i + n - 1) % n }];
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> DialogAction {
        match key.code {
            KeyCode::Esc => return DialogAction::Close,
            KeyCode::Tab => {
                self.cycle_focus(true);
                return DialogAction::None;
            }
            KeyCode::BackTab => {
                self.cycle_focus(false);
                return DialogAction::None;
            }
            _ => {}
        }
        // Lists scroll with arrows even while typing in the filter input.
        if let Some(list) = &mut self.list
            && matches!(self.focus, Focus::Input(_) | Focus::List)
        {
            let page = list.height.max(1) as isize;
            let delta = match key.code {
                KeyCode::Up => Some(-1),
                KeyCode::Down => Some(1),
                KeyCode::PageUp => Some(-page),
                KeyCode::PageDown => Some(page),
                _ => None,
            };
            if let Some(d) = delta {
                list.move_by(d);
                return DialogAction::None;
            }
        }
        match self.focus {
            Focus::Input(i) => {
                if key.code == KeyCode::Enter {
                    return DialogAction::Submit(0);
                }
                if self.inputs[i].handle_key(key) {
                    return DialogAction::Changed;
                }
                if matches!(key.code, KeyCode::Up | KeyCode::Down) {
                    self.cycle_focus(key.code == KeyCode::Down);
                }
            }
            Focus::Check(i) => match key.code {
                KeyCode::Char(' ') => {
                    self.checks[i].checked ^= true;
                    return DialogAction::Changed;
                }
                KeyCode::Enter => return DialogAction::Submit(0),
                KeyCode::Up | KeyCode::Left => self.cycle_focus(false),
                KeyCode::Down | KeyCode::Right => self.cycle_focus(true),
                _ => {}
            },
            Focus::List => {
                if key.code == KeyCode::Enter {
                    return DialogAction::Submit(0);
                }
            }
            Focus::Button(i) => match key.code {
                KeyCode::Enter | KeyCode::Char(' ') => return DialogAction::Submit(i),
                KeyCode::Left | KeyCode::Up => self.cycle_focus(false),
                KeyCode::Right | KeyCode::Down => self.cycle_focus(true),
                // Buttons can be triggered by their first letter.
                KeyCode::Char(c) => {
                    if let Some(b) = self.buttons.iter().position(|b| b.to_lowercase().starts_with(c.to_ascii_lowercase())) {
                        return DialogAction::Submit(b);
                    }
                }
                _ => {}
            },
        }
        DialogAction::None
    }

    pub fn paste(&mut self, text: &str) -> DialogAction {
        if let Focus::Input(i) = self.focus {
            self.inputs[i].paste(text);
            return DialogAction::Changed;
        }
        DialogAction::None
    }

    pub fn handle_mouse(&mut self, ev: &MouseEvent) -> DialogAction {
        let inside = |r: Rect| ev.column >= r.x && ev.column < r.right() && ev.row >= r.y && ev.row < r.bottom();
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if !inside(self.area) {
                    return DialogAction::Close;
                }
                if let Some(list) = &mut self.list
                    && inside(self.list_area)
                {
                    let row = list.scroll + (ev.row - self.list_area.y) as usize;
                    if row < list.items.len() {
                        let again = list.selected == row;
                        list.selected = row;
                        // Clicking the already-selected row opens it.
                        return if again { DialogAction::Submit(0) } else { DialogAction::None };
                    }
                }
                let hit = self.hit_boxes.iter().find(|(r, _)| inside(*r)).map(|(_, f)| *f);
                match hit {
                    Some(Focus::Button(i)) => return DialogAction::Submit(i),
                    Some(Focus::Check(i)) => {
                        self.focus = Focus::Check(i);
                        self.checks[i].checked ^= true;
                        return DialogAction::Changed;
                    }
                    Some(f) => self.focus = f,
                    None => {}
                }
            }
            MouseEventKind::ScrollUp => {
                if let Some(l) = &mut self.list {
                    l.scroll = l.scroll.saturating_sub(3);
                }
            }
            MouseEventKind::ScrollDown => {
                if let Some(l) = &mut self.list {
                    l.scroll = (l.scroll + 3).min(l.items.len().saturating_sub(l.height.max(1)));
                }
            }
            _ => {}
        }
        DialogAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn input_edits_unicode_text() {
        let mut i = Input::new("", "ação");
        assert_eq!(i.cursor, 4);
        i.handle_key(&key(KeyCode::Backspace));
        i.handle_key(&key(KeyCode::Left));
        i.handle_key(&key(KeyCode::Char('X')));
        assert_eq!(i.text, "açXã");
    }

    #[test]
    fn paste_inserts_at_once_and_normalizes_newlines() {
        let mut i = Input::new("", "ab");
        i.handle_key(&key(KeyCode::Left));
        i.paste("x\ny");
        assert_eq!(i.text, "ax yb");
        assert_eq!(i.cursor, 4);
    }

    #[test]
    fn tab_cycles_focus_and_enter_submits_focused_button() {
        let mut d = Dialog::new(DialogKind::Find, "Find").input("Find:", "").check("Match case", false).buttons(&["Find", "Cancel"]);
        assert_eq!(d.focus, Focus::Input(0));
        d.handle_key(&key(KeyCode::Tab));
        assert_eq!(d.focus, Focus::Check(0));
        assert_eq!(d.handle_key(&key(KeyCode::Char(' '))), DialogAction::Changed);
        assert!(d.checked(0));
        d.handle_key(&key(KeyCode::Tab));
        d.handle_key(&key(KeyCode::Tab));
        assert_eq!(d.focus, Focus::Button(1));
        assert_eq!(d.handle_key(&key(KeyCode::Enter)), DialogAction::Submit(1));
        assert_eq!(d.handle_key(&key(KeyCode::Esc)), DialogAction::Close);
    }

    #[test]
    fn arrows_move_list_selection_while_typing() {
        let mut d = Dialog::new(DialogKind::QuickOpen, "Open").input("", "").list(vec![
            ListItem::new("a", ""),
            ListItem::new("b", ""),
            ListItem::new("c", ""),
        ]);
        d.list.as_mut().unwrap().height = 2;
        d.handle_key(&key(KeyCode::Down));
        d.handle_key(&key(KeyCode::Down));
        assert_eq!(d.selected(), Some(2));
        assert_eq!(d.list.as_ref().unwrap().scroll, 1);
        assert_eq!(d.handle_key(&key(KeyCode::Char('x'))), DialogAction::Changed);
        assert_eq!(d.handle_key(&key(KeyCode::Enter)), DialogAction::Submit(0));
    }

    #[test]
    fn button_hotkeys() {
        let mut d = Dialog::new(DialogKind::ConfirmQuit, "Quit").buttons(&["Save", "Don't Save", "Cancel"]);
        assert_eq!(d.handle_key(&key(KeyCode::Char('d'))), DialogAction::Submit(1));
    }
}
