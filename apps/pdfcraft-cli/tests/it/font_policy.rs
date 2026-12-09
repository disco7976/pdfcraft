//! `PDFCRAFT_FONT_POLICY=open-only` puts back the open-licence rule for the user's fonts.

use std::process::Command;

/// Inter with its open-licence declaration made unrecognisable (it declares it once, as
/// `SIL Open Font` in UTF-16): a commercial font as the licence policy sees it.
fn commercial_inter() -> Vec<u8> {
    let mut bytes = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf").to_vec();
    let needle: Vec<u8> = "SIL Open Font".encode_utf16().flat_map(u16::to_be_bytes).collect();
    let at = bytes.windows(needle.len()).position(|w| w == needle).unwrap();
    bytes[at + 1] = b'X';
    bytes
}

/// The file names `text_font_files` lists for a folder of an open and a commercial font, under
/// the policy `policy` names (`None`: the variable unset).
fn listed(test: &str, policy: Option<&str>) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("pdfcraft-cli-font-policy-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("open.ttf"), include_bytes!("../../../../assets/fonts/Inter-Regular.ttf")).unwrap();
    std::fs::write(dir.join("commercial.ttf"), commercial_inter()).unwrap();
    let script = dir.join("steps.json");
    let steps = serde_json::json!([{ "tool": "text_font_files", "args": { "directories": [dir] } }]);
    std::fs::write(&script, steps.to_string()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_pdfcraft-cli"));
    command.env_remove("PDFCRAFT_FONT_POLICY");
    if let Some(policy) = policy {
        command.env("PDFCRAFT_FONT_POLICY", policy);
    }
    let out = command.arg("run").arg("--script").arg(&script).arg("--report").output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    let fonts = report["steps"][0]["result"][0]["fonts"].as_array().unwrap_or_else(|| panic!("{report}")).clone();
    let mut names: Vec<String> = fonts.iter().map(|f| f["path"].as_str().unwrap().rsplit(['/', '\\']).next().unwrap().to_string()).collect();
    names.sort();
    names
}

#[test]
fn open_only_lists_openly_licensed_fonts_alone() {
    assert_eq!(listed("default", None), ["commercial.ttf", "open.ttf"]);
    assert_eq!(listed("open-only", Some("open-only")), ["open.ttf"]);
}
