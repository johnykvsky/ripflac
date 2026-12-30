//! Settings and state in TOML files, and the size of the window.

use crate::atomic_file;
use eframe::egui::{Context, ViewportBuilder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};
use std::{env, fs, io};
use toml_edit::{DocumentMut, Item, TableLike};

/// For what the user chooses: `~/.config/<app>`.
pub fn config_folder(app: &str) -> PathBuf {
    folder(env::var_os("XDG_CONFIG_HOME"), ".config").join(app)
}

/// For what the app remembers: `~/.local/state/<app>`.
pub fn state_folder(app: &str) -> PathBuf {
    folder(env::var_os("XDG_STATE_HOME"), ".local/state").join(app)
}

fn folder(chosen: Option<std::ffi::OsString>, usual: &str) -> PathBuf {
    chosen
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(usual))
}

/// A TOML file and its content. The type needs `#[serde(default)]`, so that old
/// files still load after a field was added.
pub struct Stored<T> {
    path: PathBuf,
    pub value: T,
}

impl<T: Default + Serialize + DeserializeOwned> Stored<T> {
    /// Also returns what is wrong with the file. Then the defaults are used, and
    /// `change` leaves the file alone until it is repaired.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let (value, problem) = match read(&path) {
            Ok(value) => (value, None),
            Err(problem) => (T::default(), Some(problem)),
        };
        (Self { path, value }, problem)
    }

    /// Starts from the file, so that edits made by hand are not lost, and writes
    /// only what changed: comments and order stay. The change applies to the
    /// running app even if it cannot be saved.
    pub fn change(&mut self, change: impl FnOnce(&mut T)) -> Result<(), String> {
        let current = read(&self.path);
        let result = current.map(|value| self.value = value);
        let old = toml_edit::ser::to_document(&self.value);
        change(&mut self.value);
        result?;
        let problem = |e: &dyn std::fmt::Display| format!("{}: {e}", self.path.display());
        let old = old.map_err(|e| problem(&e))?;
        let new = toml_edit::ser::to_document(&self.value).map_err(|e| problem(&e))?;
        let mut file: DocumentMut = text(&self.path)
            .map_err(|e| problem(&e))?
            .parse()
            .map_err(|e| problem(&e))?;
        apply(file.as_table_mut(), old.as_table(), new.as_table());
        write(&self.path, &file.to_string()).map_err(|e| problem(&e))
    }

    /// For state, which nobody repairs by hand: keeps a broken file under
    /// another name, so that the app can go on saving.
    pub fn set_aside(&self) {
        let _ = fs::rename(&self.path, self.path.with_extension("toml.broken"));
    }
}

fn read<T: Default + DeserializeOwned>(path: &Path) -> Result<T, String> {
    let text = text(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml_edit::de::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// No file is the same as an empty one: all defaults.
fn text(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

/// Brings the difference between `old` and `new` into the file. Everything else
/// stays, also settings this version does not know.
fn apply(file: &mut dyn TableLike, old: &dyn TableLike, new: &dyn TableLike) {
    for (key, _) in old.iter() {
        // An `Option` that became `None`.
        if !new.contains_key(key) {
            file.remove(key);
        }
    }
    for (key, value) in new.iter() {
        let before = old.get(key);
        if before.is_some_and(|b| b.to_string() == value.to_string()) {
            continue;
        }
        let Some(item) = file.get_mut(key) else {
            file.insert(key, value.clone());
            continue;
        };
        if let (Some(before), Some(value), Some(table)) = (
            before.and_then(Item::as_table_like),
            value.as_table_like(),
            item.as_table_like_mut(),
        ) {
            apply(table, before, value);
            continue;
        }
        let mut value = value.clone();
        // The comment behind the value.
        if let (Some(from), Some(to)) = (item.as_value(), value.as_value_mut()) {
            *to.decor_mut() = from.decor().clone();
        }
        *item = value;
    }
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    atomic_file::write(path, text.as_bytes())
}

/// Part of the state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSize {
    width: f32,
    height: f32,
    maximized: bool,
}

impl Default for WindowSize {
    fn default() -> Self {
        Self {
            width: 1100.0,
            height: 760.0,
            maximized: false,
        }
    }
}

impl WindowSize {
    pub fn apply(self, window: ViewportBuilder) -> ViewportBuilder {
        window
            .with_inner_size([self.width, self.height])
            .with_maximized(self.maximized)
    }

    /// Call while the window is visible.
    pub fn remember(&mut self, ctx: &Context) {
        self.maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        // The size to go back to is the one from before.
        if !self.maximized {
            let size = ctx.viewport_rect().size() * ctx.zoom_factor();
            (self.width, self.height) = (size.x, size.y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Sample {
        a: u32,
        b: u32,
        name: Option<String>,
        window: WindowSize,
    }

    fn sample(a: u32, b: u32) -> Sample {
        Sample {
            a,
            b,
            ..Sample::default()
        }
    }

    #[test]
    fn keeps_edits_made_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/settings.toml");
        let (mut file, problem) = Stored::<Sample>::load(path.clone());
        assert!(problem.is_none(), "no file yet");
        file.change(|s| s.a = 1).unwrap();
        fs::write(&path, "b = 5").unwrap();
        file.change(|s| s.a = 2).unwrap();
        assert_eq!(Stored::<Sample>::load(path).0.value, sample(2, 5));
    }

    #[test]
    fn changes_one_value_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let template = "# About a.\na = 1 # behind\n\nfuture = true\nname = \"x\"\n\n\
                        # The window.\n[window]\nwidth = 5.0 # wide\nheight = 6.0\n";
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, template).unwrap();
        let (mut file, problem) = Stored::<Sample>::load(path.clone());
        assert_eq!(problem, None);
        let change = |s: &mut Sample| {
            s.a = 2;
            s.name = None;
            s.window.width = 7.5;
        };
        file.change(change).unwrap();
        let expected = template
            .replace("a = 1", "a = 2")
            .replace("name = \"x\"\n", "")
            .replace("5.0", "7.5");
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    }

    #[test]
    fn never_overwrites_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        fs::write(&path, "oops").unwrap();
        let (mut file, problem) = Stored::<Sample>::load(path.clone());
        assert!(problem.unwrap().contains("settings.toml"));
        assert!(file.change(|s| s.a = 1).is_err());
        assert_eq!(file.value.a, 1, "still applies");
        assert_eq!(fs::read_to_string(&path).unwrap(), "oops");

        file.set_aside();
        file.change(|s| s.a = 2).unwrap();
        let kept = dir.path().join("settings.toml.broken");
        assert_eq!(fs::read_to_string(kept).unwrap(), "oops");
        assert_eq!(Stored::<Sample>::load(path).0.value.a, 2);
    }

    #[test]
    fn ignores_folders_that_are_not_absolute() {
        let home = PathBuf::from(env::var_os("HOME").unwrap_or_default());
        assert_eq!(folder(Some("/x".into()), ".config"), Path::new("/x"));
        assert_eq!(folder(Some("".into()), ".config"), home.join(".config"));
        assert_eq!(folder(None, ".config"), home.join(".config"));
    }
}
