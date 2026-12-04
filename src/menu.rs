//! The Menu bar (with Submenus) and Context menus.

use crate::command::Command;

pub enum MenuItem {
    Command(Command),
    /// Opens a nested list of commands (shown with `▸`).
    Submenu {
        title: &'static str,
        items: Vec<Command>,
    },
    Separator,
}

impl MenuItem {
    fn selectable(&self) -> bool {
        !matches!(self, MenuItem::Separator)
    }
}

pub struct Menu {
    pub title: &'static str,
    pub items: Vec<MenuItem>,
}

/// Actions on the Explorer's selected entry: the File > Explorer Submenu and
/// the Explorer's Context menu.
pub fn explorer_commands() -> Vec<Command> {
    use Command::*;
    vec![NewFileInProject, NewFolderInProject, RenameInProject, DeleteInProject, RefreshExplorer, ToggleHiddenFiles]
}

/// Label for a command inside the Explorer Submenu / Context menu, where the
/// "in Explorer" suffix is implied.
pub fn short_label(c: Command) -> &'static str {
    match c {
        Command::NewFileInProject => "New File...",
        Command::NewFolderInProject => "New Folder...",
        Command::RenameInProject => "Rename...",
        Command::DeleteInProject => "Delete...",
        Command::RefreshExplorer => "Refresh",
        other => other.label(),
    }
}

pub fn menus() -> Vec<Menu> {
    use Command::*;
    use MenuItem::Separator;
    let c = MenuItem::Command;
    vec![
        Menu {
            title: "File",
            items: vec![
                c(NewDocument),
                c(OpenFile),
                c(QuickOpen),
                c(Save),
                c(SaveAs),
                c(CloseTab),
                Separator,
                MenuItem::Submenu { title: "Explorer", items: explorer_commands() },
                Separator,
                c(Quit),
            ],
        },
        Menu {
            title: "Edit",
            items: vec![c(Undo), c(Redo), Separator, c(Cut), c(Copy), c(Paste), c(SelectAll), Separator, c(ToggleLineEnding)],
        },
        Menu {
            title: "Search",
            items: vec![c(Find), c(FindNext), c(FindPrevious), c(Replace), c(FindInProject), Separator, c(GoToLine), c(GoToDefinition)],
        },
        Menu {
            title: "Code",
            items: vec![
                c(ToggleComment),
                Separator,
                c(Completion),
                c(Hover),
                c(FormatDocument),
                c(Problems),
                Separator,
                c(RestartLanguageServers),
            ],
        },
        Menu {
            title: "View",
            items: vec![
                c(ToggleExplorer),
                c(FocusExplorer),
                Separator,
                c(ToggleWordWrap),
                c(ChooseTheme),
                Separator,
                c(EditConfig),
                c(EditProjectConfig),
                c(ReloadConfig),
                Separator,
                c(NextTab),
                c(PreviousTab),
            ],
        },
        Menu { title: "Help", items: vec![c(Help), c(About)] },
    ]
}

/// Which menu is open, which item is highlighted, and (when a Submenu is open)
/// which of its commands is highlighted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenMenu {
    pub menu: usize,
    pub item: usize,
    pub sub: Option<usize>,
}

impl OpenMenu {
    pub fn new(menus: &[Menu], menu: usize) -> Self {
        let mut m = OpenMenu { menu, item: 0, sub: None };
        m.skip_separators(menus, 1);
        m
    }

    fn skip_separators(&mut self, menus: &[Menu], dir: isize) {
        let items = &menus[self.menu].items;
        for _ in 0..items.len() {
            if items[self.item].selectable() {
                return;
            }
            self.item = (self.item as isize + dir).rem_euclid(items.len() as isize) as usize;
        }
    }

    /// Commands of the Submenu under the highlighted item, if it is one.
    pub fn submenu<'a>(&self, menus: &'a [Menu]) -> Option<&'a [Command]> {
        match menus[self.menu].items.get(self.item)? {
            MenuItem::Submenu { items, .. } => Some(items),
            _ => None,
        }
    }

    pub fn move_item(&mut self, menus: &[Menu], dir: isize) {
        if let (Some(sub), Some(items)) = (self.sub, self.submenu(menus)) {
            self.sub = Some((sub as isize + dir).rem_euclid(items.len() as isize) as usize);
            return;
        }
        let n = menus[self.menu].items.len() as isize;
        self.item = (self.item as isize + dir).rem_euclid(n) as usize;
        self.skip_separators(menus, dir);
    }

    pub fn move_menu(&mut self, menus: &[Menu], dir: isize) {
        let n = menus.len() as isize;
        *self = OpenMenu::new(menus, (self.menu as isize + dir).rem_euclid(n) as usize);
    }

    /// Opens the highlighted Submenu; returns false if the item isn't one.
    pub fn open_sub(&mut self, menus: &[Menu]) -> bool {
        if self.submenu(menus).is_some() {
            self.sub = Some(self.sub.unwrap_or(0));
            true
        } else {
            false
        }
    }

    /// The command that Enter would run.
    pub fn command(&self, menus: &[Menu]) -> Option<Command> {
        match (menus[self.menu].items.get(self.item)?, self.sub) {
            (MenuItem::Command(c), _) => Some(*c),
            (MenuItem::Submenu { items, .. }, Some(i)) => items.get(i).copied(),
            _ => None,
        }
    }
}

/// A menu opened by right-clicking, at a screen position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextMenu {
    pub items: Vec<Command>,
    pub selected: usize,
    pub x: u16,
    pub y: u16,
}

impl ContextMenu {
    pub fn new(items: Vec<Command>, x: u16, y: u16) -> Self {
        ContextMenu { items, selected: 0, x, y }
    }

    pub fn move_by(&mut self, dir: isize) {
        let n = self.items.len() as isize;
        self.selected = (self.selected as isize + dir).rem_euclid(n.max(1)) as usize;
    }

    pub fn command(&self) -> Option<Command> {
        self.items.get(self.selected).copied()
    }
}

/// Screen x-range of each menu title in the Menu bar, starting at `x0`.
pub fn title_spans(menus: &[Menu], x0: u16) -> Vec<(u16, u16)> {
    let mut x = x0 + 1;
    menus
        .iter()
        .map(|m| {
            let start = x;
            x += m.title.len() as u16 + 2;
            (start, x)
        })
        .collect()
}

/// Menu whose title starts with `letter` (Alt+letter shortcuts).
pub fn by_hotkey(menus: &[Menu], letter: char) -> Option<usize> {
    menus.iter().position(|m| m.title.starts_with(letter.to_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_skips_separators_and_wraps() {
        let menus = menus();
        let mut m = OpenMenu::new(&menus, 1); // Edit: Undo, Redo, ---, Cut...
        m.move_item(&menus, 1);
        m.move_item(&menus, 1);
        assert_eq!(m.command(&menus), Some(Command::Cut));
        m.move_item(&menus, -1);
        assert_eq!(m.command(&menus), Some(Command::Redo));
        m.move_menu(&menus, -2);
        assert_eq!(m.menu, menus.len() - 1);
    }

    #[test]
    fn submenus_open_navigate_and_run() {
        let menus = menus();
        let mut m = OpenMenu::new(&menus, 0);
        while m.submenu(&menus).is_none() {
            m.move_item(&menus, 1);
        }
        assert_eq!(m.command(&menus), None, "a closed Submenu runs nothing");
        assert!(m.open_sub(&menus));
        assert_eq!(m.command(&menus), Some(Command::NewFileInProject));
        m.move_item(&menus, -1);
        assert_eq!(m.command(&menus), Some(Command::ToggleHiddenFiles), "wraps inside the Submenu");
        m.sub = None;
        m.move_item(&menus, 1);
        assert!(!m.open_sub(&menus), "plain items aren't Submenus");
    }

    #[test]
    fn context_menu_wraps() {
        let mut c = ContextMenu::new(explorer_commands(), 3, 4);
        c.move_by(-1);
        assert_eq!(c.command(), Some(Command::ToggleHiddenFiles));
        assert_eq!(short_label(Command::NewFileInProject), "New File...");
    }

    #[test]
    fn hotkeys_are_unique() {
        let menus = menus();
        let mut letters: Vec<char> = menus.iter().map(|m| m.title.chars().next().unwrap()).collect();
        letters.sort();
        letters.dedup();
        assert_eq!(letters.len(), menus.len());
        assert_eq!(by_hotkey(&menus, 'v'), Some(4));
    }
}
