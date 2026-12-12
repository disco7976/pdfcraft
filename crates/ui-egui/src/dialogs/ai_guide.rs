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

/// The command line program the guide names: the one installed beside this app. A build run from its
/// own folder has none under the packaged name; it names where the installer puts it, so a guide
/// copied from such a build still suits a customer's computer.
#[cfg(not(target_arch = "wasm32"))]
fn cli_path() -> String {
    let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(std::path::Path::to_path_buf));
    let folder = |var: &str, below: &str| std::env::var_os(var).map(|root| std::path::PathBuf::from(root).join(below));
    named_cli(beside, folder("ProgramFiles", "SXPDF"), folder("LOCALAPPDATA", "Programs/SXPDF"))
        .to_string_lossy()
        .replace('/', std::path::MAIN_SEPARATOR_STR)
}

/// `sxpdf-cli` in the first of these folders that has it, else in the folder of an "only for me" install.
#[cfg(not(target_arch = "wasm32"))]
fn named_cli(beside: Option<std::path::PathBuf>, everyone: Option<std::path::PathBuf>, only_me: Option<std::path::PathBuf>) -> std::path::PathBuf {
    let cli = |dir: std::path::PathBuf| dir.join(format!("sxpdf-cli{}", std::env::consts::EXE_SUFFIX));
    let only_me = only_me.map(cli);
    let installed = [beside.map(cli), only_me.clone(), everyone.map(cli)].into_iter().flatten().find(|p| p.is_file());
    installed.or(only_me).unwrap_or_else(|| cli(std::path::PathBuf::new()))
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
            let prompt = page.split("<pre>").nth(1).and_then(|b| b.split("</pre>").next()).unwrap();
            assert!(!prompt.contains("測試"), "{code}: the prompt suits any computer, so it names no folder of this one");
            let block = page.split("<pre>").find(|b| b.starts_with('{')).and_then(|b| b.split("</pre>").next()).unwrap().replace("&amp;", "&");
            let json: serde_json::Value = serde_json::from_str(&block).unwrap();
            assert_eq!(json["mcpServers"]["sxpdf"]["command"], cli, "{code}");
        }
    }

    /// Either kind of install names its own program; a build's folder is never named.
    #[test]
    fn the_guide_names_the_installed_program_and_never_a_build_folder() {
        let root = std::env::temp_dir().join(format!("sxpdf-guide-{}", std::process::id()));
        let [build, everyone, only_me] = ["build", "everyone", "only-me"].map(|d| root.join(d));
        for dir in [&build, &everyone, &only_me] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let cli = format!("sxpdf-cli{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(build.join(format!("pdfcraft-cli{}", std::env::consts::EXE_SUFFIX)), "").unwrap();
        let named = |beside: &std::path::Path| super::named_cli(Some(beside.to_path_buf()), Some(everyone.clone()), Some(only_me.clone()));
        assert_eq!(named(&build), only_me.join(&cli), "nothing is installed");
        std::fs::write(everyone.join(&cli), "").unwrap();
        assert_eq!(named(&build), everyone.join(&cli));
        std::fs::write(only_me.join(&cli), "").unwrap();
        assert_eq!(named(&everyone), everyone.join(&cli), "the running copy comes first");
        assert_eq!(named(&only_me), only_me.join(&cli));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_with_spaces_and_chinese_makes_a_plain_address() {
        let url = super::file_url(std::path::Path::new(r"C:\a b\測.html"));
        assert_eq!(url, "file:///C:/a%20b/%E6%B8%AC.html");
    }
}
