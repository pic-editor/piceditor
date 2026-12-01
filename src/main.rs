mod app;
#[cfg(test)]
mod bench;
mod clipboard;
mod command;
mod config;
mod dialog;
mod document;
mod editor;
mod editorconfig;
mod explorer;
mod git;
mod journal;
mod keymap;
mod language;
mod lsp;
mod menu;
#[cfg(test)]
mod screenshot;
mod search;
mod session;
mod syntax;
mod theme;
mod ui;

use std::io::stdout;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{execute, terminal};

use app::{App, AppEvent};

const USAGE: &str = "usage: pe [FILE | FOLDER]

  pe                     open the current folder as the Project
  pe FOLDER              open FOLDER as the Project
  pe FILE                open FILE (the current folder is the Project)
  pe --init-config       write a starter config (with language servers found on PATH)
  pe --init-config --force   overwrite an existing config
  pe --check-config      validate the config file
  pe --version

https://github.com/pic-editor/piceditor";

/// How often periodic work (journal flushes, disk checks) runs when idle.
const TICK: Duration = Duration::from_millis(250);

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let arg = args.next().map(PathBuf::from);
    let second = args.next();
    if let Some(p) = &arg {
        match p.to_str() {
            Some("-h" | "--help") => {
                println!("PIC Editor {}\n\n{USAGE}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("-V" | "--version") => {
                println!("pe {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--init-config") => {
                let force = second.as_deref().and_then(|s| s.to_str()) == Some("--force");
                return init_config(force);
            }
            Some("--check-config") => return check_config(),
            Some(s) if s.starts_with("--") => anyhow::bail!("unknown option {s}\n\n{USAGE}"),
            _ => {}
        }
    }
    if second.is_some() {
        anyhow::bail!("{USAGE}");
    }

    let cwd = std::env::current_dir().context("reading the current directory")?;
    let (project, file) = match arg {
        Some(p) if p.is_dir() => (p.canonicalize()?, None),
        Some(p) => (cwd.canonicalize().unwrap_or(cwd.clone()), Some(if p.is_absolute() { p } else { cwd.join(p) })),
        None => (cwd.canonicalize().unwrap_or(cwd), None),
    };

    let (tx, rx) = mpsc::channel();
    let mut app = App::new(project, file, tx.clone());

    let mut terminal = ratatui::init();
    let mouse = app.config.mouse;
    let result = setup_terminal(mouse).and_then(|enhanced| {
        // Terminal input is read on its own thread and merged with background events.
        let input_tx = tx.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = event::read() {
                if input_tx.send(AppEvent::Term(ev)).is_err() {
                    break;
                }
            }
        });
        let result = run(&mut terminal, &mut app, &rx);
        if enhanced {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        result
    });
    app.shutdown();
    restore_terminal();
    result
}

/// Enables mouse, bracketed paste, focus events, and the kitty keyboard
/// protocol when supported (which lets Cmd reach us on macOS).
fn setup_terminal(mouse: bool) -> Result<bool> {
    // `ratatui::init` already enabled raw mode + the alternate screen and
    // installed a panic hook restoring them; chain our extras in front of it.
    let terminal_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), PopKeyboardEnhancementFlags, DisableBracketedPaste, DisableMouseCapture, DisableFocusChange);
        terminal_hook(info);
    }));
    let enhanced = terminal::supports_keyboard_enhancement().unwrap_or(false);
    execute!(stdout(), EnableBracketedPaste, EnableFocusChange)?;
    if mouse {
        execute!(stdout(), EnableMouseCapture)?;
    }
    if enhanced {
        execute!(
            stdout(),
            PushKeyboardEnhancementFlags(
                KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
            )
        )?;
    }
    Ok(enhanced)
}

fn restore_terminal() {
    let _ = execute!(stdout(), DisableBracketedPaste, DisableMouseCapture, DisableFocusChange);
    ratatui::restore();
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App, rx: &mpsc::Receiver<AppEvent>) -> Result<()> {
    while !app.should_quit {
        terminal.draw(|f| ui::render(f, app))?;
        app.after_frame();
        match rx.recv_timeout(TICK) {
            Ok(ev) => {
                app.handle(ev);
                // Drain whatever else is queued before redrawing.
                while let Ok(ev) = rx.try_recv() {
                    app.handle(ev);
                    if app.should_quit {
                        break;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        app.tick();
    }
    Ok(())
}

/// `pe --init-config`: writes a commented starter config. Language servers
/// found on PATH are filled in with absolute paths (the only time PATH is
/// searched, and only because the user asked).
fn init_config(force: bool) -> Result<()> {
    let path = config::Config::path();
    if path.exists() && !force {
        anyhow::bail!("{} already exists (use --init-config --force to overwrite)", path.display());
    }
    std::fs::create_dir_all(config::config_dir())?;
    let (text, found) = config::starter_config(true);
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    println!("Wrote {}", path.display());
    if found.is_empty() {
        println!("No known language servers were found on PATH; examples are commented out in the file.");
    } else {
        println!("Language servers found on PATH:");
        for f in found {
            println!("  {f}");
        }
    }
    Ok(())
}

/// `pe --check-config`: validates the config file and the configured servers.
fn check_config() -> Result<()> {
    let path = config::Config::path();
    if !path.exists() {
        println!("{} doesn't exist; defaults are used (create one with `pe --init-config`)", path.display());
        return Ok(());
    }
    let cwd = std::env::current_dir().ok();
    let (config, mut errors) = config::Config::load_for(cwd.as_deref());
    errors.extend(keymap::Keymap::new(&config.keybindings).1.into_iter().map(|e| format!("keybindings: {e}")));
    let (servers, lsp_errors) = lsp::servers_by_language(&config.lsp);
    errors.extend(lsp_errors);
    let mut commands: Vec<&String> = servers.values().map(|s| &s.command).collect();
    commands.sort();
    commands.dedup();
    for c in commands {
        let expanded =
            c.strip_prefix("~/").map_or_else(|| PathBuf::from(c), |r| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(r));
        if !expanded.is_file() {
            errors.push(format!("language server not found: {c}"));
        }
    }
    if !config.lsp_enabled {
        println!("note: [lsp] enabled = false, so no language server runs");
    }
    for name in &config.lsp_from_project {
        println!("note: lsp.{name} sets its command in .pic-editor/config.toml; it runs only after you allow it in the editor");
    }
    if errors.is_empty() {
        println!("{}: OK", path.display());
        Ok(())
    } else {
        println!("{}: {} problem{}", path.display(), errors.len(), if errors.len() == 1 { "" } else { "s" });
        for e in &errors {
            println!("  {e}");
        }
        std::process::exit(1);
    }
}
