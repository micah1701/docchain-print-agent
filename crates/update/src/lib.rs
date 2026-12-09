//! Signed update statements.
//!
//! A release carries `<installer>.update.json`, a statement of what the release
//! is (product, version, platform, installer file, size and SHA-256), and
//! `<installer>.update.json.sig`, an Ed25519 signature over the statement's
//! exact bytes, made in the release workflow with a key that exists nowhere
//! else. The agent holds the public key. It installs an update only when the
//! signature verifies, the statement is for this product and platform, the
//! version is newer than its own, and the downloaded installer has the size and
//! SHA-256 the statement gives. Whoever serves the files (Doc Chain, GitHub)
//! cannot make the agent install anything the key did not sign.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

pub const PRODUCT: &str = "docchain-print-agent";

/// The platform this build installs on, as statements name it.
pub const PLATFORM: &str = if cfg!(all(windows, target_arch = "x86_64")) {
    "windows-x64"
} else if cfg!(all(windows, target_arch = "aarch64")) {
    "windows-arm64"
} else if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Statement {
    pub product: String,
    /// MAJOR.MINOR.PATCH.
    pub version: String,
    pub platform: String,
    /// The installer's file name, served beside the statement.
    pub file: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UpdateError {
    #[error("the update signature is not valid base64 Ed25519")]
    BadSignature,
    #[error("the update is not signed by Doc Chain's update key")]
    NotSigned,
    #[error("the signed update statement could not be read: {0}")]
    BadStatement(String),
    #[error("the update is for {0}, not this agent")]
    WrongProduct(String),
    #[error("the update is for {0}, not {PLATFORM}")]
    WrongPlatform(String),
    #[error("the update key is not a base64 Ed25519 public key")]
    BadKey,
}

/// Base64 text as it may come from a file: without a byte-order mark (which
/// Notepad and PowerShell write) or surrounding whitespace.
fn clean(text: &str) -> &str {
    text.trim().trim_start_matches('\u{feff}').trim()
}

/// A public key from its base64 form (32 bytes).
pub fn public_key(base64: &str) -> Result<VerifyingKey, UpdateError> {
    let bytes: [u8; 32] = BASE64
        .decode(clean(base64))
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(UpdateError::BadKey)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| UpdateError::BadKey)
}

/// A signing key from its base64 seed (32 bytes). Release tooling only.
pub fn signing_key(base64: &str) -> Result<SigningKey, UpdateError> {
    let seed: [u8; 32] = BASE64
        .decode(clean(base64))
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(UpdateError::BadKey)?;
    Ok(SigningKey::from_bytes(&seed))
}

/// The base64 signature over a statement's exact bytes. Release tooling only.
pub fn sign(statement: &[u8], key: &SigningKey) -> String {
    BASE64.encode(key.sign(statement).to_bytes())
}

/// Checks the signature over the statement's bytes, then reads it and checks
/// it is for this product and platform. The version and the installer are
/// for the caller to check.
pub fn verify(
    statement: &[u8],
    signature: &str,
    key: &VerifyingKey,
) -> Result<Statement, UpdateError> {
    let signature: [u8; 64] = BASE64
        .decode(clean(signature))
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(UpdateError::BadSignature)?;
    key.verify_strict(statement, &Signature::from_bytes(&signature))
        .map_err(|_| UpdateError::NotSigned)?;
    let statement: Statement =
        serde_json::from_slice(statement).map_err(|e| UpdateError::BadStatement(e.to_string()))?;
    if statement.product != PRODUCT {
        return Err(UpdateError::WrongProduct(statement.product));
    }
    if statement.platform != PLATFORM {
        return Err(UpdateError::WrongPlatform(statement.platform));
    }
    if parse_version(&statement.version).is_none() {
        return Err(UpdateError::BadStatement(format!(
            "version {} is not MAJOR.MINOR.PATCH",
            statement.version
        )));
    }
    if !safe_file_name(&statement.file) {
        return Err(UpdateError::BadStatement(format!(
            "{} is not an installer's file name",
            statement.file
        )));
    }
    if statement.sha256.len() != 64 || !statement.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::BadStatement(
            "the SHA-256 is not 64 hex digits".into(),
        ));
    }
    Ok(statement)
}

/// A statement as the release tooling writes it (the signature covers these exact bytes).
pub fn to_json(statement: &Statement) -> String {
    serde_json::to_string_pretty(statement).expect("a statement always serializes")
}

/// MAJOR.MINOR.PATCH as numbers; None for anything else (pre-releases included).
pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

/// Whether `candidate` is a newer version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// A plain file name: letters, digits, `.`, `-`, `_`; no path, no leading dot.
fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    fn statement(version: &str) -> Vec<u8> {
        serde_json::to_vec(&Statement {
            product: PRODUCT.into(),
            version: version.into(),
            platform: PLATFORM.into(),
            file: format!("DocChainPrintAgent-{version}-x64.msi"),
            size: 42,
            sha256: "ab".repeat(32),
        })
        .unwrap()
    }

    fn keys() -> (SigningKey, VerifyingKey) {
        let signing = signing_key(SEED).unwrap();
        let public = public_key(&BASE64.encode(signing.verifying_key().to_bytes())).unwrap();
        (signing, public)
    }

    #[test]
    fn a_signed_statement_verifies() {
        let (signing, public) = keys();
        let bytes = statement("0.2.0");
        let read = verify(&bytes, &sign(&bytes, &signing), &public).unwrap();
        assert_eq!(read.version, "0.2.0");
        assert_eq!(read.size, 42);
    }

    #[test]
    fn any_change_or_other_key_is_refused() {
        let (signing, public) = keys();
        let bytes = statement("0.2.0");
        let signature = sign(&bytes, &signing);
        let mut changed = bytes.clone();
        let at = changed.iter().position(|&b| b == b'2').unwrap();
        changed[at] = b'9';
        assert_eq!(
            verify(&changed, &signature, &public),
            Err(UpdateError::NotSigned)
        );

        let other = signing_key("Hx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=").unwrap();
        assert_eq!(
            verify(&bytes, &sign(&bytes, &other), &public),
            Err(UpdateError::NotSigned)
        );
        assert_eq!(
            verify(&bytes, "not base64!", &public),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn a_signed_statement_must_be_for_this_agent() {
        let (signing, public) = keys();
        let mut other: Statement = serde_json::from_slice(&statement("0.2.0")).unwrap();
        other.platform = "plan9".into();
        let bytes = serde_json::to_vec(&other).unwrap();
        assert!(matches!(
            verify(&bytes, &sign(&bytes, &signing), &public),
            Err(UpdateError::WrongPlatform(_))
        ));
        other.platform = PLATFORM.into();
        other.file = "../../evil.msi".into();
        let bytes = serde_json::to_vec(&other).unwrap();
        assert!(matches!(
            verify(&bytes, &sign(&bytes, &signing), &public),
            Err(UpdateError::BadStatement(_))
        ));
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("1.0.0-beta", "0.1.0"));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
    }

    #[test]
    fn keys_must_be_32_bytes() {
        assert_eq!(public_key("AAAA").unwrap_err(), UpdateError::BadKey);
        assert!(signing_key("AAAA").is_err());
    }

    #[test]
    fn a_key_file_saved_with_a_byte_order_mark_still_reads() {
        let (_, public) = keys();
        let text = format!("\u{feff}{}\r\n", BASE64.encode(public.to_bytes()));
        assert_eq!(public_key(&text).unwrap(), public);
    }
}
