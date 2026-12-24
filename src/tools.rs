//! Finding and starting the external programs the app relies on (TeX, git).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Folders that hold TeX or git but are often missing from the PATH of an
/// application started from a desktop menu.
fn extra_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        if let Some(local) = dirs::data_local_dir() {
            dirs.push(local.join(r"Programs\MiKTeX\miktex\bin\x64"));
        }
        dirs.push(PathBuf::from(r"C:\Program Files\MiKTeX\miktex\bin\x64"));
        dirs.push(PathBuf::from(r"C:\Program Files\Git\cmd"));
        dirs.extend(newest_subdirs(Path::new(r"C:\texlive"), r"bin\windows"));
    } else {
        dirs.push(PathBuf::from("/usr/bin/vendor_perl")); // biber on Arch
        dirs.push(PathBuf::from("/usr/local/bin"));
        let texlive = Path::new("/usr/local/texlive");
        dirs.extend(newest_subdirs(texlive, "bin/x86_64-linux"));
        dirs.extend(newest_subdirs(texlive, "bin/aarch64-linux"));
    }
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".cargo/bin"));
    }
    dirs
}

/// `base/<year>/<tail>` for every year, newest first.
fn newest_subdirs(base: &Path, tail: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join(tail))
        .filter(|path| path.is_dir())
        .collect();
    found.sort();
    found.reverse();
    found
}

/// The PATH used for every child process: the user's own, then the extras.
fn search_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    dirs.extend(extra_dirs());
    dirs
}

pub fn find(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    search_path()
        .into_iter()
        // An empty or relative PATH entry would run programs from the project.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

/// A command that never opens a console window and can find sibling tools.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    if let Ok(path) = std::env::join_paths(search_path()) {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Removes the `\\?\` prefix Windows adds to canonical paths; TeX and git
/// do not understand it.
pub fn plain_path(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

pub fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map(plain_path).unwrap_or_else(|_| path.to_path_buf())
}
