//! SXPDF patch: releases signed with the app's own Ed25519 release key.
//!
//! Upstream installs an update on Windows only when the running copy and the download carry one
//! publisher's Authenticode signature. An app without a certificate names its release keys in
//! [`App::release_keys`] instead. Then:
//!
//! - a release is installed only when its `SHA256SUMS.txt` is signed by one of those keys in
//!   `SHA256SUMS.txt.sig`;
//! - the installer's checksum comes from that signed list alone, never from GitHub's answer, so
//!   whoever controls the release page still can't have another file installed;
//! - the list and its signature are kept beside the download, and the update helper checks all
//!   three again with its own keys, holding the file so nothing can rewrite it, before it runs it.
//!
//! No environment variable or option skips these checks. The signed text starts with the app's
//! name, so a signature made for something else is never one for this app's releases.

use std::path::Path;

use ring::signature::{ED25519, UnparsedPublicKey};

use crate::app::App;
use crate::http::Http;
use crate::release::{self, Release};

/// The list of checksums a release publishes.
pub const SUMS_NAME: &str = "SHA256SUMS.txt";
/// The signature of [`SUMS_NAME`]: one line of 128 hex digits per signing key; `#` starts a comment.
pub const SIGNATURE_NAME: &str = "SHA256SUMS.txt.sig";
/// The most of either file that is read.
const MAX_FILE: usize = 64 * 1024;

/// The error of a release that publishes no signature.
pub const UNSIGNED: &str = "the release isn't signed";
/// The error of a release or a download that doesn't pass the signature check.
pub const NOT_OURS: &str = "the update isn't signed with the publisher's release key";

/// Whether `app`'s updates are checked with its release keys.
pub fn enabled(app: &App) -> bool {
    !keys(app).is_empty()
}

/// The release keys: one line of 64 hex digits each; `#` starts a comment.
fn keys(app: &App) -> Vec<[u8; 32]> {
    hex_lines(app.release_keys)
}

fn hex_lines<const N: usize>(text: &str) -> Vec<[u8; N]> {
    text.lines().filter_map(|line| from_hex(line.split('#').next().unwrap_or_default().trim())).collect()
}

fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(at * 2..at * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// What a release key signs for the checksum list `sums` of `app`.
pub fn message(app: &App, sums: &str) -> Vec<u8> {
    let mut message = format!("{} release v1\n", app.name).into_bytes();
    message.extend_from_slice(sums.as_bytes());
    message
}

/// The SHA-256 of `file` in `sums`, once `signature` proves the list is `app`'s: one of its
/// release keys made one of the signatures.
pub fn checksum(app: &App, sums: &str, signature: &str, file: &str) -> Result<String, String> {
    let message = message(app, sums);
    let signatures: Vec<[u8; 64]> = hex_lines(signature);
    let ours = keys(app).iter().any(|key| {
        let key = UnparsedPublicKey::new(&ED25519, key);
        signatures.iter().any(|signature| key.verify(&message, signature).is_ok())
    });
    if !ours {
        return Err(NOT_OURS.into());
    }
    release::parse_sha256sums(sums)
        .into_iter()
        .find(|(_, name)| name == file)
        .map(|(sha256, _)| sha256)
        .ok_or_else(|| format!("{NOT_OURS}: {file} isn't in its list"))
}

/// A release's checksum list and its signature, as downloaded.
#[derive(Clone, Debug)]
pub(crate) struct Manifest {
    sums: String,
    signature: String,
}

impl Manifest {
    /// Fetches the two files of `release` from its own download links.
    pub(crate) fn fetch(app: &App, release: &Release, http: &Http) -> Result<Self, String> {
        let get = |name: &str| {
            let url = link(app, release, name).ok_or(UNSIGNED)?;
            let bytes = http.get_bytes(&url, MAX_FILE)?.ok_or(UNSIGNED)?;
            String::from_utf8(bytes).map_err(|_| NOT_OURS.to_owned())
        };
        Ok(Self { sums: get(SUMS_NAME)?, signature: get(SIGNATURE_NAME)? })
    }

    /// [`checksum`] of `file`.
    pub(crate) fn checksum(&self, app: &App, file: &str) -> Result<String, String> {
        checksum(app, &self.sums, &self.signature, file)
    }

    /// Keeps both files beside the download in `folder`, for the update helper.
    pub(crate) fn keep(&self, folder: &Path) -> Result<(), String> {
        crate::paths::write_atomic(&folder.join(SUMS_NAME), self.sums.as_bytes())?;
        crate::paths::write_atomic(&folder.join(SIGNATURE_NAME), self.signature.as_bytes())
    }
}

/// The download link of `name` in `release`: always the app's own repository, never a link the
/// release's data gives (a unit test's local server excepted).
fn link(app: &App, release: &Release, name: &str) -> Option<String> {
    if cfg!(test)
        && let Some(asset) = release.assets.iter().find(|a| a.name == name && crate::http::is_loopback(&a.url))
    {
        return Some(asset.url.clone());
    }
    release::expected_download_url(app.repo, &release.tag, name)
}

/// Checks the downloaded `file` against the signed list kept beside it. The returned handle keeps
/// other programs from changing or replacing the file (on Windows) until it is dropped.
pub fn open_checked(app: &App, file: &Path) -> Result<std::fs::File, String> {
    let folder = file.parent().ok_or(NOT_OURS)?;
    let name = file.file_name().and_then(|n| n.to_str()).ok_or(NOT_OURS)?;
    let read = |name: &str| read_small(&folder.join(name)).ok_or_else(|| format!("{UNSIGNED}: {name} is missing"));
    let expected = checksum(app, &read(SUMS_NAME)?, &read(SIGNATURE_NAME)?, name)?;
    let mut held = open_held(file).map_err(|e| format!("couldn't open {} ({e})", file.display()))?;
    let actual = sha256(&mut held).map_err(|e| format!("couldn't read {} ({e})", file.display()))?;
    if actual == expected { Ok(held) } else { Err(format!("{NOT_OURS}: {name} was changed")) }
}

fn read_small(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(MAX_FILE as u64).read_to_string(&mut text).ok()?;
    Some(text)
}

fn open_held(file: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ: others may read it, none may write, rename or delete it.
        options.share_mode(1);
    }
    options.open(file)
}

fn sha256(file: &mut std::fs::File) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(buffer.get(..read).unwrap_or_default());
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
