//! Renders the real interface to SVG images for the documentation.
//! Regenerate with `make screenshots` (an ignored test, so it never runs in CI).

use std::fmt::Write as _;
use std::path::Path;
use std::sync::mpsc;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier};

use crate::app::{App, AppEvent};

const CELL_W: f32 = 8.4;
const CELL_H: f32 = 18.0;
const FONT_SIZE: f32 = 14.0;
const PAD: f32 = 14.0;
const TITLE_H: f32 = 30.0;

/// RGB for a terminal color (xterm defaults for named and indexed colors).
fn rgb(c: Color, default: (u8, u8, u8)) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Reset => default,
        Color::Black => BASE[0],
        Color::Red => BASE[1],
        Color::Green => BASE[2],
        Color::Yellow => BASE[3],
        Color::Blue => BASE[4],
        Color::Magenta => BASE[5],
        Color::Cyan => BASE[6],
        Color::Gray => BASE[7],
        Color::DarkGray => BASE[8],
        Color::LightRed => BASE[9],
        Color::LightGreen => BASE[10],
        Color::LightYellow => BASE[11],
        Color::LightBlue => BASE[12],
        Color::LightMagenta => BASE[13],
        Color::LightCyan => BASE[14],
        Color::White => BASE[15],
        Color::Indexed(i) if i < 16 => BASE[i as usize],
        Color::Indexed(i) if i >= 232 => {
            let v = 8 + (i - 232) * 10;
            (v, v, v)
        }
        Color::Indexed(i) => {
            let i = i - 16;
            let step = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
            (step(i / 36), step((i / 6) % 6), step(i % 6))
        }
    }
}

fn hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Converts a rendered buffer to an SVG that looks like a terminal window.
pub fn buffer_to_svg(buf: &Buffer, title: &str) -> String {
    let (w, h) = (buf.area.width, buf.area.height);
    let width = PAD * 2.0 + w as f32 * CELL_W;
    let height = TITLE_H + PAD * 2.0 + h as f32 * CELL_H;
    let (fg0, bg0) = ((204, 204, 204), (0, 0, 0));
    let mut svg = String::new();
    let _ = write!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{height:.0}" viewBox="0 0 {width:.1} {height:.1}" role="img" aria-label="{title}">
<rect width="100%" height="100%" rx="10" fill="#1d1f21"/>
<circle cx="20" cy="15" r="6" fill="#ff5f57"/><circle cx="40" cy="15" r="6" fill="#febc2e"/><circle cx="60" cy="15" r="6" fill="#28c840"/>
<text x="{:.1}" y="20" fill="#9a9a9a" font-family="-apple-system, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="13" text-anchor="middle">{title}</text>
<g font-family="SFMono-Regular, Menlo, Consolas, 'DejaVu Sans Mono', 'Liberation Mono', monospace" font-size="{FONT_SIZE}" xml:space="preserve">
"##,
        width / 2.0
    );
    let ox = PAD;
    let oy = TITLE_H + PAD;
    for y in 0..h {
        let ry = oy + y as f32 * CELL_H;
        // Background runs.
        let mut x = 0;
        while x < w {
            let bg = rgb(buf[(x, y)].bg, bg0);
            let start = x;
            while x < w && rgb(buf[(x, y)].bg, bg0) == bg {
                x += 1;
            }
            let _ = writeln!(
                svg,
                r#"<rect x="{:.1}" y="{ry:.1}" width="{:.1}" height="{CELL_H:.1}" fill="{}"/>"#,
                ox + start as f32 * CELL_W,
                (x - start) as f32 * CELL_W + 0.4,
                hex(bg)
            );
        }
        // Words (runs of non-space cells with one style) are placed at their own
        // column and stretched to their cells, so the grid lines up whatever
        // monospace font the viewer has and however it treats spaces.
        let mut x = 0;
        while x < w {
            let cell = &buf[(x, y)];
            if cell.symbol() == " " || cell.symbol().is_empty() {
                x += 1;
                continue;
            }
            let style = (rgb(cell.fg, fg0), cell.modifier);
            let start = x;
            let mut text = String::new();
            let mut cells = 0;
            while x < w {
                let c = &buf[(x, y)];
                if c.symbol() == " " || (rgb(c.fg, fg0), c.modifier) != style {
                    break;
                }
                text.push_str(c.symbol());
                cells += 1;
                x += 1;
            }
            let (fg, m) = style;
            let mut attrs = String::new();
            if m.contains(Modifier::BOLD) {
                attrs.push_str(r#" font-weight="bold""#);
            }
            if m.contains(Modifier::ITALIC) {
                attrs.push_str(r#" font-style="italic""#);
            }
            if m.contains(Modifier::UNDERLINED) {
                attrs.push_str(r#" text-decoration="underline""#);
            }
            let _ = writeln!(
                svg,
                r#"<text x="{:.1}" y="{:.1}" fill="{}" textLength="{:.1}" lengthAdjust="spacingAndGlyphs"{attrs}>{}</text>"#,
                ox + start as f32 * CELL_W,
                ry + CELL_H * 0.75,
                hex(fg),
                cells as f32 * CELL_W,
                escape(&text)
            );
        }
    }
    svg.push_str("</g>\n</svg>\n");
    svg
}

fn key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.handle(AppEvent::Term(Event::Key(KeyEvent::new(code, mods))));
}

/// Builds an App on this repository with a given theme and returns it with a terminal.
fn app_for(tmp: &Path, theme: &str) -> (App, Terminal<TestBackend>) {
    let config = tmp.join("config/pic-editor");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!("theme = \"{theme}\"\n[editor]\nrulers = [100]\n[session]\nrestore = false\n[git]\nenabled = false\n[files]\nexclude = [\"GLOSSARY.md\", \"target\", \"dist\", \".claude\"]\n"),
    )
    .unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();
    // Compile the grammar up front so the first frame is highlighted.
    crate::syntax::warm(crate::language::Language::Rust);
    let (tx, _rx) = mpsc::channel();
    let mut app = App::new(repo.clone(), Some(repo.join("src/editor.rs")), tx);
    app.explorer.reveal(&repo.join("src/editor.rs"));
    let ed = app.editor();
    let pos = ed.doc.line_start(165);
    ed.go_to(pos + 8);
    ed.center_cursor();
    (app, Terminal::new(TestBackend::new(118, 34)).unwrap())
}

#[test]
#[ignore]
fn generate_screenshots() {
    let tmp = tempfile::tempdir().unwrap();
    // SAFETY: run alone (`make screenshots`), nothing else reads these.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", tmp.path().join("config"));
        std::env::set_var("XDG_STATE_HOME", tmp.path().join("state"));
        std::env::set_var("COLORTERM", "truecolor");
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/images");
    std::fs::create_dir_all(&out).unwrap();

    for theme in crate::theme::THEMES {
        let (mut app, mut term) = app_for(tmp.path(), theme);
        term.draw(|f| crate::ui::render(f, &mut app)).unwrap();
        let name = if *theme == "classic" { "screenshot.svg".to_string() } else { format!("screenshot-{theme}.svg") };
        std::fs::write(out.join(name), buffer_to_svg(term.backend().buffer(), &format!("pe: {theme} theme"))).unwrap();
        app.shutdown();
        assert!(!app.second_instance, "each screenshot must own the project");
    }

    // The File > Explorer Submenu.
    let (mut app, mut term) = app_for(tmp.path(), "classic");
    key(&mut app, KeyCode::Char('f'), KeyModifiers::ALT);
    for _ in 0..6 {
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    }
    key(&mut app, KeyCode::Right, KeyModifiers::NONE);
    term.draw(|f| crate::ui::render(f, &mut app)).unwrap();
    std::fs::write(out.join("screenshot-menu.svg"), buffer_to_svg(term.backend().buffer(), "pe: menus")).unwrap();
    app.shutdown();
    // Release this instance's project lock before the next one starts.
    drop(app);

    // The theme picker.
    let (mut app, mut term) = app_for(tmp.path(), "dark");
    assert!(!app.second_instance);
    app.execute(crate::command::Command::ChooseTheme);
    term.draw(|f| crate::ui::render(f, &mut app)).unwrap();
    std::fs::write(out.join("screenshot-themes.svg"), buffer_to_svg(term.backend().buffer(), "pe: theme picker")).unwrap();
    app.shutdown();
}
