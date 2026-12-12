//! Embeds the fonts of the optional craft-fonts build input (`CRAFT_FONTS_DIR`) as `CRAFT_FONTS`.
//! The recipe is craft-fonts' `docs/integration.md`; unset, `CRAFT_FONTS` is empty. It only reads
//! the local checkout (no network). On wasm32 it embeds only the UI faces (BIZ UDPGothic Regular
//! and any `Arab`, `Telu`, `Hebr`, `Thai` or `Deva` face), to keep the web build within hosting
//! limits (Cloudflare Pages: 25 MiB per file). Native builds also read the optional
//! `fonts/simplified-chinese-manifest.txt` (LXGW WenKai Lite); it is never embedded on wasm.
//! `CRAFT_FONTS_REQUIRED` makes both the checkout and that native manifest required.
//!
//! Native builds also take one Traditional Chinese face (Source Han Sans TC Regular), written as
//! `HANT_FONTS` beside `CRAFT_FONTS`, from the first of:
//! 1. `SXPDF_HANT_FONT`: the path of the `.otf`, with its licence as `OFL.txt` in the same folder
//!    (this fork's CI downloads both from the pinned upstream release);
//! 2. `fonts/traditional-chinese-manifest.txt` in the craft-fonts checkout, when it has one (the
//!    same 8-field format as the Simplified Chinese manifest, with a `Hant` face).
//!
//! Neither is required: without them `HANT_FONTS` is empty. Once one is named (the variable is set
//! or the manifest exists) it must give a `Hant` face within the native CJK cap, and
//! `CRAFT_FONTS_REQUIRED` makes any failure to do so an error instead of a warning. The face is
//! never embedded on wasm.

use std::fmt::Write as _;
use std::path::PathBuf;

#[path = "src/cjk_scripts.rs"]
mod cjk_scripts;

/// Build-script entry point: embed craft-fonts from `CRAFT_FONTS_DIR`, make a missing or invalid input fatal
/// when `CRAFT_FONTS_REQUIRED` is set, and write `craft_fonts.rs` to `OUT_DIR`.
fn main() {
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_DIR");
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_REQUIRED");
    println!("cargo::rerun-if-env-changed={HANT_FONT_VAR}");
    let mut src = String::from("pub static CRAFT_FONTS: &[EmbeddedFace] = &[\n");
    let required = std::env::var_os("CRAFT_FONTS_REQUIRED").is_some();
    if let Some(dir) = std::env::var_os("CRAFT_FONTS_DIR").map(PathBuf::from) {
        match craft_fonts(&dir, required) {
            Ok(entries) => src.push_str(&entries),
            Err(e) if required => println!("cargo::error=CRAFT_FONTS_DIR={}: {e}", dir.display()),
            Err(e) => println!("cargo::warning=building without craft-fonts: CRAFT_FONTS_DIR={}: {e}", dir.display()),
        }
    } else if required {
        println!("cargo::error=CRAFT_FONTS_REQUIRED is set but CRAFT_FONTS_DIR is missing");
    }
    src.push_str("];\n");
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let out = out_dir.join("craft_fonts.rs");
    if let Err(e) = std::fs::write(&out, src) {
        println!("cargo::error=writing {}: {e}", out.display());
    }
    let mut hant = String::from("pub static HANT_FONTS: &[EmbeddedFace] = &[\n");
    let craft_dir = std::env::var_os("CRAFT_FONTS_DIR").filter(|d| !d.is_empty()).map(PathBuf::from);
    let env_font = std::env::var_os(HANT_FONT_VAR).filter(|v| !v.is_empty()).map(PathBuf::from);
    match hant_faces(env_font.as_deref(), craft_dir.as_deref(), target_is_wasm()) {
        Ok(entries) => hant.push_str(&entries),
        Err(e) if required => println!("cargo::error={e}"),
        Err(e) => println!("cargo::warning=building without the Traditional Chinese font: {e}"),
    }
    hant.push_str("];\n");
    let out = out_dir.join("hant_fonts.rs");
    if let Err(e) = std::fs::write(&out, hant) {
        println!("cargo::error=writing {}: {e}", out.display());
    }
}

/// The variable naming the Traditional Chinese font file (its licence is `OFL.txt` beside it).
const HANT_FONT_VAR: &str = "SXPDF_HANT_FONT";

/// The family the font named by [`HANT_FONT_VAR`] is embedded as: the reviewed native UI face
/// (`cjk_scripts::NATIVE_UI_CJK_FAMILIES`). A test checks its name table says the same.
const HANT_FAMILY: &str = "Source Han Sans TC";

fn target_is_wasm() -> bool {
    std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32")
}

/// The `EmbeddedFace` initialiser of the Traditional Chinese face: from `env_font` when set, else
/// from craft-fonts' `fonts/traditional-chinese-manifest.txt` when the checkout has one. Empty on
/// wasm and when neither names a face; an error when the one named gives no usable `Hant` face.
fn hant_faces(env_font: Option<&std::path::Path>, craft_dir: Option<&std::path::Path>, wasm: bool) -> Result<String, String> {
    if wasm {
        if env_font.is_some() {
            println!("cargo::warning={HANT_FONT_VAR} is ignored on wasm: the Traditional Chinese face is native-only");
        }
        return Ok(String::new());
    }
    if let Some(font) = env_font {
        return hant_file(font);
    }
    let Some(dir) = craft_dir else { return Ok(String::new()) };
    let manifest_path = dir.join("fonts/traditional-chinese-manifest.txt");
    println!("cargo::rerun-if-changed={}", manifest_path.display());
    match manifest_path.try_exists() {
        Ok(true) => manifest(dir, &manifest_path, false, Some("Hant")),
        Ok(false) => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", manifest_path.display())),
    }
}

/// The face at `font` (named by [`HANT_FONT_VAR`]), with `OFL.txt` beside it, as [`HANT_FAMILY`]
/// Regular, tagged `Hani,Hant`, within the native CJK cap.
fn hant_file(font: &std::path::Path) -> Result<String, String> {
    let what = format!("{HANT_FONT_VAR}={}", font.display());
    println!("cargo::rerun-if-changed={}", font.display());
    let path = font.canonicalize().map_err(|e| format!("{what}: {e}"))?;
    let len = std::fs::metadata(&path).map_err(|e| format!("{what}: {e}"))?.len();
    let licence = path.parent().map(|p| p.join("OFL.txt")).ok_or_else(|| format!("{what}: no folder"))?;
    println!("cargo::rerun-if-changed={}", licence.display());
    if !licence.is_file() {
        return Err(format!("{what}: the licence {} is missing (put the font's OFL.txt beside it)", licence.display()));
    }
    let cap = cjk_scripts::cjk_cap_bytes(HANT_FAMILY, false);
    if len > cap {
        return Err(format!("{what}: {len} bytes is over the {cap}-byte native Chinese UI cap"));
    }
    Ok(format!(
        "    EmbeddedFace {{ family: {HANT_FAMILY:?}, style: \"Regular\", scripts: &[\"Hani\", \"Hant\"], index: 0, bytes: include_bytes!({:?}), role: None }},\n",
        path.display().to_string()
    ))
}

/// The main manifest, plus the native-only Simplified Chinese manifest. The latter is optional
/// for ordinary builds and required when `CRAFT_FONTS_REQUIRED` is set, so a required build can
/// never pass the Chinese UI tests only by skipping them.
fn craft_fonts(dir: &std::path::Path, required: bool) -> Result<String, String> {
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32");
    let mut out = manifest(dir, &dir.join("fonts/manifest.txt"), wasm, None)?;
    if !wasm {
        let chinese = dir.join("fonts/simplified-chinese-manifest.txt");
        println!("cargo::rerun-if-changed={}", chinese.display());
        match chinese.try_exists() {
            Ok(false) if required => {
                return Err(format!("{}: CRAFT_FONTS_REQUIRED is set but the simplified-Chinese font manifest is missing", chinese.display()));
            }
            Ok(false) => {}
            Ok(true) => match manifest(dir, &chinese, false, required.then_some("Hans")) {
                Ok(entries) => out.push_str(&entries),
                // A broken optional addition must never discard the main Japanese/symbol/RTL faces.
                Err(e) if required => return Err(e),
                Err(e) => println!("cargo::warning=skipping optional Chinese fonts: {e}"),
            },
            Err(e) if required => return Err(format!("{}: {e}", chinese.display())),
            Err(e) => println!("cargo::warning=skipping optional Chinese fonts: {}: {e}", chinese.display()),
        }
    }
    Ok(out)
}

/// One `EmbeddedFace { .. }` initialiser per manifest line, with the line's face index and role.
///
/// `required` names the script of a required native Chinese manifest (`Hans` for the Simplified
/// one under `CRAFT_FONTS_REQUIRED`, `Hant` for the Traditional one): a face that does not fit its
/// cap must fail the build rather than be silently left out, and the manifest must give a face
/// tagged exactly that script, so a build cannot pass without the Chinese face it promises.
fn manifest(dir: &std::path::Path, manifest: &std::path::Path, wasm: bool, required: Option<&str>) -> Result<String, String> {
    let strict_cap = required.is_some();
    println!("cargo::rerun-if-changed={}", manifest.display());
    let text = std::fs::read_to_string(manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let entries = craft_fonts_build::parse_manifest(&text).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let mut out = String::new();
    // A required native Chinese manifest must add its own script's face, not merely some other
    // CJK face that happens to fit: otherwise CRAFT_FONTS_REQUIRED would pass while the promised
    // Chinese fallback is still absent.
    let mut has_required = false;
    for entry in &entries {
        let (family, style, file) = (entry.family.as_str(), entry.style.as_str(), entry.file.as_str());
        let has = |script: &str| entry.scripts.iter().any(|s| s == script);
        // Keep the upstream general CJK size cap. The separately pinned native Chinese UI
        // face has its own bound; web builds retain the smaller general limit. A required
        // Chinese face over its cap fails the build instead of being silently omitted.
        let cjk = entry.scripts.iter().any(|s| cjk_scripts::is_cjk_script(s));
        if cjk && let Ok(metadata) = std::fs::metadata(dir.join(file)) {
            match cjk_scripts::cjk_size_decision(family, metadata.len(), wasm, strict_cap) {
                cjk_scripts::CjkSizeDecision::Embed => {}
                cjk_scripts::CjkSizeDecision::Skip => continue,
                cjk_scripts::CjkSizeDecision::Reject => {
                    let cap = cjk_scripts::cjk_cap_bytes(family, wasm);
                    return Err(format!(
                        "{file}: the {family} face is larger than the {cap}-byte native Chinese UI cap; CRAFT_FONTS_REQUIRED cannot embed it"
                    ));
                }
            }
        }
        // Arabic interface faces are small, so the web build keeps them too. Telugu faces too, for
        // the Telugu interface; the Hebrew ones (small), for Hebrew text and Edit text on the web;
        // and Devanagari, for the Hindi interface (one small face).
        let web_face = (family == "BIZ UDPGothic" && style == "Regular") || ["Arab", "Telu", "Hebr", "Thai", "Deva"].into_iter().any(has);
        if wasm && !web_face {
            continue;
        }
        has_required |= required.is_some_and(|script| cjk_scripts::has_script_tag(&entry.scripts, script));
        let path = dir.join(file).canonicalize().map_err(|e| format!("{file}: {e}"))?;
        println!("cargo::rerun-if-changed={}", path.display());
        let scripts: Vec<String> = entry.scripts.iter().map(|s| format!("{s:?}")).collect();
        let _ = writeln!(
            out,
            "    EmbeddedFace {{ family: {family:?}, style: {style:?}, scripts: &[{}], index: {}, bytes: include_bytes!({:?}), role: {:?} }},",
            scripts.join(", "),
            entry.index,
            path.display().to_string(),
            entry.role.as_deref(),
        );
    }
    if let Some(script) = required.filter(|_| !has_required) {
        return Err(format!("{}: the manifest emits no {script} face (a required native Chinese face)", manifest.display()));
    }
    Ok(out)
}

#[cfg(test)]
mod manifest_tests {
    use super::*;

    /// Regression test: a required native-font manifest must declare at least one Hans face, while optional
    /// input accepts another script and a missing asset still fails.
    #[test]
    fn required_native_manifest_rejects_non_hans_faces_after_parsing() {
        let root = std::env::temp_dir().join(format!("pdfcraft-required-hans-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("face.ttf"), b"synthetic manifest fixture").unwrap();
        let path = root.join("manifest.txt");
        let line = |scripts: &str| format!("Fixture | Regular | face.ttf | {scripts} | OFL-1.1 | OFL.txt | 00 | fixture\n");
        for scripts in ["Hant,Latn", "Hans-HK,Latn", "Latn"] {
            std::fs::write(&path, line(scripts)).unwrap();
            assert!(manifest(&root, &path, false, Some("Hans")).unwrap_err().contains("no Hans face"), "{scripts}");
            assert!(manifest(&root, &path, false, None).unwrap().contains("EmbeddedFace {"), "optional input stays usable");
        }
        std::fs::write(&path, line("Latn, Hans")).unwrap();
        assert!(manifest(&root, &path, false, Some("Hans")).unwrap().contains("EmbeddedFace {"));
        std::fs::remove_file(root.join("face.ttf")).unwrap();
        assert!(manifest(&root, &path, false, Some("Hans")).is_err(), "a missing Hans asset cannot satisfy required input");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The Traditional Chinese face named by the variable needs its licence beside it and must fit
    /// the native cap; the browser build never takes it, and without a source there is none.
    #[test]
    fn the_hant_font_needs_its_licence_and_fits_the_native_cap() {
        let root = std::env::temp_dir().join(format!("pdfcraft-hant-input-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let font = root.join("SourceHanSansTC-Regular.otf");
        std::fs::write(&font, b"synthetic face fixture").unwrap();
        assert!(hant_file(&font).unwrap_err().contains("OFL.txt"), "no licence beside it");
        std::fs::write(root.join("OFL.txt"), b"synthetic licence fixture").unwrap();
        let entry = hant_file(&font).unwrap();
        assert!(entry.contains("\"Source Han Sans TC\"") && entry.contains("\"Hant\""), "{entry}");
        assert_eq!(hant_faces(Some(&font), None, false).unwrap(), entry, "the variable wins");
        assert_eq!(hant_faces(Some(&font), None, true).unwrap(), "", "never on wasm");
        assert_eq!(hant_faces(None, Some(&root), false).unwrap(), "", "a checkout without the manifest gives none");
        // A craft-fonts checkout with the Traditional Chinese manifest: it must give a Hant face.
        std::fs::create_dir_all(root.join("fonts")).unwrap();
        let line =
            |scripts: &str| format!("Source Han Sans TC | Regular | SourceHanSansTC-Regular.otf | {scripts} | OFL-1.1 | OFL.txt | 00 | fixture\n");
        std::fs::write(root.join("fonts/traditional-chinese-manifest.txt"), line("Hani,Hant")).unwrap();
        assert!(hant_faces(None, Some(&root), false).unwrap().contains("EmbeddedFace {"));
        std::fs::write(root.join("fonts/traditional-chinese-manifest.txt"), line("Hani,Hans")).unwrap();
        assert!(hant_faces(None, Some(&root), false).unwrap_err().contains("no Hant face"));
        std::fs::File::options().write(true).open(&font).unwrap().set_len(cjk_scripts::MAX_NATIVE_UI_CJK_BYTES + 1).unwrap();
        assert!(hant_file(&font).unwrap_err().contains("cap"), "over the native cap");
        assert!(hant_file(&root.join("missing.ttf")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
