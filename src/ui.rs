//! Rendering: Menu bar, Tabs, Explorer, Gutter, text area, Status bar, popups
//! and Dialogs.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::command::Command;
use crate::dialog::{Dialog, DialogKind, Focus};
use crate::editor::{cells, char_width, wrap_rows};
use crate::lsp::{self, ServerStatus, Severity};
use crate::menu::{self, MenuItem};
use crate::syntax::HighlightKind;
use crate::theme::Theme;

pub fn render(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.height < 5 || area.width < 20 {
        return;
    }
    let mut cursor: Option<Position> = None;
    let menu_bar = Rect::new(area.x, area.y, area.width, 1);
    let status = Rect::new(area.x, area.bottom() - 1, area.width, 1);
    // Everything between the Menu bar and the Status bar.
    let body = Rect::new(area.x, area.y + 1, area.width, area.height - 2);

    // Left column: the Explorer (title row + tree). Right column: Tab bar + text.
    let explorer_w = if app.explorer.visible { app.explorer.width.min(body.width / 2).max(12) } else { 0 };
    let explorer_rect = Rect::new(body.x, body.y, explorer_w, body.height);
    let right_x = body.x + explorer_w;
    let right_w = body.width - explorer_w;
    let tab_bar = Rect::new(right_x, body.y, right_w, 1);
    let editor_rect = Rect::new(right_x, body.y + 1, right_w, body.height - 1);

    app.layout.menu_bar = menu_bar;
    app.layout.tab_bar = tab_bar;
    app.layout.status = status;
    if explorer_w > 0 {
        app.layout.explorer_title = Rect::new(explorer_rect.x, explorer_rect.y, explorer_w.saturating_sub(1), 1);
        app.layout.explorer = Rect::new(explorer_rect.x, explorer_rect.y + 1, explorer_w.saturating_sub(1), explorer_rect.height - 1);
    } else {
        app.layout.explorer_title = Rect::default();
        app.layout.explorer = Rect::default();
    }
    app.layout.editor = editor_rect;

    let buf = frame.buffer_mut();
    render_menu_bar(buf, app, menu_bar);
    render_tabs(buf, app, tab_bar);
    if explorer_w > 0 {
        render_explorer(buf, app, explorer_rect);
    }
    if let Some(c) = render_editor(buf, app, editor_rect) {
        cursor = Some(c);
    }
    render_status(buf, app, status);
    if let Some(c) = cursor {
        render_completion(buf, app, c, area);
        render_hover(buf, app, c, area);
    }
    if app.open_menu.is_some() {
        render_menu_dropdown(buf, app, area);
        cursor = None;
    } else {
        app.layout.menu_dropdown = Rect::default();
        app.layout.submenu = Rect::default();
    }
    if app.context_menu.is_some() {
        render_context_menu(buf, app, area);
        cursor = None;
    } else {
        app.layout.context_menu = Rect::default();
    }
    if app.dialog.is_some() {
        cursor = render_dialog(buf, app, area);
    } else if app.explorer.focused && app.explorer.visible {
        cursor = None;
    }
    if let Some(c) = cursor {
        frame.set_cursor_position(c);
    }
}

fn fill(buf: &mut Buffer, r: Rect, style: Style) {
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_symbol(" ").set_style(style);
            }
        }
    }
}

/// Writes `s` clipped to `max` columns; returns the columns used.
fn put(buf: &mut Buffer, x: u16, y: u16, s: &str, max: u16, style: Style) -> u16 {
    if max == 0 {
        return 0;
    }
    let (end, _) = buf.set_stringn(x, y, s, max as usize, style);
    end - x
}

fn truncate_left(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    let mut out: String = s
        .chars()
        .rev()
        .scan(0, |w, c| {
            *w += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            (*w < max).then_some(c)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    out.insert(0, '…');
    out
}

// ---- Menu bar ----------------------------------------------------------------

fn render_menu_bar(buf: &mut Buffer, app: &App, r: Rect) {
    let t = &app.theme;
    fill(buf, r, t.menu);
    let spans = menu::title_spans(&app.menus, r.x);
    for (i, m) in app.menus.iter().enumerate() {
        let (x0, x1) = spans[i];
        let open = app.open_menu.is_some_and(|o| o.menu == i);
        let base = if open { t.menu_selected } else { t.menu };
        put(buf, x0, r.y, &" ".repeat((x1 - x0) as usize), x1 - x0, base);
        let (first, rest) = m.title.split_at(1);
        put(buf, x0 + 1, r.y, first, 1, if open { base } else { t.menu_hotkey });
        put(buf, x0 + 2, r.y, rest, x1 - x0, base);
    }
    let title = " PIC Editor ";
    let end = spans.last().map_or(r.x, |s| s.1);
    if r.right() > end + title.len() as u16 {
        put(buf, r.right() - title.len() as u16, r.y, title, title.len() as u16, t.menu);
    }
}

fn render_menu_dropdown(buf: &mut Buffer, app: &mut App, area: Rect) {
    let Some(open) = app.open_menu else { return };
    let t = &app.theme;
    let m = &app.menus[open.menu];
    let spans = menu::title_spans(&app.menus, area.x);
    let labels: Vec<(String, String)> = m
        .items
        .iter()
        .map(|it| match it {
            MenuItem::Command(c) => (c.label().to_string(), app.keymap.chord_for(*c).map(|k| k.to_string()).unwrap_or_default()),
            MenuItem::Submenu { title, .. } => (title.to_string(), "▸".to_string()),
            MenuItem::Separator => (String::new(), String::new()),
        })
        .collect();
    let inner_w = labels.iter().map(|(l, k)| l.width() + k.width() + 4).max().unwrap_or(10) as u16;
    let w = (inner_w + 2).min(area.width);
    let h = (m.items.len() as u16 + 2).min(area.height.saturating_sub(1));
    let x = spans[open.menu].0.min(area.right().saturating_sub(w));
    let rect = Rect::new(x, area.y + 1, w, h);
    app.layout.menu_dropdown = rect;
    draw_box(buf, rect, t.menu, None, t);
    for (i, (label, key)) in labels.iter().enumerate() {
        let y = rect.y + 1 + i as u16;
        if y >= rect.bottom() - 1 {
            break;
        }
        if matches!(m.items[i], MenuItem::Separator) {
            let line = format!("├{}┤", "─".repeat(w as usize - 2));
            put(buf, rect.x, y, &line, w, t.menu);
            continue;
        }
        let style = if i == open.item { t.menu_selected } else { t.menu };
        let row = Rect::new(rect.x + 1, y, w - 2, 1);
        fill(buf, row, style);
        put(buf, row.x + 1, y, label, row.width, style);
        let kx = row.right().saturating_sub(key.width() as u16 + 1);
        put(buf, kx, y, key, key.width() as u16, style);
    }
    shadow(buf, rect, area, t);

    // The open Submenu, to the right of its parent item.
    app.layout.submenu = Rect::default();
    if let (Some(sel), Some(items)) = (open.sub, open.submenu(&app.menus)) {
        let entries: Vec<(String, String)> = items
            .iter()
            .map(|c| (app.command_label(*c).to_string(), app.keymap.chord_for(*c).map(|k| k.to_string()).unwrap_or_default()))
            .collect();
        let y = rect.y + open.item as u16;
        let sub = popup_list(buf, t, area, rect.right().saturating_sub(1), y, &entries, Some(sel));
        app.layout.submenu = sub;
    }
}

/// Draws a boxed list of (label, shortcut) at (x, y), kept on screen.
fn popup_list(buf: &mut Buffer, t: &Theme, area: Rect, x: u16, y: u16, entries: &[(String, String)], selected: Option<usize>) -> Rect {
    let inner_w = entries.iter().map(|(l, k)| l.width() + k.width() + 4).max().unwrap_or(10) as u16;
    let w = (inner_w + 2).min(area.width);
    let h = (entries.len() as u16 + 2).min(area.height);
    let x = x.min(area.right().saturating_sub(w));
    let y = y.min(area.bottom().saturating_sub(h));
    let rect = Rect::new(x, y, w, h);
    draw_box(buf, rect, t.menu, None, t);
    for (i, (label, key)) in entries.iter().enumerate() {
        let ry = rect.y + 1 + i as u16;
        if ry >= rect.bottom() - 1 {
            break;
        }
        let style = if selected == Some(i) { t.menu_selected } else { t.menu };
        let row = Rect::new(rect.x + 1, ry, w - 2, 1);
        fill(buf, row, style);
        put(buf, row.x + 1, ry, label, row.width, style);
        let kx = row.right().saturating_sub(key.width() as u16 + 1);
        put(buf, kx, ry, key, key.width() as u16, style);
    }
    shadow(buf, rect, area, t);
    rect
}

fn render_context_menu(buf: &mut Buffer, app: &mut App, area: Rect) {
    let Some(cm) = &app.context_menu else { return };
    let entries: Vec<(String, String)> = cm
        .items
        .iter()
        .map(|c| (app.command_label(*c).to_string(), app.keymap.chord_for(*c).map(|k| k.to_string()).unwrap_or_default()))
        .collect();
    let rect = popup_list(buf, &app.theme, area, cm.x, cm.y, &entries, Some(cm.selected));
    app.layout.context_menu = rect;
}

// ---- Tabs --------------------------------------------------------------------

fn render_tabs(buf: &mut Buffer, app: &mut App, r: Rect) {
    let t = &app.theme;
    fill(buf, r, t.tab);
    app.layout.tabs.clear();
    let titles: Vec<String> =
        app.tabs.iter().map(|tab| format!(" {}{} ", tab.title_text(), if tab.editor.doc.is_dirty() { " ●" } else { "" })).collect();
    // Scroll so the active Tab is visible.
    let widths: Vec<u16> = titles.iter().map(|s| s.width() as u16 + 2).collect();
    let mut first = 0;
    while first < app.active && widths[first..=app.active].iter().sum::<u16>() > r.width {
        first += 1;
    }
    let mut x = r.x;
    for (i, title) in titles.iter().enumerate().skip(first) {
        let w = widths[i];
        if x >= r.right() {
            break;
        }
        let style = if i == app.active { t.tab_active } else { t.tab };
        let used = put(buf, x, r.y, title, r.right() - x, style);
        let close_x = x + used;
        if close_x + 1 < r.right() {
            put(buf, close_x, r.y, "× ", 2, style);
        }
        let rect = Rect::new(x, r.y, w.min(r.right() - x), 1);
        app.layout.tabs.push((rect, Rect::new(close_x, r.y, 1, 1), i));
        x += w + 1;
    }
}

impl crate::app::Tab {
    fn title_text(&self) -> String {
        let mut t = self.editor.doc.short_name();
        if self.loading {
            t.push_str(" …");
        }
        t
    }
}

// ---- Explorer ----------------------------------------------------------------

fn render_explorer(buf: &mut Buffer, app: &mut App, r: Rect) {
    let t = &app.theme;
    for y in r.top()..r.bottom() {
        put(buf, r.right() - 1, y, "│", 1, t.border);
    }
    // Title row, highlighted while the Explorer has keyboard focus.
    let title_row = Rect::new(r.x, r.y, r.width.saturating_sub(1), 1);
    let title_style = if app.explorer.focused { t.menu_selected } else { t.tab_active };
    fill(buf, title_row, title_style);
    put(buf, title_row.x + 1, title_row.y, "File Explorer", title_row.width.saturating_sub(1), title_style.add_modifier(Modifier::BOLD));
    let inner = Rect::new(r.x, r.y + 1, r.width.saturating_sub(1), r.height.saturating_sub(1));
    fill(buf, inner, t.explorer);
    let ex = &mut app.explorer;
    ex.height = inner.height as usize;
    ex.keep_visible();
    // Don't leave empty rows at the bottom when everything fits.
    ex.scroll = ex.scroll.min(ex.nodes.len().saturating_sub(ex.height));
    let active_path = app.tabs[app.active].editor.doc.path().map(|p| p.to_path_buf());
    for row in 0..inner.height as usize {
        let i = ex.scroll + row;
        let Some(node) = ex.nodes.get(i) else { break };
        let y = inner.y + row as u16;
        let selected = i == ex.selected;
        let mut style = if selected && ex.focused {
            t.explorer_focused
        } else if selected {
            t.explorer_selected
        } else {
            t.explorer
        };
        if !selected || !ex.focused {
            if let Some(s) = app.git_statuses.get(&node.path).filter(|_| app.config.git_explorer_colors) {
                style = style.fg(t.file_status(*s));
            } else if node.ignored {
                style = style.patch(t.dim);
            }
        }
        if active_path.as_deref() == Some(node.path.as_path()) && !selected {
            style = style.add_modifier(Modifier::BOLD);
        }
        fill(buf, Rect::new(inner.x, y, inner.width, 1), style);
        let icon = if node.is_dir { if ex.expanded.contains(&node.path) { "▾ " } else { "▸ " } } else { "  " };
        let label = format!("{}{}{}", "  ".repeat(node.depth), icon, node.name);
        put(buf, inner.x, y, &label, inner.width, style);
    }
}

// ---- Editor --------------------------------------------------------------------

/// Draws the active Tab's text; returns the cursor's screen position.
fn render_editor(buf: &mut Buffer, app: &mut App, r: Rect) -> Option<Position> {
    let theme = &app.theme;
    let ecfg = &app.config.editor;
    let diagnostics: Vec<lsp::Diagnostic> = app.active_diagnostics().to_vec();
    let tab = &mut app.tabs[app.active];
    let ed = &mut tab.editor;
    fill(buf, r, theme.text);
    let digits = ed.doc.line_count().to_string().len().max(3) as u16;
    // Git marker column + line number + space (or just the marker column).
    let gutter_w = if ecfg.line_numbers { digits + 2 } else { 2 };
    let current_line_bg = theme.current_line.bg;
    let ruler_bg = theme.ruler.bg;
    let ruler_fg = theme.ruler.fg;
    ed.view = Rect::new(r.x + gutter_w, r.y, r.width.saturating_sub(gutter_w), r.height);
    ed.scroll_to_cursor();
    let view = ed.view;
    let doc = &ed.doc;
    let wrapping = ed.wrapping();
    let selection = ed.selection();
    let cursor_line = ed.cursor_line();
    let last_line = doc.line_count() - 1;

    // Visible byte range, for one highlight query per frame.
    let first = ed.scroll_line;
    let last_visible = (first + view.height as usize).min(last_line);
    let range = doc.line_start(first)..doc.content_end(last_visible);
    let highlights = tab.syntax.as_ref().map(|s| s.highlights(doc, range.clone())).unwrap_or_default();
    let mut hl_idx = 0;

    // Diagnostics by byte range (most severe drawn last).
    let mut diags: Vec<(std::ops::Range<usize>, Severity)> = diagnostics
        .iter()
        .map(|d| {
            let a = lsp::position_to_byte(doc, d.range.start);
            let mut b = lsp::position_to_byte(doc, d.range.end);
            if b <= a {
                b = doc.next_boundary(a).max(a + 1).min(doc.len().max(a + 1));
            }
            (a..b, d.severity)
        })
        .collect();
    diags.sort_by_key(|d| std::cmp::Reverse(d.1));
    let line_severity =
        |line: usize| -> Option<Severity> { diagnostics.iter().filter(|d| d.range.start.line as usize == line).map(|d| d.severity).min() };

    let mut cursor_pos = None;
    let mut y = r.y;
    let mut line = first;
    let mut skip_rows = if wrapping { ed.scroll_row } else { 0 };
    while y < r.bottom() && line <= last_line {
        let line_start = doc.line_start(line);
        let bytes = doc.line_bytes(line);
        let rows = if wrapping { wrap_rows(&bytes, view.width as usize) } else { vec![0] };
        for (ri, &row_start) in rows.iter().enumerate() {
            if skip_rows > 0 {
                skip_rows -= 1;
                continue;
            }
            if y >= r.bottom() {
                break;
            }
            let row_end = rows.get(ri + 1).copied().unwrap_or(bytes.len());
            // Gutter: Git marker + line number (colored by diagnostics).
            if ri == 0 {
                if let Some(m) = tab.git_markers.get(&line) {
                    let (ch, st) = theme.marker(*m);
                    put(buf, r.x, y, &ch.to_string(), 1, st);
                }
                let mut st = if line == cursor_line { theme.gutter_current } else { theme.gutter };
                if let Some(sev) = line_severity(line) {
                    st = st.fg(theme.severity(sev)).add_modifier(Modifier::BOLD);
                }
                if ecfg.line_numbers {
                    put(buf, r.x + 1, y, &format!("{:>w$} ", line + 1, w = digits as usize), gutter_w - 1, st);
                }
            }
            let on_current = ecfg.highlight_current_line && line == cursor_line && selection.is_none();
            if on_current && let Some(bg) = current_line_bg {
                fill(buf, Rect::new(view.x, y, view.width, 1), theme.text.bg(bg));
            }
            // Text.
            let scroll_col = if wrapping { 0 } else { ed.scroll_col };
            let mut col = 0usize;
            let base_col = if wrapping { crate::editor::visual_col(&bytes, row_start) } else { 0 };
            for (off, c, _) in cells(&bytes[row_start..row_end]) {
                let off = off + row_start;
                let abs_col = base_col + col;
                let w = char_width(c, abs_col);
                let start_col = col;
                col += w;
                if col <= scroll_col {
                    continue;
                }
                let Some(x) = start_col.checked_sub(scroll_col) else { continue };
                if x + w > view.width as usize {
                    break;
                }
                let pos = line_start + off;
                let mut style = theme.text;
                while hl_idx < highlights.len() && highlights[hl_idx].0.end <= pos {
                    hl_idx += 1;
                }
                if let Some((hr, kind)) = highlights.get(hl_idx)
                    && hr.start <= pos
                {
                    style = theme.highlight(*kind);
                    if *kind == HighlightKind::Variable {
                        style = theme.text;
                    }
                }
                if let Some((_, sev)) = diags.iter().rev().find(|(dr, _)| dr.contains(&pos)) {
                    style = style.add_modifier(Modifier::UNDERLINED).underline_color(theme.severity(*sev)).fg(theme.severity(*sev));
                }
                if on_current && let Some(bg) = current_line_bg {
                    style = style.bg(bg);
                }
                if selection.as_ref().is_some_and(|s| s.contains(&pos)) {
                    style = theme.selection;
                }
                let sx = view.x + x as u16;
                if c == '\t' {
                    put(buf, sx, y, &" ".repeat(w), w as u16, style);
                } else if c.is_control() {
                    put(buf, sx, y, "?", 1, style.add_modifier(Modifier::REVERSED));
                } else {
                    let mut s = [0u8; 4];
                    put(buf, sx, y, c.encode_utf8(&mut s), w as u16, style);
                }
            }
            // Selected line break.
            let eol = line_start + bytes.len();
            if ri + 1 == rows.len() && line < last_line && selection.as_ref().is_some_and(|s| s.contains(&eol)) && col >= scroll_col {
                let x = col - scroll_col;
                if x < view.width as usize {
                    put(buf, view.x + x as u16, y, " ", 1, theme.selection);
                }
            }
            // Cursor.
            if line == cursor_line {
                let in_line = ed.cursor - line_start;
                let last_row = ri + 1 == rows.len();
                if in_line >= row_start && (in_line < row_end || (last_row && in_line <= row_end)) {
                    let vc = crate::editor::visual_col(&bytes, in_line) - base_col;
                    if vc >= scroll_col && vc - scroll_col < view.width as usize {
                        cursor_pos = Some(Position::new(view.x + (vc - scroll_col) as u16, y));
                    }
                }
            }
            y += 1;
        }
        line += 1;
    }
    // Rulers: a thin line in empty cells, a faint tint under text, never over a selection.
    let scroll_col = if wrapping { 0 } else { ed.scroll_col };
    let selection_bg = theme.selection.bg;
    for &col in &ecfg.rulers {
        let Some(rx) = (col - 1).checked_sub(scroll_col) else { continue };
        if rx >= view.width as usize {
            continue;
        }
        for y in view.top()..view.bottom() {
            let Some(cell) = buf.cell_mut((view.x + rx as u16, y)) else { continue };
            if selection_bg.is_some() && cell.bg == selection_bg.unwrap() {
                continue;
            }
            if cell.symbol() == " " {
                cell.set_symbol("│");
                if let Some(fg) = ruler_fg {
                    cell.set_fg(fg);
                }
            } else if let Some(bg) = ruler_bg {
                cell.set_bg(bg);
            }
        }
    }
    if tab.loading {
        let msg = " Indexing large file… ";
        let x = r.right().saturating_sub(msg.len() as u16 + 1);
        put(buf, x, r.y, msg, msg.len() as u16, theme.status_notice);
    }
    if app.explorer.focused { None } else { cursor_pos }
}

// ---- Status bar ------------------------------------------------------------------

fn render_status(buf: &mut Buffer, app: &mut App, r: Rect) {
    let t = &app.theme;
    fill(buf, r, t.status);
    app.layout.status_items.clear();
    let tab = &app.tabs[app.active];
    let doc = &tab.editor.doc;

    // Right side, built from the right edge.
    let mut items: Vec<(String, Option<Command>)> = Vec::new();
    if let Some(b) = &app.git_branch {
        items.push((format!(" ⎇ {b} "), None));
    }
    if let Some((lang, status)) = app.lsp_status() {
        let s = match status {
            ServerStatus::Ready => format!(" {} ✓ ", lang.name()),
            ServerStatus::Starting => format!(" {} … ", lang.name()),
            ServerStatus::Failed(_) => format!(" {} ✗ ", lang.name()),
            _ => format!(" {} ", lang.name()),
        };
        items.push((s, Some(Command::Problems)));
    } else if let Some(lang) = tab.language {
        items.push((format!(" {} ", lang.name()), None));
    }
    let (errors, warnings) = app.active_diagnostics().iter().fold((0, 0), |(e, w), d| match d.severity {
        Severity::Error => (e + 1, w),
        Severity::Warning => (e, w + 1),
        _ => (e, w),
    });
    if errors + warnings > 0 {
        items.push((format!(" ✖{errors} ⚠{warnings} "), Some(Command::Problems)));
    }
    items.push((format!(" {} ", doc.line_ending.label()), Some(Command::ToggleLineEnding)));
    items.push((" UTF-8 ".into(), None));
    items.push((format!(" Ln {}, Col {} ", tab.editor.cursor_line() + 1, tab.editor.cursor_col() + 1), Some(Command::GoToLine)));

    let mut x = r.right();
    for (label, cmd) in items.iter().rev() {
        let w = label.width() as u16;
        if x < r.x + w + 20 {
            break;
        }
        x -= w;
        put(buf, x, r.y, label, w, t.status);
        if let Some(c) = cmd {
            app.layout.status_items.push((Rect::new(x, r.y, w, 1), *c));
        }
        x -= 1;
        put(buf, x, r.y, "│", 1, t.status);
    }
    let right_x = x;

    let mut lx = r.x;
    let mut notices = Vec::new();
    if doc.large {
        notices.push("LARGE FILE");
    }
    if doc.read_only && !tab.loading {
        notices.push("READ-ONLY");
    }
    if app.second_instance {
        notices.push("2ND INSTANCE");
    }
    for n in notices {
        let label = format!(" {n} ");
        lx += put(buf, lx, r.y, &label, right_x.saturating_sub(lx), t.status_notice);
    }
    let left = match app.message() {
        Some(m) => format!(" {m}"),
        None => {
            let name = doc.path().map_or_else(|| "Untitled".to_string(), |p| app.display_path(p));
            format!(" {}{}", name, if doc.is_dirty() { " ●" } else { "" })
        }
    };
    let max = right_x.saturating_sub(lx + 1);
    put(buf, lx, r.y, &truncate_left(&left, max as usize), max, t.status);
}

// ---- Popups ----------------------------------------------------------------------

fn render_completion(buf: &mut Buffer, app: &App, cursor: Position, area: Rect) {
    let Some(c) = &app.completion else { return };
    let t = &app.theme;
    let rows = c.filtered.len().min(10) as u16;
    if rows == 0 {
        return;
    }
    let start = c.selected.saturating_sub(rows as usize - 1);
    let labels: Vec<(String, String)> = c.filtered[start..start + rows as usize]
        .iter()
        .map(|&i| {
            let it = &c.items[i];
            (it.label.clone(), format!("{} {}", it.kind_name(), it.detail.clone().unwrap_or_default()))
        })
        .collect();
    let w = labels.iter().map(|(l, d)| l.width() + d.width().min(30) + 3).max().unwrap_or(10).min(70) as u16;
    let w = w.min(area.width);
    let below = cursor.y + 1 + rows < area.bottom();
    let y = if below { cursor.y + 1 } else { cursor.y.saturating_sub(rows) };
    let x = cursor.x.min(area.right().saturating_sub(w));
    for (i, (label, detail)) in labels.iter().enumerate() {
        let style = if start + i == c.selected { t.popup_selected } else { t.popup };
        let row = Rect::new(x, y + i as u16, w, 1);
        fill(buf, row, style);
        let used = put(buf, x + 1, row.y, label, w.saturating_sub(2), style);
        let dw = (w as usize).saturating_sub(used as usize + 3);
        if dw > 3 {
            let d: String = detail.chars().take(dw).collect();
            put(buf, row.right() - d.width() as u16 - 1, row.y, &d, dw as u16, style.patch(t.dim));
        }
    }
}

fn render_hover(buf: &mut Buffer, app: &App, cursor: Position, area: Rect) {
    let Some(text) = &app.hover else { return };
    let t = &app.theme;
    let max_w = (area.width as usize).saturating_sub(4).min(90);
    let mut lines: Vec<String> = Vec::new();
    for l in text.lines() {
        if l.is_empty() {
            lines.push(String::new());
        }
        let mut cur = String::new();
        for ch in l.chars() {
            if cur.width() + 1 > max_w {
                lines.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
    }
    let lines: Vec<String> = lines.into_iter().take(15).collect();
    let w = (lines.iter().map(|l| l.width()).max().unwrap_or(1) + 2) as u16;
    let h = lines.len() as u16;
    let y = if cursor.y > h + 2 { cursor.y - h } else { (cursor.y + 1).min(area.bottom().saturating_sub(h + 1)) };
    let x = cursor.x.min(area.right().saturating_sub(w));
    for (i, l) in lines.iter().enumerate() {
        let row = Rect::new(x, y + i as u16, w, 1);
        fill(buf, row, t.popup);
        put(buf, x + 1, row.y, l, w - 1, t.popup);
    }
}

// ---- Dialogs -----------------------------------------------------------------------

/// Splits `s` into lines of at most `width` columns at spaces.
fn wrap_text(s: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split(' ') {
        if !cur.is_empty() && cur.width() + 1 + word.width() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    lines.push(cur);
    lines
}

fn draw_box(buf: &mut Buffer, r: Rect, style: Style, title: Option<&str>, _t: &Theme) {
    fill(buf, r, style);
    if r.width < 2 || r.height < 2 {
        return;
    }
    let w = r.width as usize - 2;
    put(buf, r.x, r.y, &format!("┌{}┐", "─".repeat(w)), r.width, style);
    for y in r.y + 1..r.bottom() - 1 {
        put(buf, r.x, y, "│", 1, style);
        put(buf, r.right() - 1, y, "│", 1, style);
    }
    put(buf, r.x, r.bottom() - 1, &format!("└{}┘", "─".repeat(w)), r.width, style);
    if let Some(title) = title {
        let s = format!(" {title} ");
        let x = r.x + (r.width.saturating_sub(s.width() as u16)) / 2;
        put(buf, x, r.y, &s, r.width - 2, style.add_modifier(Modifier::BOLD));
    }
}

fn shadow(buf: &mut Buffer, r: Rect, area: Rect, t: &Theme) {
    let darken = |buf: &mut Buffer, x: u16, y: u16| {
        if x < area.right()
            && y < area.bottom()
            && let Some(cell) = buf.cell_mut((x, y))
        {
            cell.set_style(t.shadow);
        }
    };
    for y in r.y + 1..=r.bottom() {
        darken(buf, r.right(), y);
        darken(buf, r.right() + 1, y);
    }
    for x in r.x + 2..r.right() + 2 {
        darken(buf, x, r.bottom());
    }
}

/// Draws the open Dialog; returns where the text cursor goes.
fn render_dialog(buf: &mut Buffer, app: &mut App, area: Rect) -> Option<Position> {
    let theme = &app.theme;
    let d: &mut Dialog = app.dialog.as_mut()?;
    let w = d.width.min(area.width.saturating_sub(4)).max(20);
    let inner_w = w - 4;
    let list_rows: u16 = match &d.list {
        Some(l) => {
            if matches!(d.kind, DialogKind::QuickOpen | DialogKind::FindInProject | DialogKind::Help | DialogKind::Problems) {
                area.height.saturating_sub(14).clamp(5, 18)
            } else {
                (l.items.len() as u16).clamp(1, 12)
            }
        }
        None => 0,
    };
    // Word-wrap message lines to the Dialog width.
    let wrapped: Vec<String> = d.message.iter().flat_map(|m| wrap_text(m, (w - 4) as usize)).collect();
    d.message = wrapped;
    let checks_rows = if d.checks.is_empty() { 0 } else { 1 };
    let buttons_rows = if d.buttons.is_empty() { 0 } else { 2 };
    let h =
        2 + 1 + d.message.len() as u16 + d.inputs.len() as u16 + checks_rows + list_rows + if list_rows > 0 { 1 } else { 0 } + buttons_rows;
    let h = h.min(area.height.saturating_sub(2));
    let x = area.x + (area.width - w) / 2;
    let y = if matches!(d.kind, DialogKind::QuickOpen | DialogKind::FindInProject | DialogKind::Help | DialogKind::Problems) {
        area.y + 2
    } else {
        area.y + (area.height.saturating_sub(h)) / 2
    };
    let rect = Rect::new(x, y, w, h);
    d.area = rect;
    d.hit_boxes.clear();
    draw_box(buf, rect, theme.dialog, Some(&d.title), theme);
    shadow(buf, rect, area, theme);

    let mut cy = rect.y + 2;
    let cx = rect.x + 2;
    let bottom = rect.bottom() - 1;
    for m in &d.message {
        if cy >= bottom {
            break;
        }
        put(buf, cx, cy, m, inner_w, theme.dialog);
        cy += 1;
    }
    let mut cursor = None;
    let label_w = d.inputs.iter().map(|i| i.label.width()).max().unwrap_or(0) as u16;
    for (i, input) in d.inputs.iter_mut().enumerate() {
        if cy >= bottom {
            break;
        }
        let lw = if label_w > 0 { label_w + 1 } else { 0 };
        put(buf, cx, cy, &input.label, lw, theme.dialog);
        let fx = cx + lw;
        let fw = inner_w.saturating_sub(lw);
        let field = Rect::new(fx, cy, fw, 1);
        fill(buf, field, theme.input);
        // Keep the cursor visible within the field.
        let chars: Vec<char> = input.text.chars().collect();
        if input.cursor < input.scroll {
            input.scroll = input.cursor;
        } else if input.cursor >= input.scroll + fw as usize {
            input.scroll = input.cursor + 1 - fw as usize;
        }
        let visible: String = chars.iter().skip(input.scroll).take(fw as usize).collect();
        put(buf, fx, cy, &visible, fw, theme.input);
        if d.focus == Focus::Input(i) {
            let before: String = chars[input.scroll..input.cursor.min(chars.len())].iter().collect();
            cursor = Some(Position::new(fx + (before.width() as u16).min(fw.saturating_sub(1)), cy));
        }
        d.hit_boxes.push((field, Focus::Input(i)));
        cy += 1;
    }
    if !d.checks.is_empty() && cy < bottom {
        let mut x = cx;
        for (i, c) in d.checks.iter().enumerate() {
            let label = format!("[{}] {}", if c.checked { "x" } else { " " }, c.label);
            let style = if d.focus == Focus::Check(i) { theme.button_focused } else { theme.dialog };
            let used = put(buf, x, cy, &label, (rect.right() - 2).saturating_sub(x), style);
            d.hit_boxes.push((Rect::new(x, cy, used, 1), Focus::Check(i)));
            x += used + 3;
        }
        cy += 1;
    }
    if let Some(list) = &mut d.list {
        cy += 1;
        let rows = list_rows.min(bottom.saturating_sub(cy + buttons_rows));
        list.height = rows as usize;
        list.keep_visible();
        let lr = Rect::new(cx, cy, inner_w, rows);
        d.list_area = lr;
        fill(buf, lr, theme.input);
        for r in 0..rows as usize {
            let i = list.scroll + r;
            let Some(item) = list.items.get(i) else { break };
            let ry = cy + r as u16;
            let selected = i == list.selected;
            let style = if selected { theme.list_selected } else { theme.input };
            fill(buf, Rect::new(cx, ry, inner_w, 1), style);
            let mut x = cx + 1;
            for (ci, ch) in item.text.chars().enumerate() {
                let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
                if x + cw >= lr.right() {
                    break;
                }
                let st = if item.highlights.contains(&ci) { style.patch(theme.list_match) } else { style };
                let mut s = [0u8; 4];
                put(buf, x, ry, ch.encode_utf8(&mut s), cw, st);
                x += cw;
            }
            if !item.detail.is_empty() && x + 4 < lr.right() {
                let room = (lr.right() - x - 3) as usize;
                let detail = if item.detail.width() > room {
                    format!("{}…", item.detail.chars().take(room.saturating_sub(1)).collect::<String>())
                } else {
                    item.detail.clone()
                };
                let dx = if matches!(d.kind, DialogKind::Help) { lr.right() - detail.width() as u16 - 1 } else { x + 2 };
                put(buf, dx, ry, &detail, (lr.right() - dx).saturating_sub(1), if selected { style } else { style.patch(theme.dim) });
            }
        }
        if list.items.len() > rows as usize && rows > 0 {
            let info = format!(" {}/{} ", list.selected + 1, list.items.len());
            put(buf, lr.right().saturating_sub(info.len() as u16), lr.bottom().min(bottom - 1), &info, info.len() as u16, theme.dialog);
        }
        cy += rows;
    }
    if !d.buttons.is_empty() {
        let by = bottom - 1;
        let labels: Vec<String> = d.buttons.iter().map(|b| format!("< {b} >")).collect();
        let total: u16 = labels.iter().map(|l| l.width() as u16 + 2).sum();
        let mut x = rect.x + (w.saturating_sub(total)) / 2;
        for (i, l) in labels.iter().enumerate() {
            let style = if d.focus == Focus::Button(i) { theme.button_focused } else { theme.button };
            let used = put(buf, x, by, l, rect.right().saturating_sub(x + 1), style);
            d.hit_boxes.push((Rect::new(x, by, used, 1), Focus::Button(i)));
            x += used + 2;
        }
    }
    let _ = cy;
    cursor
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use crate::app::{App, AppEvent};
    use crate::command::Command;

    fn draw(app: &mut App, term: &mut Terminal<TestBackend>) {
        term.draw(|f| super::render(f, app)).unwrap();
    }

    fn row(term: &Terminal<TestBackend>, y: u16) -> String {
        let buf = term.backend().buffer();
        (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect()
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle(AppEvent::Term(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))));
    }

    /// One test (not several) because App::new reads XDG paths from the environment.
    #[test]
    fn layout_rulers_current_line_and_theme_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config/pic-editor");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(config_dir.join("config.toml"), "[editor]\nrulers = [10]\n[session]\nrestore = false\n").unwrap();
        // SAFETY: no other test reads these variables.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", tmp.path().join("config"));
            std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        }
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("a.txt"), "hello\nworld\n").unwrap();
        std::fs::write(project.join(".env"), "SECRET=1\n").unwrap();
        let (tx, _rx) = mpsc::channel();
        // Opening the folder (as `pe` or `pe DIR` does), then a file in it.
        let mut app = App::new(project.clone(), None, tx);
        app.open_path(&project.join("a.txt"));
        let mut term = Terminal::new(TestBackend::new(70, 10)).unwrap();
        draw(&mut app, &mut term);

        // The Explorer's title shares a row with the Tab bar, which starts right of the Explorer.
        let title_row = row(&term, 1);
        assert!(title_row.starts_with(" File Explorer"), "{title_row:?}");
        let explorer_w = app.layout.explorer_title.width as usize;
        assert!(title_row[explorer_w..].contains("a.txt"), "tab bar is right of the Explorer: {title_row:?}");
        assert!(app.layout.tab_bar.x as usize > explorer_w);

        // Current line highlight spans the whole width of the editing area.
        let view = app.tabs[app.active].editor.view;
        let buf = term.backend().buffer();
        let cl = app.theme.current_line.bg;
        assert_eq!(buf[(view.right() - 1, view.y)].bg, cl.unwrap(), "end of the cursor line");
        assert_ne!(buf[(view.right() - 1, view.y + 1)].bg, cl.unwrap(), "other lines aren't tinted");

        // A Ruler at column 10 is drawn on every row, including past the end of the file.
        let rx = view.x + 9;
        for y in view.y..view.bottom() {
            assert_eq!(buf[(rx, y)].symbol(), "│", "ruler at row {y}");
        }

        // Theme preview follows the selection; Escape restores the original theme.
        assert_eq!(app.theme.name, "classic");
        app.execute(Command::ChooseTheme);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.theme.name, "dark", "preview while focused");
        key(&mut app, KeyCode::Down);
        assert_eq!(app.theme.name, "light");
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.theme.name, "classic", "cancel restores");
        assert!(!std::fs::read_to_string(config_dir.join("config.toml")).unwrap().contains("theme"), "cancel doesn't save");

        // Hiding hidden files is saved in the Project config (.pic-editor/config.toml).
        let has_env = |app: &App| app.explorer.nodes.iter().any(|n| n.name == ".env");
        assert!(has_env(&app), "shown by default");
        assert_eq!(app.command_label(Command::ToggleHiddenFiles), "Hide Hidden Files");
        app.execute(Command::ToggleHiddenFiles);
        assert!(!has_env(&app));
        assert_eq!(app.command_label(Command::ToggleHiddenFiles), "Show Hidden Files");
        let saved = std::fs::read_to_string(project.join(".pic-editor/config.toml")).unwrap();
        assert!(saved.contains("[files]\nshow_hidden = false"), "{saved}");
        // A new App on the same Project remembers it.
        let (tx2, _rx2) = mpsc::channel();
        let mut again = App::new(project.clone(), None, tx2);
        assert!(!has_env(&again));
        again.shutdown();

        // Applying saves the theme to the config file.
        app.execute(Command::ChooseTheme);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.theme.name, "dark");
        let saved = std::fs::read_to_string(config_dir.join("config.toml")).unwrap();
        assert!(saved.contains("theme = \"dark\"") && saved.contains("rulers = [10]"), "{saved}");
        app.shutdown();
        drop(app);

        // `pe FILE` shows just the file: no File Explorer, the Tab bar spans
        // the whole width, and the folder's Session is left alone.
        let session_path =
            std::fs::read_dir(tmp.path().join("state/pic-editor/projects")).unwrap().next().unwrap().unwrap().path().join("session.json");
        let session_before = std::fs::read(&session_path).ok();
        let (tx3, _rx3) = mpsc::channel();
        let mut single = App::new(project.clone(), Some(project.join("a.txt")), tx3);
        assert!(single.single_file);
        assert!(!single.explorer.visible);
        assert_eq!(single.tabs.len(), 1);
        let mut term = Terminal::new(TestBackend::new(70, 10)).unwrap();
        draw(&mut single, &mut term);
        let tab_row = row(&term, 1);
        assert!(tab_row.starts_with(" a.txt"), "Tabs start at the left edge: {tab_row:?}");
        assert!(!tab_row.contains("File Explorer"));
        // Without a Session there's no Hot exit: quitting with changes asks.
        single.editor().insert_text(b"edit");
        single.execute(Command::Quit);
        assert!(!single.should_quit);
        assert!(matches!(single.dialog.as_ref().map(|d| &d.kind), Some(crate::dialog::DialogKind::ConfirmQuit)));
        single.dialog = None;
        single.shutdown();
        assert_eq!(std::fs::read(&session_path).ok(), session_before, "the folder's Session isn't overwritten");
    }
}
