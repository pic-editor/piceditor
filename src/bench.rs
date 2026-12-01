//! Performance budgets, run in CI with
//! `cargo test --release -- --ignored --test-threads=1 budget_`.
//!
//! - Starting the editor and drawing the first frame: under 50 ms.
//! - Opening a 1 GB file and drawing its first screen: under 100 ms.

use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::App;

/// Points config and state at a temp dir so the user's real files are never touched.
fn isolate(dir: &Path) {
    // SAFETY: the budget tests run with --test-threads=1, so nothing reads the
    // environment concurrently.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        std::env::set_var("XDG_STATE_HOME", dir.join("state"));
    }
}

fn first_frame(app: &mut App) {
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    terminal.draw(|f| crate::ui::render(f, app)).unwrap();
}

fn report(name: &str, took: Duration, budget: Duration) {
    eprintln!("{name}: {took:?} (budget {budget:?})");
    assert!(took < budget, "{name} took {took:?}, over the {budget:?} budget");
}

#[test]
#[ignore]
fn budget_startup_first_frame() {
    let tmp = tempfile::tempdir().unwrap();
    isolate(tmp.path());
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/main.rs"), "fn main() {\n    println!(\"hi\");\n}\n".repeat(200)).unwrap();
    let (tx, _rx) = mpsc::channel();

    let t = Instant::now();
    let mut app = App::new(project.clone(), Some(project.join("src/main.rs")), tx);
    first_frame(&mut app);
    report("startup + first frame", t.elapsed(), Duration::from_millis(50));
    app.shutdown();
}

#[test]
#[ignore]
fn budget_large_file_first_frame() {
    let tmp = tempfile::tempdir().unwrap();
    isolate(tmp.path());
    let big = tmp.path().join("big.txt");
    {
        let mut w = BufWriter::new(std::fs::File::create(&big).unwrap());
        let line = b"The quick brown fox jumps over the lazy dog, 0123456789 abcdefghij\n";
        for _ in 0..(1usize << 30) / line.len() {
            w.write_all(line).unwrap();
        }
    }
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(tmp.path().to_path_buf(), None, tx);

    let t = Instant::now();
    app.open_path(&big).unwrap();
    first_frame(&mut app);
    report("1 GB open + first frame", t.elapsed(), Duration::from_millis(100));

    // The full index arrives in the background; report how long that takes.
    let t = Instant::now();
    loop {
        let ev = rx.recv_timeout(Duration::from_secs(30)).expect("index never finished");
        let loaded = matches!(ev, crate::app::AppEvent::Loaded { .. });
        app.handle(ev);
        if loaded {
            break;
        }
    }
    eprintln!("1 GB background index ready after another {:?}", t.elapsed());
    assert!(!app.tab().loading);
    app.shutdown();
}
