mod form;
mod view;

use std::io::{self, IsTerminal, Stdout};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::ListState;
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

use self::form::{Form, Input};
use crate::ssh;
use crate::store::{Database, Store};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Profiles,
    Keys,
}

#[derive(Default)]
enum Overlay {
    #[default]
    None,
    Search,
    Form(Form),
    Confirm(String),
}

enum Step {
    KeepOpen,
    Connect(String),
    Quit,
}

struct App {
    data_dir: Option<PathBuf>,
    db: Database,
    keys: Vec<String>,
    page: Page,
    search: Input,
    list: ListState,
    overlay: Overlay,
    status: Option<(String, bool)>,
}

impl App {
    fn new(data_dir: Option<PathBuf>) -> Result<Self> {
        let db = Store::open(data_dir.clone())?.read()?;
        let mut app = Self {
            data_dir,
            db,
            keys: Vec::new(),
            page: Page::Profiles,
            search: Input::default(),
            list: ListState::default(),
            overlay: Overlay::None,
            status: None,
        };
        app.select(None);
        Ok(app)
    }

    fn open(&self) -> Result<Store> {
        Store::open(self.data_dir.clone())
    }

    fn items(&self) -> Vec<&str> {
        let query = self.search.value().to_ascii_lowercase();
        match self.page {
            Page::Profiles => self
                .db
                .profiles
                .iter()
                .filter(|(name, profile)| profile.matches(name, &query))
                .map(|(name, _)| name.as_str())
                .collect(),
            Page::Keys => self
                .keys
                .iter()
                .filter(|alias| alias.contains(&query))
                .map(String::as_str)
                .collect(),
        }
    }

    fn selected(&self) -> Option<&str> {
        self.items().get(self.list.selected()?).copied()
    }

    fn select(&mut self, name: Option<&str>) {
        let items = self.items();
        let selected = name
            .and_then(|name| items.iter().position(|item| *item == name))
            .or_else(|| (!items.is_empty()).then_some(0));
        self.list.select(selected);
    }

    fn reload(&mut self, selected: Option<&str>) -> Result<()> {
        let store = self.open()?;
        let db = store.read()?;
        if self.page == Page::Keys {
            self.keys = store.keys()?.list()?;
        }
        self.db = db;
        self.select(selected);
        Ok(())
    }

    fn move_selection(&mut self, delta: isize) {
        let count = self.items().len();
        if count > 0 {
            let selected = self.list.selected().unwrap_or(0);
            self.list
                .select(Some(selected.saturating_add_signed(delta).min(count - 1)));
        }
    }

    fn connect(&self, name: &str) -> Result<Command> {
        let store = self.open()?;
        let db = store.read()?;
        let profile = db
            .profiles
            .get(name)
            .with_context(|| format!("no profile named {name:?}"))?;
        let identity = store.identity(profile)?;
        ssh::command(profile, identity.as_deref())
    }

    fn paste(&mut self, text: &str) {
        match &mut self.overlay {
            Overlay::Search => {
                self.search.insert(text);
                self.select(None);
            }
            Overlay::Form(form) => form.input().insert(text),
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) -> Result<Step> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(Step::Quit);
        }
        if !matches!(self.overlay, Overlay::None) {
            self.overlay_key(key)?;
            return Ok(Step::KeepOpen);
        }

        let selected = self.selected().map(str::to_owned);
        match key.code {
            KeyCode::Char('q') => return Ok(Step::Quit),
            KeyCode::Tab | KeyCode::BackTab => {
                self.page = match self.page {
                    Page::Profiles => Page::Keys,
                    Page::Keys => Page::Profiles,
                };
                self.search = Input::default();
                self.select(None);
                self.reload(None)?;
                self.status = None;
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::PageDown => self.move_selection(10),
            KeyCode::PageUp => self.move_selection(-10),
            KeyCode::Home => self.move_selection(isize::MIN),
            KeyCode::End => self.move_selection(isize::MAX),
            KeyCode::Char('/') => self.overlay = Overlay::Search,
            KeyCode::Esc => {
                self.search = Input::default();
                self.select(selected.as_deref());
            }
            KeyCode::Char('r') => {
                self.reload(selected.as_deref())?;
                self.status = Some(("Reloaded from disk".into(), false));
            }
            KeyCode::Char('n') => {
                self.status = None;
                self.overlay = Overlay::Form(match self.page {
                    Page::Profiles => Form::profile(None),
                    Page::Keys => Form::import(),
                });
            }
            KeyCode::Char('e') if self.page == Page::Profiles => {
                if let Some(name) = selected {
                    self.status = None;
                    self.overlay =
                        Overlay::Form(Form::profile(Some((&name, &self.db.profiles[&name]))));
                }
            }
            KeyCode::Char('d') => {
                if let Some(name) = selected {
                    self.status = None;
                    self.overlay = Overlay::Confirm(name);
                }
            }
            KeyCode::Enter if self.page == Page::Profiles => {
                if let Some(name) = selected {
                    return Ok(Step::Connect(name));
                }
            }
            _ => {}
        }
        Ok(Step::KeepOpen)
    }

    fn overlay_key(&mut self, key: KeyEvent) -> Result<()> {
        if key.code == KeyCode::Esc {
            self.overlay = Overlay::None;
            self.status = None;
            return Ok(());
        }
        match &mut self.overlay {
            Overlay::Search => {
                if key.code == KeyCode::Enter {
                    self.overlay = Overlay::None;
                } else {
                    self.search.key(key);
                    self.select(None);
                }
            }
            Overlay::Form(form) if key.code != KeyCode::Enter => form.key(key),
            Overlay::Form(form) => {
                let store = Store::open(self.data_dir.clone())?;
                let name = form.save(&store)?;
                drop(store);
                self.overlay = Overlay::None;
                self.search = Input::default();
                self.reload(Some(&name))?;
                let verb = if self.page == Page::Keys {
                    "Imported"
                } else {
                    "Saved"
                };
                self.status = Some((format!("{verb} {name}"), false));
            }
            Overlay::Confirm(name) if key.code == KeyCode::Char('y') => {
                let name = name.clone();
                let store = self.open()?;
                let mut db = store.read()?;
                self.overlay = Overlay::None;
                match self.page {
                    Page::Profiles => store.remove_profile(&mut db, &name)?,
                    Page::Keys => store.remove_key(&db, &name)?,
                }
                drop(store);
                self.reload(None)?;
                self.status = Some((format!("Removed {name}"), false));
            }
            Overlay::Confirm(_) if key.code == KeyCode::Char('n') => self.overlay = Overlay::None,
            _ => {}
        }
        Ok(())
    }
}

struct Screen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    active: bool,
}

impl Screen {
    fn open() -> Result<Self> {
        let mut screen = Self {
            terminal: Terminal::new(CrosstermBackend::new(io::stdout()))?,
            active: false,
        };
        screen.resume()?;
        Ok(screen)
    }

    fn resume(&mut self) -> Result<()> {
        enable_raw_mode()?;
        self.active = true;
        execute!(
            self.terminal.backend_mut(),
            EnterAlternateScreen,
            EnableBracketedPaste
        )?;
        self.terminal.clear()?;
        Ok(())
    }

    fn suspend(&mut self) -> Result<()> {
        if self.active {
            let raw = disable_raw_mode();
            let screen = execute!(
                self.terminal.backend_mut(),
                DisableBracketedPaste,
                LeaveAlternateScreen,
                Show
            );
            raw?;
            screen?;
            self.active = false;
        }
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.suspend();
    }
}

pub fn is_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn run(data_dir: Option<PathBuf>) -> Result<()> {
    ensure!(
        is_terminal(),
        "the terminal workspace requires an interactive terminal"
    );
    let mut app = App::new(data_dir)?;
    let exit = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&exit))?;
    }
    // SSH shares the foreground terminal. Let it handle interrupt and quit signals
    // during the session while keeping the workspace alive for the return.
    let interrupted = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGQUIT] {
        signal_hook::flag::register(signal, Arc::clone(&interrupted))?;
    }
    let mut screen = Screen::open()?;
    screen.terminal.draw(|frame| view::draw(frame, &mut app))?;
    while !exit.load(Ordering::Relaxed) {
        if !event::poll(Duration::from_millis(200))? {
            continue;
        }
        let result = match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
            Event::Paste(text) => {
                app.paste(&text);
                Ok(Step::KeepOpen)
            }
            Event::Resize(_, _) => Ok(Step::KeepOpen),
            _ => continue,
        };
        match result {
            Ok(Step::Quit) => break,
            Ok(Step::KeepOpen) => {}
            Ok(Step::Connect(name)) => match app.connect(&name) {
                Ok(mut ssh) => {
                    screen.suspend()?;
                    let status = ssh.status().context("start OpenSSH (ssh)");
                    if exit.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    screen.resume()?;
                    app.status = match status {
                        Ok(status) if status.success() => {
                            Some((format!("Disconnected from {name}"), false))
                        }
                        Ok(status) => Some((format!("{name}: SSH ended with {status}"), true)),
                        Err(err) => Some((format!("{err:#}"), true)),
                    };
                }
                Err(err) => app.status = Some((format!("{err:#}"), true)),
            },
            Err(err) => app.status = Some((format!("{err:#}"), true)),
        }
        screen.terminal.draw(|frame| view::draw(frame, &mut app))?;
    }
    screen.suspend()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_form_rejects_an_edit_based_on_a_stale_snapshot() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut app = App::new(Some(temp.path().join("data")))?;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.key(key(KeyCode::Char('n')))?;
        app.paste("db-prod");
        app.key(key(KeyCode::Tab))?;
        app.paste("db.example.com");
        app.key(key(KeyCode::Enter))?;
        assert_eq!(app.selected(), Some("db-prod"));
        app.key(key(KeyCode::Char('e')))?;

        let store = app.open()?;
        let mut db = store.read()?;
        let mut profile = db.profiles["db-prod"].clone();
        profile.port = Some(2222);
        store.save_profile(&mut db, "db-prod", profile, true)?;
        drop(store);

        let error = app.key(key(KeyCode::Enter)).err().unwrap();
        assert!(error.to_string().contains("changed on disk"));
        assert!(matches!(app.overlay, Overlay::Form(_)));
        assert_eq!(app.open()?.read()?.profiles["db-prod"].port, Some(2222));
        Ok(())
    }
}
