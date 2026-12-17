# rust-sh

Save SSH connections under names like `db-prod`, group them with tags, and connect from the terminal. Reuse one imported key across multiple profiles and keep passphrase prompts, SSH config, and host-key verification in OpenSSH.

## Install

Requires Rust 1.89 or newer to build, and `ssh` on your `PATH` to connect. This release targets macOS and Linux.

```sh
cargo install --path . --locked
```

## Terminal workspace

Run `rust-sh` in an interactive terminal, or use `rust-sh tui`. From a local release build, run `./target/release/rust-sh`. The workspace uses the [termcn Aura palette](https://www.termcn.dev/r/ink%2Ftheme-aura.json).

| Key | Action |
| --- | --- |
| ↑ / ↓ | Select a profile or key |
| / | Filter the list. Press Enter to keep the filter or Esc twice to clear it. |
| Tab | Switch between Profiles and Keys |
| n | Add a profile or import a key, depending on the tab |
| e | Edit the selected profile |
| Enter | Connect to the selected profile and return to the workspace when SSH ends |
| d | Remove the selected item after confirmation |
| r | Reload the list from disk |
| q | Quit |

In a form, use Tab and Shift+Tab to move between fields. Enter saves the form and Esc cancels it. To use an imported key, enter its alias in the profile's **Key alias** field.

## Use individual commands

```sh
rust-sh key import prod ~/.ssh/prod.pem
rust-sh add db-prod db01.example.com --user ubuntu --key prod --tag prod --tag database
rust-sh add web-prod web01.example.com --user ubuntu --key prod --tag prod
rust-sh add ci-dev ci.internal --port 2222 --tag dev
rust-sh list --tag prod
rust-sh list db
rust-sh show db-prod
rust-sh connect db-prod
```

`list TEXT` searches profile names, hostnames, and tags without regard to case. Add `--tag TAG` to require an exact tag as well. Hosts can be DNS names, IP addresses, or aliases from your SSH config. Omit `--user`, `--port`, or `--key` to let OpenSSH pick the corresponding defaults.

## Update profiles and keys

```sh
rust-sh edit ci-dev --host ci2.internal --clear-port
rust-sh edit ci-dev --tag dev --tag ci
rust-sh key list
rust-sh key import prod-next ~/.ssh/prod-next.pem
rust-sh edit db-prod --key prod-next
rust-sh edit web-prod --key prod-next
rust-sh key remove prod
rust-sh remove ci-dev
```

`edit --tag` replaces the profile's tags. Use `--clear-user`, `--clear-port`, `--clear-key`, or `--clear-tags` to reset a field. Key aliases use lowercase letters, digits, dots, underscores, and hyphens and start with a letter or digit. Removing an imported key deletes its managed copy once all profiles have released it. The original file stays at its source path.

## Local storage

The default data directory is `$XDG_DATA_HOME/rust-sh` when `XDG_DATA_HOME` is absolute, or `~/.local/share/rust-sh` otherwise. Set `RUST_SH_DATA_DIR` or pass `--data-dir` with an absolute path to use a separate directory.

Profile settings live in `profiles.toml`. The `keys/` directory holds copies of imported PEM and OpenSSH keys. The data directories use mode `0700` and managed files use mode `0600`. Imported keys retain their original encryption and passphrases. An unencrypted key stays unencrypted on disk.

`connect` launches OpenSSH with the profile's saved options. When you assign a managed key, rust-sh supplies it as an identity and enables `IdentitiesOnly`. OpenSSH still reads its normal configuration and known-hosts files.

Run `rust-sh --help` or `rust-sh key --help` for command details.
