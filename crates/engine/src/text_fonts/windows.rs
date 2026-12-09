//! Fonts Windows knows of beyond its font folders: the values of the `Fonts` registry keys of the
//! machine and of the user. Per-user installs and programs that install fonts into their own
//! folders register a full path there; the system's own fonts register a bare file name in
//! `%WINDIR%\Fonts`.
//!
//! The values are untrusted input. [`registered_font_files`] turns them into paths without
//! touching the registry, so it is tested everywhere; only [`read_registry`] is Windows code.

use std::path::{Component, Path, PathBuf};

/// The registry key both hives list fonts under.
pub const FONTS_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// The most registry values considered, from both hives together.
pub const MAX_REGISTERED: usize = 8_192;

/// The font file extensions the index reads.
pub const FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Whether `path` names a font file the index reads, by its extension.
pub fn is_font_file(path: &Path) -> bool {
    path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| FONT_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The environment Windows font folders come from.
#[derive(Clone, Debug, Default)]
pub struct WinEnv {
    /// `%WINDIR%` (else `%SystemRoot%`).
    pub windir: Option<PathBuf>,
    /// `%LOCALAPPDATA%`.
    pub local_app_data: Option<PathBuf>,
}

impl WinEnv {
    /// The variables of this process; empty values count as unset.
    pub fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        Self { windir: var("WINDIR").or_else(|| var("SystemRoot")), local_app_data: var("LOCALAPPDATA") }
    }

    /// `%WINDIR%\Fonts`, where a bare registered file name lives.
    pub fn fonts_dir(&self) -> Option<PathBuf> {
        self.windir.as_ref().map(|w| w.join("Fonts"))
    }

    /// The system font folder and the per-user one (`%LOCALAPPDATA%\Microsoft\Windows\Fonts`).
    pub fn font_dirs(&self) -> Vec<PathBuf> {
        self.fonts_dir().into_iter().chain(self.local_app_data.as_ref().map(|l| l.join("Microsoft").join("Windows").join("Fonts"))).collect()
    }
}

/// Whether `value` names a network location: `\\server\share`, `//server/share`, or the long
/// form `\\?\UNC\server\share`. A font there could stall the scan on an offline share.
fn is_unc(value: &str) -> bool {
    let v = value.as_bytes();
    let long_unc = value.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\"));
    long_unc || (v.len() >= 2 && matches!(v[0], b'\\' | b'/') && matches!(v[1], b'\\' | b'/') && !value.starts_with(r"\\?\"))
}

/// The font files `values` (registry value name and data pairs) register: each must have a font
/// extension and not be a network path; a relative name is a file in `fonts_dir` and may not
/// climb out of it; each must resolve (links followed) to a regular file that is not on a network
/// share. At most [`MAX_REGISTERED`] values are looked at; the result is sorted and has no
/// repeats.
pub fn registered_font_files(values: impl IntoIterator<Item = (String, String)>, fonts_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = values
        .into_iter()
        .take(MAX_REGISTERED)
        .filter_map(|(_, data)| {
            let data = data.trim().trim_end_matches('\0');
            if data.is_empty() || is_unc(data) || data.len() > 32_767 {
                return None;
            }
            let path = Path::new(data);
            if !is_font_file(path) {
                return None;
            }
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                if path.components().any(|c| !matches!(c, Component::Normal(_))) {
                    return None;
                }
                fonts_dir?.join(path)
            };
            let real = path.canonicalize().ok()?;
            if real.to_str().is_some_and(is_unc) || !std::fs::metadata(&real).is_ok_and(|m| m.is_file()) {
                return None;
            }
            Some(real)
        })
        .collect();
    files.sort();
    files.dedup();
    files
}

/// The values of the machine's and then the user's [`FONTS_KEY`], as name and data, at most
/// [`MAX_REGISTERED`] in all. Values that are not strings are left out.
#[cfg(windows)]
pub fn read_registry() -> Vec<(String, String)> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
    [LOCAL_MACHINE, CURRENT_USER]
        .into_iter()
        .filter_map(|hive| hive.open(FONTS_KEY).ok())
        .flat_map(|key| {
            key.values()
                .map(|values| values.take(MAX_REGISTERED).filter_map(|(name, v)| Some((name, String::try_from(v).ok()?))).collect::<Vec<_>>())
                .unwrap_or_default()
        })
        .take(MAX_REGISTERED)
        .collect()
}

/// No registry elsewhere.
#[cfg(not(windows))]
pub fn read_registry() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pdfcraft-winfonts-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn pair(data: impl Into<String>) -> (String, String) {
        ("Some Font (TrueType)".into(), data.into())
    }

    #[test]
    fn registered_names_resolve_in_the_font_folder_and_full_paths_stand() {
        let root = tmp("resolve");
        let (fonts, user) = (root.join("Fonts"), root.join("user"));
        std::fs::create_dir_all(&fonts).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(fonts.join("msjh.ttc"), b"x").unwrap();
        std::fs::write(user.join("Kai.TTF"), b"x").unwrap();
        std::fs::write(fonts.join("notes.txt"), b"x").unwrap();
        std::fs::create_dir_all(fonts.join("folder.ttf")).unwrap();
        let values = vec![
            pair("msjh.ttc"),
            pair(user.join("Kai.TTF").to_string_lossy()),
            pair("msjh.ttc"),                                                                         // twice
            pair(fonts.join("msjh.ttc").to_string_lossy()),                                           // the same file by full path
            pair("missing.ttf"),                                                                      // not there
            pair("notes.txt"),                                                                        // not a font extension
            pair("folder.ttf"),                                                                       // not a file
            pair(r"\\server\share\font.ttf"),                                                         // network share
            pair("//server/share/font.ttf"),                                                          // network share
            pair(r"\\?\UNC\server\share\font.ttf"),                                                   // network share, long form
            pair(format!("..{}user{}Kai.TTF", std::path::MAIN_SEPARATOR, std::path::MAIN_SEPARATOR)), // climbs out
            pair(""),
            pair("\0"),
        ];
        let found = registered_font_files(values, Some(&fonts));
        let expected = {
            let mut e = vec![fonts.join("msjh.ttc").canonicalize().unwrap(), user.join("Kai.TTF").canonicalize().unwrap()];
            e.sort();
            e
        };
        assert_eq!(found, expected);
        // Without a font folder, only full paths resolve.
        assert_eq!(
            registered_font_files(vec![pair("msjh.ttc"), pair(user.join("Kai.TTF").to_string_lossy())], None),
            [expected.iter().find(|p| p.ends_with("Kai.TTF")).unwrap().clone()]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_registered_link_counts_as_the_file_it_reaches() {
        let root = tmp("link");
        std::fs::write(root.join("real.otf"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("real.otf"), root.join("link.otf")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("dir.ttf")).unwrap();
        let found = registered_font_files(vec![pair("link.otf"), pair("real.otf"), pair("dir.ttf")], Some(&root));
        assert_eq!(found, [root.join("real.otf").canonicalize().unwrap()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_the_first_values_are_looked_at() {
        let root = tmp("cap");
        std::fs::write(root.join("late.ttf"), b"x").unwrap();
        let values = std::iter::repeat_with(|| pair("missing.ttf")).take(MAX_REGISTERED).chain([pair("late.ttf")]);
        assert!(registered_font_files(values, Some(&root)).is_empty(), "the value past the cap is not read");
        let values = std::iter::repeat_with(|| pair("missing.ttf")).take(MAX_REGISTERED - 1).chain([pair("late.ttf")]);
        assert_eq!(registered_font_files(values, Some(&root)).len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_windows_folders_come_from_the_environment() {
        let env = WinEnv { windir: Some(PathBuf::from("W")), local_app_data: Some(PathBuf::from("L")) };
        assert_eq!(env.font_dirs(), [Path::new("W").join("Fonts"), Path::new("L").join("Microsoft").join("Windows").join("Fonts")]);
        assert!(WinEnv::default().font_dirs().is_empty());
        assert!(is_font_file(Path::new("a.OTC")) && !is_font_file(Path::new("a.fon")) && !is_font_file(Path::new("ttf")));
    }
}
