use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::store::{create_private_dir, is_private_file, validate_name};

const MAX_KEY_BYTES: u64 = 1024 * 1024;
const KEY_TYPES: &[&str] = &[
    "OPENSSH PRIVATE KEY",
    "PRIVATE KEY",
    "ENCRYPTED PRIVATE KEY",
    "RSA PRIVATE KEY",
    "EC PRIVATE KEY",
    "DSA PRIVATE KEY",
];

pub struct Keys {
    dir: PathBuf,
}

impl Keys {
    pub fn open(dir: PathBuf) -> Result<Self> {
        create_private_dir(&dir)?;
        Ok(Self { dir })
    }

    pub fn import(&self, alias: &str, source: &Path) -> Result<()> {
        let path = self.path(alias)?;
        ensure!(!is_private_file(&path)?, "key {alias:?} already exists");

        let inspect = || -> Result<Vec<u8>> {
            ensure!(fs::metadata(source)?.is_file(), "expected a regular file");
            let mut input = Vec::new();
            File::open(source)?
                .take(MAX_KEY_BYTES + 1)
                .read_to_end(&mut input)?;
            ensure!(input.len() as u64 <= MAX_KEY_BYTES, "key exceeds 1 MiB");
            let lines = || {
                input
                    .split(|&byte| byte == b'\n')
                    .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
            };
            let header = lines().next().unwrap_or_default();
            let footer = lines()
                .rev()
                .find(|line| !line.is_empty())
                .unwrap_or_default();
            ensure!(
                KEY_TYPES.iter().any(|label| {
                    header == format!("-----BEGIN {label}-----").as_bytes()
                        && footer == format!("-----END {label}-----").as_bytes()
                }),
                "expected a PEM or OpenSSH private key"
            );
            Ok(input)
        };
        let input = inspect().with_context(|| format!("read key from {}", source.display()))?;
        let mut temp =
            tempfile::NamedTempFile::new_in(&self.dir).context("create temporary key file")?;
        temp.write_all(&input).context("write key")?;
        temp.as_file().sync_all().context("sync key")?;
        temp.persist_noclobber(path)
            .with_context(|| format!("save key {alias:?}"))?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<String>> {
        let mut aliases = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(alias) = file_name
                .to_str()
                .and_then(|name| name.strip_suffix(".key"))
            else {
                continue;
            };
            if validate_alias(alias).is_ok() && is_private_file(&entry.path())? {
                aliases.push(alias.to_owned());
            }
        }
        aliases.sort_unstable();
        Ok(aliases)
    }

    pub fn resolve(&self, alias: &str) -> Result<PathBuf> {
        let path = self.path(alias)?;
        ensure!(is_private_file(&path)?, "no imported key named {alias:?}");
        Ok(path)
    }

    pub fn remove(&self, alias: &str) -> Result<()> {
        let path = self.resolve(alias)?;
        fs::remove_file(path).with_context(|| format!("remove key {alias:?}"))
    }

    fn path(&self, alias: &str) -> Result<PathBuf> {
        validate_alias(alias)?;
        Ok(self.dir.join(format!("{alias}.key")))
    }
}

pub fn validate_alias(alias: &str) -> Result<()> {
    validate_name(alias).with_context(|| format!("invalid key alias {alias:?}"))?;
    ensure!(
        !alias.bytes().any(|byte| byte.is_ascii_uppercase()),
        "key aliases must be lowercase"
    );
    Ok(())
}
