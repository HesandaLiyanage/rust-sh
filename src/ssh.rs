use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::store::Profile;

pub fn connect(profile: &Profile, identity: Option<&Path>) -> Result<()> {
    let mut ssh = Command::new("ssh");
    if let Some(user) = &profile.user {
        ssh.arg("-l").arg(user);
    }
    if let Some(port) = profile.port {
        ssh.arg("-p").arg(port.to_string());
    }
    if let Some(identity) = identity {
        let bytes = identity.as_os_str().as_encoded_bytes();
        ensure!(
            !bytes.contains(&b'%') && !bytes.windows(2).any(|pair| pair == b"${"),
            "managed identity path contains an OpenSSH expansion pattern; use another data directory"
        );
        ssh.args(["-o", "IdentitiesOnly=yes", "-i"]).arg(identity);
    }
    ssh.arg("--").arg(&profile.host);
    // Replacing the CLI hands the terminal and exit status directly to OpenSSH.
    Err(ssh.exec()).context("start OpenSSH (ssh)")
}
