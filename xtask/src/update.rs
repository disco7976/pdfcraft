//! `cargo xtask update-key <file>` and `cargo xtask update-sign <folder> <key file>`: the release
//! key SXPDF's in-app update trusts (vendor/craft-update/src/signed.rs), and the signature a
//! release needs before installed copies update to it.
//!
//! The private key never enters the repository: `update-key` writes it to the file it is given,
//! which must be outside, and adds only the public line to `packaging/update-keys.txt`.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail, ensure};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use sha2::{Digest as _, Sha256};

const KEYS: &str = "packaging/update-keys.txt";
const SUMS: &str = "SHA256SUMS.txt";
/// What starts the signed text; `signed::message` puts the same words there from the app's name.
const PREFIX: &str = "SXPDF release v1\n";

pub fn new_key(args: &[String]) -> anyhow::Result<()> {
    let [file] = args else { bail!("usage: cargo xtask update-key <new key file, outside this repository>") };
    let root = crate::gates::root();
    let file = outside(&root, Path::new(file))?;
    let secret = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).map_err(|_| anyhow::anyhow!("couldn't make a key"))?;
    let public = hex(read_key(secret.as_ref())?.public_key().as_ref());
    // `create_new`: an existing key is never overwritten, since losing one strands installed copies.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&file).with_context(|| format!("couldn't create {}", file.display()))?;
    out.write_all(secret.as_ref())?;
    out.sync_all()?;
    let list = root.join(KEYS);
    let mut text = std::fs::read_to_string(&list)?;
    text.push_str(&format!("{public}\n"));
    std::fs::write(&list, text)?;
    println!("private key: {}\n  Back it up offline. Whoever has it can publish updates; without it installed copies can't update.", file.display());
    println!("public key:  {public}\n  Added to {KEYS}; commit that file.");
    Ok(())
}

pub fn sign_release(args: &[String]) -> anyhow::Result<()> {
    let [folder, key] = args else { bail!("usage: cargo xtask update-sign <folder with the msi and zip> <key file>") };
    let root = crate::gates::root();
    let version = crate::version::read(&std::fs::read_to_string(root.join("Cargo.toml"))?).map_err(anyhow::Error::msg)?;
    let key = read_key(&std::fs::read(key).with_context(|| format!("couldn't read {key}"))?)?;
    let public = hex(key.public_key().as_ref());
    ensure!(
        std::fs::read_to_string(root.join(KEYS))?.lines().any(|line| line.trim() == public),
        "this key's public line isn't in {KEYS}, so no copy of SXPDF built from here trusts it"
    );
    let folder = Path::new(folder);
    let sums = checksums(folder, &version)?;
    let signature = sign(&key, &sums)?;
    std::fs::write(folder.join(SUMS), &sums)?;
    std::fs::write(folder.join(format!("{SUMS}.sig")), &signature)?;
    print!("{sums}");
    println!("signed for {version}: upload {SUMS} and {SUMS}.sig with these files, and replace none of them afterwards");
    Ok(())
}

/// `sha256sum` lines of the version's installer and portable package in `folder`.
fn checksums(folder: &Path, version: &str) -> anyhow::Result<String> {
    let mut sums = String::new();
    for name in [format!("sxpdf-{version}-windows-x64-portable.zip"), format!("sxpdf-{version}-windows-x64.msi")] {
        let mut file = std::fs::File::open(folder.join(&name)).with_context(|| format!("{name} isn't in {}", folder.display()))?;
        let mut hasher = Sha256::new();
        std::io::copy(&mut file, &mut HashWriter(&mut hasher))?;
        sums.push_str(&format!("{}  {name}\n", hex(&hasher.finalize())));
    }
    Ok(sums)
}

struct HashWriter<'a>(&'a mut Sha256);

impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The signature file for `sums`, checked as the app will check it.
fn sign(key: &Ed25519KeyPair, sums: &str) -> anyhow::Result<String> {
    let message = format!("{PREFIX}{sums}");
    let signature = key.sign(message.as_bytes());
    UnparsedPublicKey::new(&ED25519, key.public_key().as_ref())
        .verify(message.as_bytes(), signature.as_ref())
        .map_err(|_| anyhow::anyhow!("the new signature doesn't verify"))?;
    Ok(format!("{}\n", hex(signature.as_ref())))
}

fn read_key(pkcs8: &[u8]) -> anyhow::Result<Ed25519KeyPair> {
    Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|e| anyhow::anyhow!("not an update key ({e})"))
}

/// `file` as an absolute path, refused inside `root`: a private key there could be committed.
fn outside(root: &Path, file: &Path) -> anyhow::Result<PathBuf> {
    let name = file.file_name().context("name a file")?;
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let folder = folder.canonicalize().with_context(|| format!("{} isn't a folder", folder.display()))?;
    ensure!(!folder.starts_with(root.canonicalize()?), "keep the private key outside this repository");
    Ok(folder.join(name))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app's own check (`updates::a_signature_made_by_the_release_tool_is_accepted` in
    /// pdfcraft-ui-egui) reads this same signature, so the tool and the app can't drift apart.
    #[test]
    fn the_signature_is_the_one_the_app_accepts() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let sums = format!("{}  sxpdf-99.0.0-windows-x64.msi\n", "ab".repeat(32));
        let fixture = include_str!("../../crates/ui-egui/tests/data/update-signature.txt");
        let made = [hex(key.public_key().as_ref()), sign(&key, &sums).unwrap().trim().to_owned()];
        assert_eq!(made.each_ref().map(String::as_str), [fixture.lines().next().unwrap(), fixture.lines().nth(1).unwrap()]);
    }

    #[test]
    fn a_private_key_is_refused_inside_the_repository() {
        let root = crate::gates::root();
        assert!(outside(&root, &root.join("packaging/release.key")).is_err());
        assert!(outside(&root, &std::env::temp_dir().join("release.key")).is_ok());
    }
}
