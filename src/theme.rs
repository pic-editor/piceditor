//! Color themes: classic (blue), dark, light and high-contrast. Exact RGB
//! colors on truecolor terminals, nearest basic ANSI colors elsewhere.

use ratatui::style::{Color, Modifier, Style};

use crate::git::{FileStatus, LineMarker};
use crate::lsp::Severity;
use crate::syntax::HighlightKind;

pub struct Theme {
    pub name: &'static str,
    pub text: Style,
    pub selection: Style,
    pub gutter: Style,
    pub gutter_current: Style,
    pub menu: Style,
    pub menu_hotkey: Style,
    pub menu_selected: Style,
    pub tab: Style,
    pub tab_active: Style,
    pub status: Style,
    pub status_notice: Style,
    pub explorer: Style,
    pub explorer_selected: Style,
    pub explorer_focused: Style,
    pub border: Style,
    pub dialog: Style,
    pub input: Style,
    pub button: Style,
    pub button_focused: Style,
    pub list_selected: Style,
    pub list_match: Style,
    pub dim: Style,
    pub shadow: Style,
    pub popup: Style,
    pub popup_selected: Style,
    pub current_line: Style,
    pub ruler: Style,
    colors: Palette,
}

struct Palette {
    keyword: Color,
    string: Color,
    comment: Color,
    function: Color,
    typ: Color,
    number: Color,
    constant: Color,
    property: Color,
    operator: Color,
    punctuation: Color,
    attribute: Color,
    tag: Color,
    escape: Color,
    namespace: Color,
    heading: Color,
    link: Color,
    error: Color,
    warning: Color,
    info: Color,
    added: Color,
    modified: Color,
    deleted: Color,
    untracked: Color,
    ignored: Color,
    conflicted: Color,
}

fn truecolor() -> bool {
    std::env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit")
}

fn pick(tc: bool) -> impl Fn(u32, Color) -> Color {
    move |rgb, ansi| if tc { Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8) } else { ansi }
}

/// Parses `"#rrggbb"`, `"#rgb"` or an ANSI color name.
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let expand = |h: &str| -> Option<u8> { u8::from_str_radix(h, 16).ok() };
        return match hex.len() {
            6 => Some(Color::Rgb(expand(&hex[0..2])?, expand(&hex[2..4])?, expand(&hex[4..6])?)),
            3 => {
                let d = |i: usize| expand(&hex[i..i + 1]).map(|v| v * 17);
                Some(Color::Rgb(d(0)?, d(1)?, d(2)?))
            }
            _ => None,
        };
    }
    Some(match s.to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" => Color::DarkGray,
        "lightred" => Color::LightRed,
        "lightgreen" => Color::LightGreen,
        "lightyellow" => Color::LightYellow,
        "lightblue" => Color::LightBlue,
        "lightmagenta" => Color::LightMagenta,
        "lightcyan" => Color::LightCyan,
        "white" => Color::White,
        "reset" | "default" => Color::Reset,
        _ => return None,
    })
}

/// Every built-in theme, in the order the theme Dialog lists them.
pub const THEMES: &[&str] = &["classic", "dark", "light", "high-contrast"];

const UI_COLOR_KEYS: &[&str] = &[
    "text_fg",
    "text_bg",
    "selection_fg",
    "selection_bg",
    "gutter_fg",
    "menu_fg",
    "menu_bg",
    "status_fg",
    "status_bg",
    "explorer_fg",
    "explorer_bg",
    "current_line_bg",
    "ruler_fg",
    "ruler_bg",
];
const SYNTAX_COLOR_KEYS: &[&str] = &[
    "keyword",
    "string",
    "comment",
    "function",
    "type",
    "number",
    "constant",
    "property",
    "operator",
    "punctuation",
    "attribute",
    "tag",
    "escape",
    "namespace",
    "heading",
    "link",
    "error",
    "warning",
    "info",
    "added",
    "modified",
    "deleted",
    "untracked",
    "ignored",
    "conflicted",
];

impl Theme {
    /// Builds a theme and applies `[colors]` overrides.
    pub fn new(name: &str, overrides: &[(String, String)]) -> Theme {
        let mut t = match name {
            "dark" => Theme::dark(),
            "light" => Theme::light(),
            "high-contrast" => Theme::high_contrast(),
            _ => Theme::classic(),
        };
        for (k, v) in overrides {
            if let Some(c) = parse_color(v) {
                t.set_color(k, c);
            }
        }
        t
    }

    pub fn color_keys() -> Vec<&'static str> {
        UI_COLOR_KEYS.iter().chain(SYNTAX_COLOR_KEYS).copied().collect()
    }

    pub fn is_color_key(k: &str) -> bool {
        UI_COLOR_KEYS.contains(&k) || SYNTAX_COLOR_KEYS.contains(&k)
    }

    fn set_color(&mut self, key: &str, c: Color) {
        let p = &mut self.colors;
        match key {
            "text_fg" => {
                self.text = self.text.fg(c);
            }
            "text_bg" => {
                // The text background shows through everywhere in the editing area.
                self.text = self.text.bg(c);
                self.gutter = self.gutter.bg(c);
                self.gutter_current = self.gutter_current.bg(c);
                self.border = self.border.bg(c);
                self.tab = self.tab.bg(c);
            }
            "selection_fg" => self.selection = self.selection.fg(c),
            "selection_bg" => self.selection = self.selection.bg(c),
            "gutter_fg" => self.gutter = self.gutter.fg(c),
            "menu_fg" => self.menu = self.menu.fg(c),
            "menu_bg" => {
                self.menu = self.menu.bg(c);
                self.menu_hotkey = self.menu_hotkey.bg(c);
            }
            "status_fg" => self.status = self.status.fg(c),
            "status_bg" => self.status = self.status.bg(c),
            "explorer_fg" => self.explorer = self.explorer.fg(c),
            "explorer_bg" => self.explorer = self.explorer.bg(c),
            "current_line_bg" => self.current_line = self.current_line.bg(c),
            "ruler_bg" => self.ruler = self.ruler.bg(c),
            "ruler_fg" => self.ruler = self.ruler.fg(c),
            "keyword" => p.keyword = c,
            "string" => p.string = c,
            "comment" => p.comment = c,
            "function" => p.function = c,
            "type" => p.typ = c,
            "number" => p.number = c,
            "constant" => p.constant = c,
            "property" => p.property = c,
            "operator" => p.operator = c,
            "punctuation" => p.punctuation = c,
            "attribute" => p.attribute = c,
            "tag" => p.tag = c,
            "escape" => p.escape = c,
            "namespace" => p.namespace = c,
            "heading" => p.heading = c,
            "link" => p.link = c,
            "error" => p.error = c,
            "warning" => p.warning = c,
            "info" => p.info = c,
            "added" => p.added = c,
            "modified" => p.modified = c,
            "deleted" => p.deleted = c,
            "untracked" => p.untracked = c,
            "ignored" => p.ignored = c,
            "conflicted" => p.conflicted = c,
            _ => {}
        }
    }

    /// Classic: blue background, gray menus.
    pub fn classic() -> Theme {
        let c = pick(truecolor());
        let blue = c(0x0000AA, Color::Blue);
        let gray = c(0xAAAAAA, Color::Gray);
        let black = c(0x000000, Color::Black);
        let white = c(0xFFFFFF, Color::White);
        let cyan = c(0x00AAAA, Color::Cyan);
        let light_blue = c(0x5555FF, Color::LightBlue);
        let dark_gray = c(0x555555, Color::DarkGray);
        let red = c(0xAA0000, Color::Red);
        let yellow = c(0xFFFF55, Color::LightYellow);
        let green = c(0x55FF55, Color::LightGreen);
        let light_cyan = c(0x55FFFF, Color::LightCyan);
        let magenta = c(0xFF55FF, Color::LightMagenta);
        let light_red = c(0xFF5555, Color::LightRed);
        Theme {
            name: "classic",
            text: Style::new().fg(gray).bg(blue),
            selection: Style::new().fg(blue).bg(gray),
            gutter: Style::new().fg(light_blue).bg(blue),
            gutter_current: Style::new().fg(white).bg(blue),
            menu: Style::new().fg(black).bg(gray),
            menu_hotkey: Style::new().fg(white).bg(gray).add_modifier(Modifier::BOLD),
            menu_selected: Style::new().fg(white).bg(black),
            tab: Style::new().fg(gray).bg(blue),
            tab_active: Style::new().fg(blue).bg(gray),
            status: Style::new().fg(black).bg(cyan),
            status_notice: Style::new().fg(white).bg(red).add_modifier(Modifier::BOLD),
            explorer: Style::new().fg(gray).bg(blue),
            explorer_selected: Style::new().fg(blue).bg(gray),
            explorer_focused: Style::new().fg(white).bg(black),
            border: Style::new().fg(gray).bg(blue),
            dialog: Style::new().fg(black).bg(gray),
            input: Style::new().fg(white).bg(black),
            button: Style::new().fg(black).bg(gray),
            button_focused: Style::new().fg(white).bg(black).add_modifier(Modifier::BOLD),
            list_selected: Style::new().fg(white).bg(black),
            list_match: Style::new().fg(red).add_modifier(Modifier::BOLD),
            dim: Style::new().fg(dark_gray),
            shadow: Style::new().fg(dark_gray).bg(black),
            popup: Style::new().fg(black).bg(cyan),
            popup_selected: Style::new().fg(white).bg(black),
            current_line: Style::new().bg(c(0x0000D7, Color::Indexed(20))),
            ruler: Style::new().fg(c(0x3A3AE0, Color::Indexed(62))).bg(c(0x0000BE, Color::Indexed(19))),
            colors: Palette {
                keyword: white,
                string: yellow,
                comment: c(0x00AA00, Color::Green),
                function: light_cyan,
                typ: green,
                number: magenta,
                constant: magenta,
                property: gray,
                operator: white,
                punctuation: gray,
                attribute: light_cyan,
                tag: light_cyan,
                escape: light_red,
                namespace: green,
                heading: white,
                link: light_cyan,
                error: light_red,
                warning: yellow,
                info: light_cyan,
                added: green,
                modified: yellow,
                deleted: light_red,
                untracked: green,
                ignored: light_blue,
                conflicted: magenta,
            },
        }
    }

    /// Dark modern theme.
    pub fn dark() -> Theme {
        let c = pick(truecolor());
        let bg = c(0x1E1F22, Color::Black);
        let bg2 = c(0x2B2D31, Color::Black);
        let fg = c(0xD4D4D4, Color::Gray);
        let dim = c(0x6B6F76, Color::DarkGray);
        let accent = c(0x3D7BFD, Color::Blue);
        let sel = c(0x264F78, Color::Blue);
        let white = c(0xFFFFFF, Color::White);
        let red = c(0xF14C4C, Color::LightRed);
        let yellow = c(0xE5C07B, Color::Yellow);
        let green = c(0x98C379, Color::Green);
        Theme {
            name: "dark",
            text: Style::new().fg(fg).bg(bg),
            selection: Style::new().fg(white).bg(sel),
            gutter: Style::new().fg(dim).bg(bg),
            gutter_current: Style::new().fg(fg).bg(bg),
            menu: Style::new().fg(fg).bg(bg2),
            menu_hotkey: Style::new().fg(white).bg(bg2).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            menu_selected: Style::new().fg(white).bg(accent),
            tab: Style::new().fg(dim).bg(bg2),
            tab_active: Style::new().fg(white).bg(bg),
            status: Style::new().fg(white).bg(accent),
            status_notice: Style::new().fg(white).bg(c(0xC72E2E, Color::Red)).add_modifier(Modifier::BOLD),
            explorer: Style::new().fg(fg).bg(bg2),
            explorer_selected: Style::new().fg(white).bg(c(0x3A3D41, Color::DarkGray)),
            explorer_focused: Style::new().fg(white).bg(sel),
            border: Style::new().fg(dim).bg(bg),
            dialog: Style::new().fg(fg).bg(bg2),
            input: Style::new().fg(white).bg(bg),
            button: Style::new().fg(fg).bg(c(0x3A3D41, Color::DarkGray)),
            button_focused: Style::new().fg(white).bg(accent).add_modifier(Modifier::BOLD),
            list_selected: Style::new().fg(white).bg(sel),
            list_match: Style::new().fg(c(0x4FC1FF, Color::LightCyan)).add_modifier(Modifier::BOLD),
            dim: Style::new().fg(dim),
            shadow: Style::new().fg(dim).bg(c(0x111214, Color::Black)),
            popup: Style::new().fg(fg).bg(c(0x252526, Color::DarkGray)),
            popup_selected: Style::new().fg(white).bg(sel),
            current_line: Style::new().bg(c(0x2C2E33, Color::Indexed(236))),
            ruler: Style::new().fg(c(0x3E4148, Color::Indexed(238))).bg(c(0x24262A, Color::Indexed(235))),
            colors: Palette {
                keyword: c(0xC678DD, Color::Magenta),
                string: green,
                comment: c(0x7F848E, Color::DarkGray),
                function: c(0x61AFEF, Color::LightBlue),
                typ: yellow,
                number: c(0xD19A66, Color::LightYellow),
                constant: c(0xD19A66, Color::LightYellow),
                property: c(0xE06C75, Color::LightRed),
                operator: c(0x56B6C2, Color::Cyan),
                punctuation: c(0xABB2BF, Color::Gray),
                attribute: yellow,
                tag: c(0xE06C75, Color::LightRed),
                escape: c(0x56B6C2, Color::Cyan),
                namespace: yellow,
                heading: c(0xE06C75, Color::LightRed),
                link: c(0x61AFEF, Color::LightBlue),
                error: red,
                warning: yellow,
                info: c(0x4FC1FF, Color::LightCyan),
                added: green,
                modified: c(0x61AFEF, Color::LightBlue),
                deleted: red,
                untracked: green,
                ignored: dim,
                conflicted: c(0xC678DD, Color::Magenta),
            },
        }
    }

    /// Light theme: dark text on a near-white background.
    pub fn light() -> Theme {
        let c = pick(truecolor());
        let bg = c(0xFAFAFA, Color::White);
        let bg2 = c(0xEDEDED, Color::Gray);
        let fg = c(0x383A42, Color::Black);
        let dim = c(0x9DA0A6, Color::DarkGray);
        let accent = c(0x2F6FE4, Color::Blue);
        let sel = c(0xC8DCF8, Color::LightBlue);
        let white = c(0xFFFFFF, Color::White);
        let black = c(0x000000, Color::Black);
        let red = c(0xD43A3A, Color::Red);
        let yellow = c(0xB07D00, Color::Yellow);
        let green = c(0x3E8E2F, Color::Green);
        Theme {
            name: "light",
            text: Style::new().fg(fg).bg(bg),
            selection: Style::new().fg(black).bg(sel),
            gutter: Style::new().fg(dim).bg(bg),
            gutter_current: Style::new().fg(fg).bg(bg),
            menu: Style::new().fg(fg).bg(bg2),
            menu_hotkey: Style::new().fg(accent).bg(bg2).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            menu_selected: Style::new().fg(white).bg(accent),
            tab: Style::new().fg(dim).bg(bg2),
            tab_active: Style::new().fg(black).bg(bg),
            status: Style::new().fg(white).bg(accent),
            status_notice: Style::new().fg(white).bg(red).add_modifier(Modifier::BOLD),
            explorer: Style::new().fg(fg).bg(bg2),
            explorer_selected: Style::new().fg(black).bg(c(0xD8D8D8, Color::Gray)),
            explorer_focused: Style::new().fg(black).bg(sel),
            border: Style::new().fg(dim).bg(bg),
            dialog: Style::new().fg(fg).bg(bg2),
            input: Style::new().fg(black).bg(white),
            button: Style::new().fg(fg).bg(c(0xD8D8D8, Color::Gray)),
            button_focused: Style::new().fg(white).bg(accent).add_modifier(Modifier::BOLD),
            list_selected: Style::new().fg(black).bg(sel),
            list_match: Style::new().fg(accent).add_modifier(Modifier::BOLD),
            dim: Style::new().fg(dim),
            shadow: Style::new().fg(dim).bg(c(0xC4C4C4, Color::DarkGray)),
            popup: Style::new().fg(fg).bg(c(0xF0F0F0, Color::Gray)),
            popup_selected: Style::new().fg(black).bg(sel),
            current_line: Style::new().bg(c(0xEEF1F6, Color::Indexed(255))),
            ruler: Style::new().fg(c(0xD3D6DC, Color::Indexed(252))).bg(c(0xF2F3F5, Color::Indexed(255))),
            colors: Palette {
                keyword: c(0xA626A4, Color::Magenta),
                string: green,
                comment: c(0xA0A1A7, Color::DarkGray),
                function: c(0x4078F2, Color::Blue),
                typ: c(0xC18401, Color::Yellow),
                number: c(0x986801, Color::Yellow),
                constant: c(0x986801, Color::Yellow),
                property: c(0xE45649, Color::Red),
                operator: c(0x0184BC, Color::Cyan),
                punctuation: fg,
                attribute: c(0xC18401, Color::Yellow),
                tag: c(0xE45649, Color::Red),
                escape: c(0x0184BC, Color::Cyan),
                namespace: c(0xC18401, Color::Yellow),
                heading: c(0xE45649, Color::Red),
                link: c(0x4078F2, Color::Blue),
                error: red,
                warning: yellow,
                info: c(0x0184BC, Color::Cyan),
                added: green,
                modified: c(0x4078F2, Color::Blue),
                deleted: red,
                untracked: green,
                ignored: dim,
                conflicted: c(0xA626A4, Color::Magenta),
            },
        }
    }

    /// High-contrast theme: pure black background, bright saturated colors.
    pub fn high_contrast() -> Theme {
        let c = pick(truecolor());
        let black = c(0x000000, Color::Black);
        let white = c(0xFFFFFF, Color::White);
        let yellow = c(0xFFFF00, Color::LightYellow);
        let cyan = c(0x00FFFF, Color::LightCyan);
        let green = c(0x00FF00, Color::LightGreen);
        let magenta = c(0xFF00FF, Color::LightMagenta);
        let red = c(0xFF3030, Color::LightRed);
        let gray = c(0xC0C0C0, Color::Gray);
        Theme {
            name: "high-contrast",
            text: Style::new().fg(white).bg(black),
            selection: Style::new().fg(black).bg(yellow),
            gutter: Style::new().fg(gray).bg(black),
            gutter_current: Style::new().fg(yellow).bg(black).add_modifier(Modifier::BOLD),
            menu: Style::new().fg(white).bg(black),
            menu_hotkey: Style::new().fg(yellow).bg(black).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            menu_selected: Style::new().fg(black).bg(cyan),
            tab: Style::new().fg(gray).bg(black),
            tab_active: Style::new().fg(black).bg(white).add_modifier(Modifier::BOLD),
            status: Style::new().fg(black).bg(cyan),
            status_notice: Style::new().fg(white).bg(c(0xC00000, Color::Red)).add_modifier(Modifier::BOLD),
            explorer: Style::new().fg(white).bg(black),
            explorer_selected: Style::new().fg(black).bg(gray),
            explorer_focused: Style::new().fg(black).bg(yellow),
            border: Style::new().fg(white).bg(black),
            dialog: Style::new().fg(white).bg(black),
            input: Style::new().fg(white).bg(c(0x202020, Color::Indexed(234))),
            button: Style::new().fg(black).bg(gray),
            button_focused: Style::new().fg(black).bg(yellow).add_modifier(Modifier::BOLD),
            list_selected: Style::new().fg(black).bg(yellow),
            list_match: Style::new().fg(cyan).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            dim: Style::new().fg(gray),
            shadow: Style::new().fg(gray).bg(c(0x303030, Color::Indexed(236))),
            popup: Style::new().fg(white).bg(c(0x202020, Color::Indexed(234))),
            popup_selected: Style::new().fg(black).bg(yellow),
            current_line: Style::new().bg(c(0x262626, Color::Indexed(235))),
            ruler: Style::new().fg(c(0x808080, Color::Indexed(244))).bg(c(0x1A1A1A, Color::Indexed(234))),
            colors: Palette {
                keyword: cyan,
                string: green,
                comment: gray,
                function: yellow,
                typ: magenta,
                number: magenta,
                constant: magenta,
                property: white,
                operator: white,
                punctuation: white,
                attribute: yellow,
                tag: cyan,
                escape: red,
                namespace: magenta,
                heading: yellow,
                link: cyan,
                error: red,
                warning: yellow,
                info: cyan,
                added: green,
                modified: yellow,
                deleted: red,
                untracked: green,
                ignored: gray,
                conflicted: magenta,
            },
        }
    }

    pub fn highlight(&self, kind: HighlightKind) -> Style {
        use HighlightKind::*;
        let p = &self.colors;
        let fg = match kind {
            Keyword => p.keyword,
            String => p.string,
            Comment => p.comment,
            Function => p.function,
            Type => p.typ,
            Number => p.number,
            Constant => p.constant,
            Variable => return self.text,
            Property => p.property,
            Operator => p.operator,
            Punctuation => p.punctuation,
            Attribute => p.attribute,
            Tag => p.tag,
            Escape => p.escape,
            Namespace => p.namespace,
            Label => p.constant,
            Heading => return self.text.fg(p.heading).add_modifier(Modifier::BOLD),
            Emphasis => return self.text.add_modifier(Modifier::ITALIC),
            Link => return self.text.fg(p.link).add_modifier(Modifier::UNDERLINED),
        };
        let style = self.text.fg(fg);
        if kind == Keyword && self.name == "classic" { style.add_modifier(Modifier::BOLD) } else { style }
    }

    pub fn severity(&self, s: Severity) -> Color {
        match s {
            Severity::Error => self.colors.error,
            Severity::Warning => self.colors.warning,
            Severity::Information | Severity::Hint => self.colors.info,
        }
    }

    pub fn marker(&self, m: LineMarker) -> (char, Style) {
        let (ch, color) = match m {
            LineMarker::Added => ('▎', self.colors.added),
            LineMarker::Modified => ('▎', self.colors.modified),
            LineMarker::DeletedAbove => ('▔', self.colors.deleted),
        };
        (ch, self.gutter.fg(color))
    }

    pub fn file_status(&self, s: FileStatus) -> Color {
        match s {
            FileStatus::Modified | FileStatus::Renamed => self.colors.modified,
            FileStatus::Added => self.colors.added,
            FileStatus::Untracked => self.colors.untracked,
            FileStatus::Deleted => self.colors.deleted,
            FileStatus::Ignored => self.colors.ignored,
            FileStatus::Conflicted => self.colors.conflicted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#ff0080"), Some(Color::Rgb(255, 0, 128)));
        assert_eq!(parse_color("#f08"), Some(Color::Rgb(255, 0, 136)));
        assert_eq!(parse_color("Light Blue"), Some(Color::LightBlue));
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("chartreuse"), None);
    }

    #[test]
    fn overrides_apply() {
        let t = Theme::new("dark", &[("keyword".into(), "#010203".into()), ("text_bg".into(), "#000000".into())]);
        assert_eq!(t.highlight(HighlightKind::Keyword).fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(t.text.bg, Some(Color::Rgb(0, 0, 0)));
    }
}
