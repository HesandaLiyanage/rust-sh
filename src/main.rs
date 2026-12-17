mod keys;
mod ssh;
mod store;
mod tui;

use std::collections::BTreeSet;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Args, CommandFactory, Parser, Subcommand};

use crate::store::{Profile, Store};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Use a different absolute path for local rust-sh data.
    #[arg(long, global = true, env = "RUST_SH_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the interactive terminal workspace.
    Tui,
    /// Save a new SSH profile.
    Add {
        name: String,
        host: String,
        #[command(flatten)]
        options: ProfileOptions,
    },
    /// Edit a saved SSH profile.
    Edit {
        name: String,
        #[arg(long)]
        host: Option<String>,
        #[command(flatten)]
        options: ProfileOptions,
        #[arg(long, conflicts_with = "user")]
        clear_user: bool,
        #[arg(long, conflicts_with = "port")]
        clear_port: bool,
        #[arg(long, conflicts_with = "tags")]
        clear_tags: bool,
        #[arg(long, conflicts_with = "key")]
        clear_key: bool,
    },
    /// List profiles, optionally filtered by name, hostname, or tag.
    List {
        query: Option<String>,
        #[arg(long)]
        tag: Option<String>,
    },
    /// Display a saved profile's settings.
    Show { name: String },
    /// Remove a saved profile.
    Remove { name: String },
    /// Open an interactive SSH connection using a saved profile.
    Connect { name: String },
    /// Manage private SSH keys imported into rust-sh.
    #[command(subcommand)]
    Key(KeyCommand),
}

#[derive(Subcommand)]
enum KeyCommand {
    /// Import a PEM or OpenSSH private key under a lowercase alias.
    Import { alias: String, file: PathBuf },
    /// List imported key aliases.
    List,
    /// Delete the managed copy of an unreferenced key.
    Remove { alias: String },
}

#[derive(Args)]
struct ProfileOptions {
    /// Override the SSH login name.
    #[arg(short = 'l', long)]
    user: Option<String>,
    /// Override the SSH port.
    #[arg(short, long, value_parser = clap::value_parser!(u16).range(1..))]
    port: Option<u16>,
    /// Assign tags. Repeat to set multiple tags.
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Use a previously imported key by alias.
    #[arg(short, long)]
    key: Option<String>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("rust-sh: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let command = match cli.command {
        Some(Command::Tui) => return tui::run(cli.data_dir),
        Some(command) => command,
        None if tui::is_terminal() => return tui::run(cli.data_dir),
        None => {
            Cli::command().print_help()?;
            println!();
            return Ok(());
        }
    };
    let store = Store::open(cli.data_dir)?;
    let mut db = store.read()?;
    match command {
        Command::Tui => unreachable!(),
        Command::Add {
            name,
            host,
            options,
        } => {
            let profile = Profile {
                host,
                user: options.user,
                port: options.port,
                key: options.key,
                tags: BTreeSet::from_iter(options.tags),
            };
            store.save_profile(&mut db, &name, profile, false)?;
            println!("Saved {name}");
        }
        Command::Edit {
            name,
            host,
            options,
            clear_user,
            clear_port,
            clear_tags,
            clear_key,
        } => {
            let mut profile = db
                .profiles
                .get(&name)
                .cloned()
                .with_context(|| format!("no profile named {name:?}"))?;
            if let Some(host) = host {
                profile.host = host;
            }
            if options.user.is_some() || clear_user {
                profile.user = options.user;
            }
            if options.port.is_some() || clear_port {
                profile.port = options.port;
            }
            if !options.tags.is_empty() || clear_tags {
                profile.tags = BTreeSet::from_iter(options.tags);
            }
            if let Some(key) = &options.key {
                store.keys()?.resolve(key)?;
            }
            if options.key.is_some() || clear_key {
                profile.key = options.key;
            }
            store.save_profile(&mut db, &name, profile, true)?;
            println!("Updated {name}");
        }
        Command::List { query, tag } => {
            let query = query.map(|q| q.to_ascii_lowercase());
            for (name, profile) in db.profiles {
                if tag.as_ref().is_some_and(|tag| !profile.tags.contains(tag)) {
                    continue;
                }
                if query
                    .as_deref()
                    .is_some_and(|query| !profile.matches(&name, query))
                {
                    continue;
                }
                let user = profile
                    .user
                    .as_ref()
                    .map_or(String::new(), |user| format!("{user}@"));
                let port = profile
                    .port
                    .map_or(String::new(), |port| format!(" port {port}"));
                let tags = profile.tags.into_iter().collect::<Vec<_>>().join(", ");
                if tags.is_empty() {
                    println!("{name}\t{user}{}{port}", profile.host);
                } else {
                    println!("{name}\t{user}{}{port}\t{tags}", profile.host);
                }
            }
        }
        Command::Show { name } => {
            let profile = db
                .profiles
                .get(&name)
                .with_context(|| format!("no profile named {name:?}"))?;
            print!(
                "{}",
                toml::to_string_pretty(profile).context("encode profile")?
            );
        }
        Command::Remove { name } => {
            store.remove_profile(&mut db, &name)?;
            println!("Removed {name}");
        }
        Command::Connect { name } => {
            let profile = db
                .profiles
                .get(&name)
                .with_context(|| format!("no profile named {name:?}"))?;
            let identity = store.identity(profile)?;
            drop(store);
            return Err(ssh::command(profile, identity.as_deref())?.exec())
                .context("start OpenSSH (ssh)");
        }
        Command::Key(command) => {
            let keys = store.keys()?;
            match command {
                KeyCommand::Import { alias, file } => {
                    keys.import(&alias, &file)?;
                    println!("Imported {alias}");
                }
                KeyCommand::List => {
                    for alias in keys.list()? {
                        println!("{alias}");
                    }
                }
                KeyCommand::Remove { alias } => {
                    store.remove_key(&db, &alias)?;
                    println!("Removed {alias}");
                }
            }
        }
    }
    Ok(())
}
