use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::net::Ipv6Addr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub tags: BTreeSet<String>,
}

impl Profile {
    pub fn matches(&self, name: &str, query: &str) -> bool {
        let contains = |value: &str| value.to_ascii_lowercase().contains(query);
        contains(name) || contains(&self.host) || self.tags.iter().any(|tag| contains(tag))
    }

    pub fn validate(&self) -> Result<()> {
        let plain_host = self
            .host
            .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            && self
                .host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        let ipv6_host = self.host.split_once('%').map_or_else(
            || self.host.parse::<Ipv6Addr>().is_ok(),
            |(addr, zone)| {
                addr.parse::<Ipv6Addr>().is_ok()
                    && !zone.is_empty()
                    && zone
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            },
        );
        ensure!(plain_host || ipv6_host, "invalid host {:?}", self.host);
        if let Some(user) = &self.user {
            ensure!(
                user.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && user
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-@".contains(&b)),
                "invalid SSH user {user:?}"
            );
        }
        ensure!(self.port != Some(0), "port must be between 1 and 65535");
        if let Some(key) = &self.key {
            crate::keys::validate_alias(key)?;
        }
        for tag in &self.tags {
            validate_name(tag).with_context(|| format!("invalid tag {tag:?}"))?;
        }
        Ok(())
    }
}

pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        name.len() <= 64
            && name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "names must start with a letter or digit and contain at most 64 ASCII letters, digits, dots, underscores, or hyphens"
    );
    Ok(())
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
}

pub struct Store {
    root: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(root: Option<PathBuf>) -> Result<Self> {
        let root = match root {
            Some(path) => path,
            None => default_root()?,
        };
        ensure!(
            root.is_absolute(),
            "data directory must be an absolute path"
        );
        ensure!(
            root.file_name().is_some(),
            "data directory must name a directory beneath the filesystem root"
        );
        fs::create_dir_all(root.parent().context("data directory has no parent")?)?;
        create_private_dir(&root)?;
        let path = root.join("lock");
        is_private_file(&path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        lock.lock().context("lock the rust-sh data directory")?;
        Ok(Self { root, _lock: lock })
    }

    pub fn keys(&self) -> Result<crate::keys::Keys> {
        crate::keys::Keys::open(self.root.join("keys"))
    }

    pub fn save_profile(
        &self,
        db: &mut Database,
        name: &str,
        profile: Profile,
        edit: bool,
    ) -> Result<()> {
        validate_name(name)?;
        let previous = db.profiles.get(name);
        if edit {
            ensure!(previous.is_some(), "no profile named {name:?}");
        } else {
            ensure!(previous.is_none(), "profile {name:?} already exists");
        }
        profile.validate()?;
        if let Some(key) = &profile.key
            && previous.and_then(|old| old.key.as_ref()) != Some(key)
        {
            self.keys()?.resolve(key)?;
        }
        db.profiles.insert(name.to_owned(), profile);
        self.write(db)
    }

    pub fn remove_profile(&self, db: &mut Database, name: &str) -> Result<()> {
        db.profiles
            .remove(name)
            .with_context(|| format!("no profile named {name:?}"))?;
        self.write(db)
    }

    pub fn remove_key(&self, db: &Database, alias: &str) -> Result<()> {
        let in_use: Vec<_> = db.key_users(alias).collect();
        ensure!(
            in_use.is_empty(),
            "key {alias:?} is used by profiles: {}",
            in_use.join(", ")
        );
        self.keys()?.remove(alias)
    }

    pub fn identity(&self, profile: &Profile) -> Result<Option<PathBuf>> {
        profile
            .key
            .as_ref()
            .map(|key| self.keys()?.resolve(key))
            .transpose()
    }

    pub fn read(&self) -> Result<Database> {
        let path = self.root.join("profiles.toml");
        if !is_private_file(&path)? {
            return Ok(Database::default());
        }
        let input =
            fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        // The database has no secrets, but avoid dumping arbitrary file contents on parse errors.
        let db: Database = toml::from_str(&input)
            .map_err(|err| anyhow::anyhow!("parse {}: {}", path.display(), err.message()))?;
        for (name, profile) in &db.profiles {
            validate_name(name).with_context(|| format!("invalid profile name {name:?}"))?;
            profile
                .validate()
                .with_context(|| format!("invalid profile {name:?}"))?;
        }
        Ok(db)
    }

    pub fn write(&self, db: &Database) -> Result<()> {
        let path = self.root.join("profiles.toml");
        let contents = toml::to_string_pretty(db).context("encode profiles")?;
        let mut temp = tempfile::NamedTempFile::new_in(&self.root)
            .context("create temporary profiles file")?;
        temp.write_all(contents.as_bytes())
            .context("write profiles")?;
        temp.as_file().sync_all().context("sync profiles")?;
        temp.persist(&path)
            .with_context(|| format!("save {}", path.display()))?;
        Ok(())
    }
}

impl Database {
    pub fn key_users<'a>(&'a self, alias: &'a str) -> impl Iterator<Item = &'a str> {
        self.profiles.iter().filter_map(move |(name, profile)| {
            (profile.key.as_deref() == Some(alias)).then_some(name.as_str())
        })
    }
}

fn default_root() -> Result<PathBuf> {
    if let Some(path) = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(path.join("rust-sh"));
    }
    let home = env::var_os("HOME").context("HOME is unset; pass --data-dir")?;
    Ok(PathBuf::from(home).join(".local/share/rust-sh"))
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err).with_context(|| format!("create {}", path.display())),
    }
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("inspect {}", path.display()))?;
    ensure!(metadata.is_dir(), "{} must be a directory", path.display());
    ensure!(
        metadata.permissions().mode() & 0o077 == 0,
        "{} must be private (chmod 700)",
        path.display()
    );
    Ok(())
}

pub fn is_private_file(path: &Path) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
    };
    if !metadata.is_file() {
        bail!("{} must be a regular file", path.display());
    }
    ensure!(
        metadata.permissions().mode() & 0o077 == 0,
        "{} must be private (chmod 600)",
        path.display()
    );
    Ok(true)
}
