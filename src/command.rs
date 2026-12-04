//! Every user-invokable action, addressable by name from the config file's
//! `[keybindings]` table and listed in the Menu bar.

macro_rules! commands {
    ($($variant:ident => $name:literal, $label:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Command { $($variant),* }

        impl Command {
            pub const ALL: &[Command] = &[$(Command::$variant),*];

            /// Name used in the config file, e.g. `"save"`.
            pub fn name(self) -> &'static str {
                match self { $(Command::$variant => $name),* }
            }

            /// Label shown in menus and Help.
            pub fn label(self) -> &'static str {
                match self { $(Command::$variant => $label),* }
            }

            pub fn from_name(name: &str) -> Option<Command> {
                match name { $($name => Some(Command::$variant),)* _ => None }
            }
        }
    };
}

commands! {
    NewDocument => "new", "New";
    OpenFile => "open_file", "Open File...";
    QuickOpen => "quick_open", "Quick Open...";
    Save => "save", "Save";
    SaveAs => "save_as", "Save As...";
    CloseTab => "close_tab", "Close Tab";
    Quit => "quit", "Exit";
    Undo => "undo", "Undo";
    Redo => "redo", "Redo";
    Cut => "cut", "Cut";
    Copy => "copy", "Copy";
    Paste => "paste", "Paste";
    SelectAll => "select_all", "Select All";
    ToggleLineEnding => "toggle_line_ending", "Convert Line Endings (LF/CRLF)";
    ToggleComment => "toggle_comment", "Comment/Uncomment";
    Find => "find", "Find...";
    FindNext => "find_next", "Find Next";
    FindPrevious => "find_previous", "Find Previous";
    Replace => "replace", "Replace...";
    FindInProject => "find_in_project", "Find in Project...";
    GoToLine => "go_to_line", "Go to Line...";
    GoToDefinition => "go_to_definition", "Go to Definition";
    Hover => "hover", "Show Hover Info";
    Completion => "completion", "Trigger Completion";
    FormatDocument => "format_document", "Format Document";
    Problems => "problems", "Problems...";
    ToggleExplorer => "toggle_explorer", "Explorer";
    FocusExplorer => "focus_explorer", "Focus Explorer";
    ToggleWordWrap => "toggle_word_wrap", "Word Wrap";
    NextTab => "next_tab", "Next Tab";
    PreviousTab => "previous_tab", "Previous Tab";
    ChooseTheme => "choose_theme", "Theme...";
    NewFileInProject => "new_file_in_project", "New File in Explorer...";
    NewFolderInProject => "new_folder_in_project", "New Folder in Explorer...";
    RenameInProject => "rename_in_project", "Rename in Explorer...";
    DeleteInProject => "delete_in_project", "Delete in Explorer...";
    RefreshExplorer => "refresh_explorer", "Refresh Explorer";
    ToggleHiddenFiles => "toggle_hidden_files", "Show/Hide Hidden Files";
    EditConfig => "edit_config", "Edit Config File";
    EditProjectConfig => "edit_project_config", "Edit Project Config";
    ReloadConfig => "reload_config", "Reload Config";
    RestartLanguageServers => "restart_language_servers", "Restart Language Servers";
    Help => "help", "Keyboard Shortcuts";
    About => "about", "About PIC Editor";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for &c in Command::ALL {
            assert_eq!(Command::from_name(c.name()), Some(c));
            assert!(seen.insert(c.name()), "duplicate name {}", c.name());
        }
    }
}
