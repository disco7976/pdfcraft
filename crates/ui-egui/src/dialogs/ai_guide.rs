//! Help ▸ How to connect your AI app: the guide for connecting a desktop AI app to
//! `pdfcraft-cli mcp`. The guide ships inside the app, so it works offline; it is written to the
//! settings folder with this copy's own command line program filled in, and opened in the browser.

use crate::PdfCraftApp;

const ENGLISH: &str = include_str!("../../guide/connect-ai.en.html");
const TRADITIONAL_CHINESE: &str = include_str!("../../guide/connect-ai.zh-hant.html");

/// The guide in the interface language `code`, for the command line program `cli`.
fn page(code: &str, cli: &str) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let text = if code.eq_ignore_ascii_case("zh-hant") { TRADITIONAL_CHINESE } else { ENGLISH };
    text.replace("@CLI_JSON@", &escape(&cli.replace('\\', "\\\\"))).replace("@CLI@", &escape(cli))
}

/// The command line program installed beside this app, under its packaged name or the build's.
#[cfg(not(target_arch = "wasm32"))]
fn cli_path() -> String {
    let dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(std::path::Path::to_path_buf)).unwrap_or_default();
    let named = |name: &str| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let build = named("pdfcraft-cli");
    if build.is_file() { build } else { named("sxpdf-cli") }.to_string_lossy().into_owned()
}

impl PdfCraftApp {
    /// Writes the guide and opens it in the browser (`ai.guide`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_ai_guide(&mut self) {
        let dir = self.settings.as_ref().and_then(|s| s.dir()).map_or_else(std::env::temp_dir, std::path::Path::to_path_buf);
        let path = dir.join("connect-ai.html");
        let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, page(crate::i18n::current().code(), &cli_path())));
        match written {
            Ok(()) => self.open_url(&file_url(&path)),
            Err(e) => self.notify_fmt("Couldn't open the guide: {e}", &[("e", &e.to_string())]),
        }
    }

    /// The web build has no command line program to connect to.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn open_ai_guide(&mut self) {
        self.notify_tr("Connecting an AI app needs SXPDF installed on this computer");
    }
}

/// `path` as a `file:` address, every byte outside the plain characters percent-encoded.
#[cfg(not(target_arch = "wasm32"))]
fn file_url(path: &std::path::Path) -> String {
    use std::fmt::Write as _;
    let mut url = String::from("file://");
    let text = path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    if !text.starts_with('/') {
        url.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"/:-_.~".contains(&b) {
            url.push(char::from(b));
        } else {
            let _ = write!(url, "%{b:02X}");
        }
    }
    url
}

#[cfg(test)]
mod tests {
    /// The settings a customer pastes must be valid in both languages, whatever the folder is called.
    #[test]
    fn the_settings_block_is_json_naming_the_program() {
        let cli = r"C:\Users\測試 & Co\SXPDF\sxpdf-cli.exe";
        for code in ["zh-hant", "en"] {
            let page = super::page(code, cli);
            assert!(!page.contains("@CLI"), "{code}: a placeholder is left");
            let block = page.split("<pre>").find(|b| b.starts_with('{')).and_then(|b| b.split("</pre>").next()).unwrap().replace("&amp;", "&");
            let json: serde_json::Value = serde_json::from_str(&block).unwrap();
            assert_eq!(json["mcpServers"]["sxpdf"]["command"], cli, "{code}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_with_spaces_and_chinese_makes_a_plain_address() {
        let url = super::file_url(std::path::Path::new(r"C:\a b\測.html"));
        assert_eq!(url, "file:///C:/a%20b/%E6%B8%AC.html");
    }
}
