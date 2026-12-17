use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Output};

const KEY_FIXTURE: &[u8] =
    b"-----BEGIN OPENSSH PRIVATE KEY-----\nfixture\n-----END OPENSSH PRIVATE KEY-----\n";

struct App {
    temp: tempfile::TempDir,
    data: PathBuf,
}

impl App {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("rust-sh data");
        Self { temp, data }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rust-sh"));
        command.arg("--data-dir").arg(&self.data);
        command
    }

    fn ok(&self, args: &[&str]) -> String {
        stdout(self.command().args(args).output().unwrap())
    }

    fn fails(&self, args: &[&str], reason: &str) {
        let output = self.command().args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?} unexpectedly succeeded");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
    }

    fn import_fixture(&self) -> PathBuf {
        let file = self.temp.path().join("source key.pem");
        fs::write(&file, KEY_FIXTURE).unwrap();
        self.ok(&["key", "import", "ops", file.to_str().unwrap()]);
        file
    }
}

fn stdout(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn saves_filters_edits_and_removes_profiles_across_processes() {
    let app = App::new();
    app.ok(&[
        "add",
        "build",
        "build.example.test",
        "-l",
        "dev",
        "-p",
        "2222",
        "--tag",
        "dev",
    ]);
    app.ok(&[
        "add",
        "db",
        "2001:db8::2",
        "--tag",
        "prod",
        "--tag",
        "database",
    ]);
    assert_eq!(
        app.ok(&["list", "BUILD"]),
        "build\tdev@build.example.test port 2222\tdev\n"
    );
    assert_eq!(
        app.ok(&["list", "--tag", "prod"]),
        "db\t2001:db8::2\tdatabase, prod\n"
    );
    app.fails(&["add", "db", "replacement.example.test"], "already exists");
    app.fails(&["edit", "build", "--host", "dev@other"], "invalid host");
    assert!(app.ok(&["show", "build"]).contains("build.example.test"));
    app.ok(&[
        "edit",
        "build",
        "--clear-user",
        "--clear-port",
        "--clear-tags",
    ]);
    assert_eq!(
        app.ok(&["show", "build"]),
        "host = \"build.example.test\"\n"
    );
    app.ok(&["remove", "db"]);
    assert_eq!(app.ok(&["list"]), "build\tbuild.example.test\n");
}

#[test]
fn imports_keys_privately_and_preserves_references() {
    let app = App::new();
    let source = app.import_fixture();
    let managed = app.data.join("keys/ops.key");
    for (path, mode) in [
        (&app.data, 0o700),
        (&app.data.join("keys"), 0o700),
        (&managed, 0o600),
    ] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            mode
        );
    }
    assert_eq!(fs::read(&managed).unwrap(), KEY_FIXTURE);
    assert_eq!(app.ok(&["key", "list"]), "ops\n");
    app.fails(
        &["key", "import", "ops", source.to_str().unwrap()],
        "already exists",
    );
    app.fails(
        &["key", "import", "../outside", source.to_str().unwrap()],
        "invalid key alias",
    );
    app.fails(
        &["add", "build", "example.test", "--key", "missing"],
        "no imported key",
    );
    app.ok(&["add", "build", "example.test", "--key", "ops"]);
    assert_eq!(
        fs::metadata(app.data.join("profiles.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    app.fails(&["key", "remove", "ops"], "used by profiles: build");
    app.ok(&["edit", "build", "--clear-key"]);
    app.ok(&["key", "remove", "ops"]);
    assert!(!managed.exists());
    assert_eq!(fs::read(source).unwrap(), KEY_FIXTURE);
}

#[test]
fn passes_saved_options_to_ssh_and_preserves_its_exit_status() {
    let app = App::new();
    app.import_fixture();
    app.ok(&[
        "add",
        "build",
        "2001:db8::2",
        "-l",
        "deployer",
        "-p",
        "2222",
        "--key",
        "ops",
    ]);
    let fake_ssh = app.temp.path().join("ssh");
    fs::write(&fake_ssh, "#!/bin/sh\nprintf '%s\\n' \"$@\"\nexit 37\n").unwrap();
    fs::set_permissions(&fake_ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let connect = || {
        app.command()
            .env("PATH", app.temp.path())
            .args(["connect", "build"])
            .output()
            .unwrap()
    };
    let output = connect();
    assert_eq!(output.status.code(), Some(37));
    let identity = app.data.join("keys/ops.key");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "-l",
            "deployer",
            "-p",
            "2222",
            "-o",
            "IdentitiesOnly=yes",
            "-i",
            identity.to_str().unwrap(),
            "--",
            "2001:db8::2"
        ]
    );
    fs::remove_file(&identity).unwrap();
    symlink(app.temp.path().join("source key.pem"), &identity).unwrap();
    let output = connect();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("must be a regular file"));
}

#[test]
fn concurrent_adds_keep_all_forty_profiles() {
    let app = App::new();
    let children: Vec<_> = (1..=40)
        .map(|index| {
            app.command()
                .args([
                    "add",
                    &format!("vm-{index:02}"),
                    "fleet.example.test",
                    "--tag",
                    "fleet",
                ])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    let list = app.ok(&["list", "--tag", "fleet"]);
    let aliases: Vec<_> = list
        .lines()
        .map(|line| line.split('\t').next().unwrap())
        .collect();
    assert_eq!(
        aliases,
        (1..=40)
            .map(|index| format!("vm-{index:02}"))
            .collect::<Vec<_>>()
    );
}
