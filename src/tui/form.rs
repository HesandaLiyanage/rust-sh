use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Line;

use crate::store::{Profile, Store};

#[derive(Default)]
pub(super) struct Input {
    value: String,
    cursor: usize,
}

impl Input {
    fn new(value: String) -> Self {
        let cursor = value.len();
        Self { value, cursor }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn insert(&mut self, text: &str) {
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            self.value.insert(self.cursor, ch);
            self.cursor += ch.len_utf8();
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        let previous = || {
            self.value[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i)
        };
        let next = || {
            self.cursor
                + self.value[self.cursor..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8)
        };
        match key.code {
            KeyCode::Left => self.cursor = previous(),
            KeyCode::Right => self.cursor = next(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.value.len(),
            KeyCode::Backspace => {
                let start = previous();
                self.value.drain(start..self.cursor);
                self.cursor = start;
            }
            KeyCode::Delete => {
                self.value.drain(self.cursor..next());
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.insert(ch.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }

    pub fn visible(&self, width: u16) -> (&str, u16) {
        let mut start = self.cursor;
        let mut cells = 0;
        for (index, ch) in self.value[..self.cursor].char_indices().rev() {
            let size = Line::from(ch.to_string()).width() as u16;
            if cells + size >= width {
                break;
            }
            cells += size;
            start = index;
        }
        (&self.value[start..], cells)
    }
}

enum Kind {
    Add,
    Edit { name: String, original: Profile },
    Import,
}

pub(super) struct Form {
    kind: Kind,
    pub fields: Vec<(&'static str, Input)>,
    pub active: usize,
}

impl Form {
    pub fn profile(existing: Option<(&str, &Profile)>) -> Self {
        let kind = existing.map_or(Kind::Add, |(name, profile)| Kind::Edit {
            name: name.to_owned(),
            original: profile.clone(),
        });
        let mut fields = Vec::new();
        if existing.is_none() {
            fields.push(("Profile name", Input::default()));
        }
        let profile = existing.map(|(_, profile)| profile);
        fields.extend([
            (
                "Host",
                Input::new(profile.map_or_else(String::new, |p| p.host.clone())),
            ),
            (
                "SSH user",
                Input::new(profile.and_then(|p| p.user.clone()).unwrap_or_default()),
            ),
            (
                "Port",
                Input::new(
                    profile
                        .and_then(|p| p.port)
                        .map_or_else(String::new, |port| port.to_string()),
                ),
            ),
            (
                "Key alias",
                Input::new(profile.and_then(|p| p.key.clone()).unwrap_or_default()),
            ),
            (
                "Tags",
                Input::new(profile.map_or_else(String::new, |p| {
                    p.tags.iter().cloned().collect::<Vec<_>>().join(", ")
                })),
            ),
        ]);
        Self {
            kind,
            fields,
            active: 0,
        }
    }

    pub fn import() -> Self {
        Self {
            kind: Kind::Import,
            fields: vec![
                ("Key alias", Input::default()),
                ("Key file path", Input::default()),
            ],
            active: 0,
        }
    }

    pub fn title(&self) -> String {
        match &self.kind {
            Kind::Add => "New SSH profile".into(),
            Kind::Edit { name, .. } => format!("Edit {name}"),
            Kind::Import => "Import private key".into(),
        }
    }

    pub fn hint(&self) -> &'static str {
        match self.fields[self.active].0 {
            "Host" => "Hostname, IP address, or SSH config alias.",
            "Key alias" if !matches!(self.kind, Kind::Import) => {
                "Imported alias. Leave blank to use SSH defaults."
            }
            "Key alias" => "Lowercase name to use when assigning this key.",
            "Tags" => "Separate tags with commas, e.g. prod, database.",
            "Key file path" => "Path to a PEM or OpenSSH private key. ~/ works here.",
            "Profile name" => "Choose a unique name, e.g. db-prod.",
            _ => "Leave blank to use SSH defaults.",
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        let count = self.fields.len();
        match key.code {
            KeyCode::BackTab | KeyCode::Up => self.active = (self.active + count - 1) % count,
            KeyCode::Tab | KeyCode::Down => self.active = (self.active + 1) % count,
            _ => self.input().key(key),
        }
    }

    pub fn input(&mut self) -> &mut Input {
        &mut self.fields[self.active].1
    }

    pub fn save(&self, store: &Store) -> Result<String> {
        let mut values = self.fields.iter().map(|(_, input)| input.value().trim());
        if matches!(self.kind, Kind::Import) {
            let alias = values.next().unwrap();
            let path = values.next().unwrap();
            ensure!(!path.is_empty(), "enter the path to your private key");
            let path = match path.strip_prefix("~/") {
                Some(relative) => {
                    PathBuf::from(std::env::var_os("HOME").context("HOME is unset")?).join(relative)
                }
                None => PathBuf::from(path),
            };
            store.keys()?.import(alias, &path)?;
            return Ok(alias.to_owned());
        }
        let mut db = store.read()?;
        let (name, edit) = match &self.kind {
            Kind::Add => (values.next().unwrap(), false),
            Kind::Edit { name, original } => {
                ensure!(
                    db.profiles.get(name) == Some(original),
                    "profile changed on disk. Cancel and reload before editing again"
                );
                (name.as_str(), true)
            }
            Kind::Import => unreachable!(),
        };
        let optional = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        let host = values.next().unwrap().to_owned();
        let user = values.next().and_then(optional);
        let port = values
            .next()
            .and_then(optional)
            .map(|port| {
                port.parse::<u16>()
                    .context("port must be between 1 and 65535")
            })
            .transpose()?;
        let key = values.next().and_then(optional);
        let tags = values
            .next()
            .unwrap()
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned)
            .collect();
        store.save_profile(
            &mut db,
            name,
            Profile {
                host,
                user,
                port,
                key,
                tags,
            },
            edit,
        )?;
        Ok(name.to_owned())
    }
}
