//! Release tooling, not shipped with the agent.
//!
//! - `keygen --secret-out <file>`: a new update-signing key. The secret (a
//!   base64 seed) goes only to the file; the public key is printed, for
//!   `update-key.pub`.
//! - `statement <installer> --out <file>`: the installer's update statement.
//! - `sign <statement> --key-env <NAME>`: writes `<statement>.sig` with the
//!   secret from that environment variable (the release workflow's secret).
//! - `verify <statement> --public-key <file>`: checks a signature, as the agent does.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use clap::{Parser, Subcommand};
use docchain_update::{PLATFORM, PRODUCT, Statement, parse_version};
use sha2::{Digest, Sha256};

#[derive(Parser)]
#[command(
    name = "docchain-release",
    about = "Doc Chain print agent release tooling"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Make a new update-signing key.
    Keygen {
        /// Where to write the secret; it must not exist yet.
        #[arg(long)]
        secret_out: PathBuf,
    },
    /// Write the update statement for an installer.
    Statement {
        installer: PathBuf,
        /// Default: the platform this tool was built for.
        #[arg(long, default_value = PLATFORM)]
        platform: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Sign a statement, writing <statement>.sig.
    Sign {
        statement: PathBuf,
        /// The environment variable holding the base64 secret.
        #[arg(long)]
        key_env: String,
    },
    /// Check a statement's signature.
    Verify {
        statement: PathBuf,
        /// A file holding the base64 public key.
        #[arg(long)]
        public_key: PathBuf,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Keygen { secret_out } => {
            if secret_out.exists() {
                bail!(
                    "{} exists already; not overwriting a key",
                    secret_out.display()
                );
            }
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
            let key = ed25519_dalek::SigningKey::from_bytes(&seed);
            std::fs::write(&secret_out, BASE64.encode(seed))
                .with_context(|| format!("Could not write {}", secret_out.display()))?;
            println!("{}", BASE64.encode(key.verifying_key().to_bytes()));
        }
        Command::Statement {
            installer,
            platform,
            out,
        } => {
            let statement = statement_for(&installer, &platform)?;
            let mut json = serde_json_pretty(&statement)?;
            json.push('\n');
            std::fs::write(&out, json)
                .with_context(|| format!("Could not write {}", out.display()))?;
            println!(
                "{} {} for {}",
                statement.file, statement.version, statement.platform
            );
        }
        Command::Sign { statement, key_env } => {
            let secret =
                std::env::var(&key_env).with_context(|| format!("{key_env} is not set"))?;
            let key = docchain_update::signing_key(&secret).map_err(anyhow::Error::msg)?;
            let bytes = std::fs::read(&statement)?;
            let signature = docchain_update::sign(&bytes, &key);
            let out = sig_path(&statement);
            std::fs::write(&out, format!("{signature}\n"))?;
            println!("Signed {} ({})", statement.display(), out.display());
        }
        Command::Verify {
            statement,
            public_key,
        } => {
            let key = docchain_update::public_key(&std::fs::read_to_string(&public_key)?)
                .map_err(anyhow::Error::msg)?;
            let bytes = std::fs::read(&statement)?;
            let signature = std::fs::read_to_string(sig_path(&statement))?;
            let read =
                docchain_update::verify(&bytes, &signature, &key).map_err(anyhow::Error::msg)?;
            println!(
                "Good signature: {} {} for {}",
                read.file, read.version, read.platform
            );
        }
    }
    Ok(())
}

fn sig_path(statement: &Path) -> PathBuf {
    let mut name = statement.as_os_str().to_owned();
    name.push(".sig");
    PathBuf::from(name)
}

/// DocChainPrintAgent-<version>-x64.msi gives the version; the bytes give size and SHA-256.
fn statement_for(installer: &Path, platform: &str) -> Result<Statement> {
    let file = installer
        .file_name()
        .and_then(|n| n.to_str())
        .context("the installer has no file name")?
        .to_owned();
    let version = file
        .strip_prefix("DocChainPrintAgent-")
        .and_then(|rest| rest.split('-').next())
        .filter(|v| parse_version(v).is_some())
        .with_context(|| format!("{file} is not DocChainPrintAgent-<version>-..."))?
        .to_owned();
    let bytes = std::fs::read(installer)
        .with_context(|| format!("Could not read {}", installer.display()))?;
    Ok(Statement {
        product: PRODUCT.into(),
        version,
        platform: platform.into(),
        file,
        size: bytes.len() as u64,
        sha256: hex::encode(Sha256::digest(&bytes)),
    })
}

fn serde_json_pretty(statement: &Statement) -> Result<String> {
    Ok(docchain_update::to_json(statement))
}
