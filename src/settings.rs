//! Preferences kept between runs.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MAX_RECENT: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub recent: Vec<PathBuf>,
    pub dark: bool,
    pub auto_sync: bool,
    pub compile_on_save: bool,
    pub sidebar: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { recent: Vec::new(), dark: false, auto_sync: false, compile_on_save: true, sidebar: true }
    }
}

fn path() -> Option<PathBuf> {
    // The override keeps tests away from the user's own settings.
    if let Some(dir) = std::env::var_os("LATEX_EDITOR_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("settings.json"));
    }
    Some(dirs::config_dir()?.join("latex-editor").join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = path() else { return };
        if let (Some(parent), Ok(text)) = (path.parent(), serde_json::to_string_pretty(self)) {
            let _ = std::fs::create_dir_all(parent);
            let _ = write_file(&path, &text);
        }
    }

    pub fn remember(&mut self, project: &Path) {
        self.recent.retain(|path| path != project);
        self.recent.insert(0, project.to_path_buf());
        self.recent.truncate(MAX_RECENT);
        self.save();
    }
}

/// Replaces a file in one step, so a crash or a full disk cannot leave half of it.
pub fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    let path = crate::tools::canonical(path); // write through a link, not over it
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".saving");
    let temporary = path.with_file_name(name);
    std::fs::write(&temporary, text)?;
    if let Ok(meta) = std::fs::metadata(&path) {
        let _ = std::fs::set_permissions(&temporary, meta.permissions());
    }
    std::fs::rename(&temporary, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}
