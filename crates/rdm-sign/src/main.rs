//! Makes the release key and signs releases with it. For whoever publishes
//! rdm; not part of a release.
//!
//! ```text
//! cargo run -p rdm-sign -- keygen
//! cargo run -p rdm-sign -- sign SHA256SUMS.txt 0.3.0
//! ```
//!
//! The private key stays on this computer, in `rdm-release.key` in the
//! user's home folder, encrypted with a password.
//!
//! For tests: `RDM_SIGN_KEY` and `RDM_SIGN_PUB` name other key files, and
//! `RDM_SIGN_PASSWORD` answers the password question.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKey};

const USAGE: &str = "usage: rdm-sign keygen | rdm-sign sign <SHA256SUMS.txt> <version>";

fn key_path() -> Result<PathBuf> {
    match std::env::var_os("RDM_SIGN_KEY") {
        Some(p) => Ok(p.into()),
        None => Ok(dirs::home_dir()
            .context("no home folder")?
            .join("rdm-release.key")),
    }
}

/// The public key built into rdm.
fn public_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RDM_SIGN_PUB") {
        return p.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../rdm-library/release-key.pub")
}

/// `None` asks for it.
fn password() -> Option<String> {
    std::env::var("RDM_SIGN_PASSWORD").ok()
}

fn keygen() -> Result<()> {
    let secret = key_path()?;
    if secret.exists() {
        bail!(
            "{} exists. Programs already released trust only that key, so it is never replaced.",
            secret.display()
        );
    }
    if password().is_none() {
        println!("Choose a password for the release key. You need it for every release.");
    }
    let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, password())?;
    fs::write(&secret, pair.sk.to_box(None)?.to_string())
        .with_context(|| format!("writing {}", secret.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600))?;
    }
    fs::write(public_path(), pair.pk.to_box()?.to_string())?;
    println!("Private key: {}", secret.display());
    println!("  Back it up somewhere safe, and never commit or upload it.");
    println!("Public key: {} (commit this one)", public_path().display());
    Ok(())
}

fn sign(file: &str, version: &str) -> Result<()> {
    let version = version.trim_start_matches('v');
    let public = PublicKey::from_file(public_path()).context("reading release-key.pub; run keygen first")?;
    let secret = SecretKey::from_file(key_path()?, password()).context("reading the private key")?;
    let data = fs::read(file).with_context(|| format!("reading {file}"))?;
    let comment = rdm_library::update::signed_comment(version);
    // Passing the public key makes this fail if the two don't belong together.
    let signature = minisign::sign(Some(&public), &secret, &data[..], Some(&comment), None)?;
    let out = format!("{file}.minisig");
    fs::write(&out, signature.to_string())?;
    println!("wrote {out} ({comment})");
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["keygen"] => keygen(),
        ["sign", file, version] => sign(file, version),
        _ => bail!("{USAGE}"),
    }
}
