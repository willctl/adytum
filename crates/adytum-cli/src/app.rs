//! `adytum app <name>`: a Mac app that opens a desktop cell's window, so a
//! person needs no terminal. It holds no more than the call to
//! `adytum view <name> --open`, and shows what went wrong if that fails.

use std::path::{Path, PathBuf};

use adytum::{CellName, Error};

/// The longest name an app may have.
const LONGEST: usize = 60;

/// An app's two files, by their place in it.
pub(crate) struct App {
    label: String,
    id: String,
    script: String,
}

/// Text inside single quotes for sh.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

impl App {
    /// `adytum` is the program the app calls, and `home` Adytum's folder when
    /// it is not the usual one.
    pub(crate) fn new(cell: &CellName, label: Option<&str>, adytum: &Path, home: Option<&Path>) -> Result<App, Error> {
        let label = label.unwrap_or_else(|| cell.as_str()).to_owned();
        if label.trim() != label || label.is_empty() || label.len() > LONGEST || label.starts_with('.') || label.chars().any(|c| c.is_control() || c == '/' || c == ':') {
            return Err(Error::Invalid { what: "app name", rule: "1 to 60 bytes with no slash, colon or line break, not starting with a dot" });
        }
        let folder = adytum.parent().unwrap_or(Path::new("/usr/local/bin")).display().to_string();
        let home = home.map(|h| format!("export ADYTUM_HOME={}\n", quoted(&h.display().to_string()))).unwrap_or_default();
        // An app opened from the Finder has no PATH of the person's own.
        let script = format!(
            "#!/bin/sh\n# Made by adytum app.\nexport PATH={}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin\n{home}out=$({} view {cell} --open 2>&1 </dev/null) && exit 0\n\
             exec /usr/bin/osascript -e 'on run words' -e 'display alert \"The window did not open\" message (item 1 of words)' -e 'end run' \"$out\"\n",
            quoted(&folder),
            quoted(&adytum.display().to_string()),
        );
        Ok(App { label, id: format!("adytum.view.{cell}"), script })
    }

    fn plist(&self) -> String {
        let entries = [("CFBundleIdentifier", self.id.as_str()), ("CFBundleName", self.label.as_str()), ("CFBundleExecutable", "open"), ("CFBundlePackageType", "APPL")];
        let entries = entries.map(|(k, v)| format!("<key>{k}</key><string>{}</string>", xml(v))).concat();
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>{entries}<key>LSUIElement</key><true/></dict></plist>\n")
    }

    /// Writes the app into `folder` and gives its path. An app of the same
    /// name that is not this cell's is left alone.
    pub(crate) fn write(&self, folder: &Path) -> Result<PathBuf, Error> {
        let io = |source| Error::Io { what: "write the app", source };
        let app = folder.join(format!("{}.app", self.label));
        let plist = app.join("Contents/Info.plist");
        if app.exists() && !std::fs::read_to_string(&plist).is_ok_and(|t| t.contains(&format!("<string>{}</string>", self.id))) {
            return Err(Error::BadPath { path: app.display().to_string(), rule: "an app that is not this cell's has this name; pick another with --label" });
        }
        let program = app.join("Contents/MacOS/open");
        std::fs::create_dir_all(app.join("Contents/MacOS")).map_err(io)?;
        std::fs::write(&program, &self.script).map_err(io)?;
        #[cfg(unix)]
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(io)?;
        std::fs::write(plist, self.plist()).map_err(io)?;
        Ok(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(label: Option<&str>) -> Result<App, Error> {
        App::new(&"adytum-shop-ff".parse().unwrap(), label, Path::new("/Users/it's me/.local/bin/adytum"), Some(Path::new("/tmp/a home")))
    }

    fn app_named(label: &str) -> Result<App, Error> {
        app(Some(label))
    }

    #[test]
    fn an_app_calls_the_view_with_every_path_quoted() {
        let app = app(Some("Shop & co")).unwrap();
        assert!(app.script.contains(r"$('/Users/it'\''s me/.local/bin/adytum' view adytum-shop-ff --open"), "{}", app.script);
        assert!(app.script.contains("export ADYTUM_HOME='/tmp/a home'\n"), "{}", app.script);
        assert!(app.plist().contains("<key>CFBundleName</key><string>Shop &amp; co</string>"), "{}", app.plist());
        for bad in ["", " a", "a/b", "a:b", ".a", "a\nb"] {
            assert!(app_named(bad).is_err(), "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_app_is_written_again_but_never_over_another_ones() {
        let folder = std::env::temp_dir().join(format!("adytum-app-{}", std::process::id()));
        let app = app(Some("Shop")).unwrap();
        let path = app.write(&folder).unwrap();
        assert_eq!(app.write(&folder).unwrap(), path);
        let checked = std::process::Command::new("sh").arg("-n").arg(path.join("Contents/MacOS/open")).status().unwrap();
        assert!(checked.success());
        std::fs::write(path.join("Contents/Info.plist"), "<string>com.example.shop</string>").unwrap();
        assert!(app.write(&folder).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
