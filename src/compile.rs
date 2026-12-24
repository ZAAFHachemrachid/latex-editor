//! Runs TeX, the bibliography tool and makeindex until the PDF is settled.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use regex::Regex;

use crate::project;
use crate::texlog::{self, Problem, Severity};
use crate::tools;

const MAX_PASSES: usize = 6;
/// Files TeX writes on one pass and reads on the next.
const CARRIED: &[&str] = &["aux", "toc", "lof", "lot", "lol", "loa", "out", "bbl", "ind", "bcf", "idx"];
/// What the last program printed.
const OUTPUT: &str = "last-output.txt";
const UNPACK_TRIES: usize = 15;
const FAILED_MARK: &str = ".last-build-failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    PdfLatex,
    XeLatex,
    LuaLatex,
    Tectonic,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::PdfLatex => "pdflatex",
            Self::XeLatex => "xelatex",
            Self::LuaLatex => "lualatex",
            Self::Tectonic => "tectonic",
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub engine: Engine,
    pub passes: usize,
    pub pdf: Option<PathBuf>,
    pub synctex: Option<PathBuf>,
    pub problems: Vec<Problem>,
    pub time: Duration,
}

impl Outcome {
    pub fn count(&self, severity: Severity) -> usize {
        self.problems.iter().filter(|problem| problem.severity == severity).count()
    }
}

/// Where build files for one main file live. Outside the project on purpose.
pub fn output_dir(root: &Path, main: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    main.hash(&mut hasher);
    let stem = main.file_stem().unwrap_or_default().to_string_lossy();
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("latex-editor")
        .join(format!("{stem}-{:016x}", hasher.finish()))
}

/// The engine a document asks for, before checking what is installed.
pub fn wanted_engine(main_text: &str, document: &str) -> Engine {
    static MAGIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?mi)^\s*%\s*!\s*TEX\s+(?:TS-)?program\s*=\s*(\w+)").unwrap());
    static PACKAGES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\\usepackage\s*(?:\[[^\]]*\])?\s*\{([^}]*)\}").unwrap());
    if let Some(magic) = MAGIC.captures(main_text) {
        match magic[1].to_lowercase().as_str() {
            "xelatex" | "xetex" => return Engine::XeLatex,
            "lualatex" | "luatex" => return Engine::LuaLatex,
            "pdflatex" | "pdftex" => return Engine::PdfLatex,
            "tectonic" => return Engine::Tectonic,
            _ => {}
        }
    }
    let uses = |wanted: &[&str]| {
        PACKAGES
            .captures_iter(document)
            .any(|found| found[1].split(',').any(|name| wanted.contains(&name.trim())))
    };
    // A document that loads both picks its fonts by engine; pdfLaTeX is fine.
    if uses(&["fontspec", "polyglossia", "unicode-math"]) && !uses(&["inputenc"]) {
        Engine::XeLatex
    } else {
        Engine::PdfLatex
    }
}

pub const NO_TEX: &str = if cfg!(windows) {
    "LaTeX is not installed. In a terminal, run: winget install MiKTeX.MiKTeX"
} else {
    "LaTeX is not installed. Install TeX Live with your package manager (Arch: texlive-meta, Debian: texlive-full)."
};

struct Job<'a> {
    main: &'a Path,
    dir: &'a Path,
    name: String,
    out: &'a Path,
    cancel: &'a AtomicBool,
}

/// `main` is relative to `root`. `progress` receives short status texts.
pub fn compile(
    root: &Path,
    main: &Path,
    out: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(&str),
) -> Result<Outcome> {
    let started = Instant::now();
    let main_path = root.join(main);
    let main_text = project::read_text(&main_path)
        .with_context(|| format!("Cannot read {}", main.display()))?;
    let mut engine = wanted_engine(&main_text, &project::document_text(root, main));
    let mut program = tools::find(engine.name());
    if program.is_none() {
        engine = Engine::Tectonic;
        program = tools::find(engine.name());
    }
    let Some(program) = program else { bail!(NO_TEX) };

    std::fs::create_dir_all(out)?;
    mirror_folders(root, main, out)?;
    let job = Job {
        main: &main_path,
        dir: main_path.parent().unwrap_or(root),
        name: main.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        out,
        cancel,
    };
    let mark = out.join(FAILED_MARK);
    if mark.exists() {
        // A failed run can leave a broken .aux that would fail every run after it.
        remove_carried(out);
        let _ = std::fs::remove_file(&mark);
    }

    let mut passes = 0;
    let mut problems = Vec::new();
    loop {
        passes += 1;
        progress(&format!("{} · pass {passes}", engine.name()));
        let before = fingerprint(out);
        let ran_well = job.run(job.tex(engine, &program))?;
        problems = job.read_log(problems);
        if engine == Engine::Tectonic || !job.file("log").exists() {
            if !ran_well && !problems.iter().any(|p| p.severity == Severity::Error) {
                problems.insert(0, error(format!("{} stopped without a log", engine.name())));
            }
            break;
        }
        let helper_problems = job.bibliography_and_index(progress)?;
        let helpers_failed = !helper_problems.is_empty();
        problems.extend(helper_problems);
        if helpers_failed || passes >= MAX_PASSES || fingerprint(out) == before {
            break;
        }
        // With errors, one more pass is enough to show references.
        if passes >= 2 && problems.iter().any(|p| p.severity == Severity::Error) {
            break;
        }
    }
    if problems.iter().any(|problem| problem.severity == Severity::Error) {
        let _ = std::fs::write(&mark, "");
    }
    // Paths in the log are relative to the main file's folder.
    for problem in &mut problems {
        if let Some(file) = &mut problem.file {
            *file = tools::canonical(&job.dir.join(&*file));
        }
    }
    problems.sort_by_key(|problem| problem.severity);
    let fresh = |extension: &str| Some(job.file(extension)).filter(|path| path.is_file());
    Ok(Outcome {
        engine,
        passes,
        pdf: fresh("pdf"),
        synctex: fresh("synctex.gz"),
        problems,
        time: started.elapsed(),
    })
}

fn error(message: String) -> Problem {
    Problem { severity: Severity::Error, message, file: None, line: None }
}

impl Job<'_> {
    fn file(&self, extension: &str) -> PathBuf {
        self.out.join(format!("{}.{extension}", self.name))
    }

    fn tex(&self, engine: Engine, program: &Path) -> std::process::Command {
        let mut command = tools::command(program);
        let file_name = self.main.file_name().unwrap_or_default();
        if engine == Engine::Tectonic {
            command
                .args(["-X", "compile", "--untrusted", "--synctex", "--keep-logs"])
                .arg("--outdir")
                .arg(self.out)
                .arg(file_name);
        } else {
            let mut output = std::ffi::OsString::from("-output-directory=");
            output.push(self.out);
            command
                .args(["-interaction=nonstopmode", "-file-line-error", "-synctex=1", "-no-shell-escape"])
                .arg(output)
                .arg(file_name)
                // Keeps long log lines whole, so file names can be read back.
                .env("max_print_line", "10000");
        }
        command.current_dir(self.dir);
        command
    }

    /// Runs a program to its end, or kills it when the build is cancelled.
    fn run(&self, mut command: std::process::Command) -> Result<bool> {
        // A file, not a pipe: nobody has to read it while the program runs.
        let output = std::fs::File::create(self.out.join(OUTPUT))?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()
            .with_context(|| format!("Cannot start {}", command.get_program().to_string_lossy()))?;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success());
            }
            if self.cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                // The files of a killed pass may be cut short.
                let _ = std::fs::write(self.out.join(FAILED_MARK), "");
                bail!("Stopped");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn last_output(&self) -> String {
        let output = std::fs::read(self.out.join(OUTPUT)).unwrap_or_default();
        String::from_utf8_lossy(&output).into_owned()
    }

    fn read_log(&self, previous: Vec<Problem>) -> Vec<Problem> {
        match std::fs::read(self.file("log")) {
            Ok(bytes) => texlog::parse(&String::from_utf8_lossy(&bytes)),
            Err(_) => previous,
        }
    }

    /// Runs biber or bibtex and makeindex, only when their input changed.
    fn bibliography_and_index(&self, progress: &dyn Fn(&str)) -> Result<Vec<Problem>> {
        let mut problems = Vec::new();
        let control = self.file("bcf");
        if control.is_file() {
            if self.changed("biber", &[control], "bbl") {
                progress("biber");
                let biber = tools::find("biber").context("biber is not installed")?;
                let run_biber = || {
                    let mut command = tools::command(&biber);
                    command
                        .arg("--input-directory")
                        .arg(self.out)
                        .arg("--output-directory")
                        .arg(self.out)
                        .arg(&self.name)
                        .current_dir(self.dir);
                    self.run(command)
                };
                let mut ran_well = run_biber()?;
                // On Windows, biber unpacks itself into the temp folder the first time.
                // A second biber fails until the first one is done.
                for _ in 0..UNPACK_TRIES {
                    if ran_well || !still_unpacking(&self.last_output()) {
                        break;
                    }
                    progress("biber is unpacking");
                    std::thread::sleep(Duration::from_secs(2));
                    ran_well = run_biber()?;
                }
                self.helper_result(ran_well, "biber", "ERROR - ", &mut problems);
            }
        } else if let Some(citations) = self.bibtex_input() {
            let stamp = self.out.join("bibtex-input");
            std::fs::write(&stamp, citations)?;
            if self.changed("bibtex", &[stamp], "bbl") {
                progress("bibtex");
                let mut command = tools::command(tools::find("bibtex").context("bibtex is not installed")?);
                command.arg(&self.name).current_dir(self.out);
                for variable in ["BIBINPUTS", "BSTINPUTS"] {
                    let separator = if cfg!(windows) { ";" } else { ":" };
                    let mut value = self.dir.as_os_str().to_owned();
                    value.push(separator);
                    value.push(std::env::var_os(variable).unwrap_or_default());
                    command.env(variable, value);
                }
                let ran_well = self.run(command)?;
                self.helper_result(ran_well, "bibtex", "error message", &mut problems);
            }
        }
        let entries = self.file("idx");
        if entries.is_file()
            && self.changed("makeindex", &[entries], "ind")
            && let Some(makeindex) = tools::find("makeindex")
        {
            progress("makeindex");
            let mut command = tools::command(makeindex);
            command.arg(format!("{}.idx", self.name)).current_dir(self.out);
            self.run(command)?;
        }
        Ok(problems)
    }

    fn helper_result(&self, ran_well: bool, tool: &str, mark: &str, problems: &mut Vec<Problem>) {
        if ran_well {
            return;
        }
        // The next build must try again even if nothing changed.
        let _ = std::fs::remove_file(self.out.join(format!("{tool}.stamp")));
        let log = std::fs::read(self.file("blg")).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        let before = problems.len();
        problems.extend(log.lines().filter(|line| line.contains(mark)).map(|line| {
            let message = line.split_once(mark).filter(|_| tool == "biber").map_or(line, |found| found.1);
            error(format!("{tool}: {message}"))
        }));
        if problems.len() == before {
            // It stopped before it could write its own log, so show its last words.
            let output = self.last_output();
            let last = output.lines().rev().map(str::trim).find(|line| !line.is_empty());
            problems.push(error(match last {
                Some(line) => format!("{tool} failed: {line}"),
                None => format!("{tool} failed without a message"),
            }));
        }
    }

    /// The citation lines of every .aux, or `None` without a BibTeX database.
    fn bibtex_input(&self) -> Option<String> {
        let mut lines = String::new();
        for path in files_with(self.out, &["aux"]) {
            let bytes = std::fs::read(path).unwrap_or_default();
            for line in String::from_utf8_lossy(&bytes).lines() {
                if ["\\citation", "\\bibdata", "\\bibstyle"].iter().any(|start| line.starts_with(start)) {
                    lines.push_str(line);
                    lines.push('\n');
                }
            }
        }
        (lines.contains("\\bibdata") && lines.contains("\\bibstyle")).then_some(lines)
    }

    /// True when the tool's input, or any .bib or .bst file, is new since it last ran.
    fn changed(&self, tool: &str, inputs: &[PathBuf], result: &str) -> bool {
        let mut hasher = DefaultHasher::new();
        for input in inputs {
            std::fs::read(input).unwrap_or_default().hash(&mut hasher);
        }
        if tool != "makeindex" {
            for file in files_with(self.dir, &["bib", "bst"]) {
                std::fs::read(&file).unwrap_or_default().hash(&mut hasher);
            }
        }
        let now = hasher.finish().to_string();
        let stamp = self.out.join(format!("{tool}.stamp"));
        let same = std::fs::read_to_string(&stamp).is_ok_and(|before| before == now);
        let _ = std::fs::write(stamp, now);
        !same || !self.file(result).is_file()
    }
}

/// `\include{chapters/one}` writes chapters/one.aux, so the folder must exist.
fn mirror_folders(root: &Path, main: &Path, out: &Path) -> Result<()> {
    let main_dir = main.parent().unwrap_or(Path::new(""));
    let index = project::Index::scan(root);
    for file in index.files.iter().filter(|file| project::has_extension(file, &["tex"])) {
        if let Some(folder) = file.strip_prefix(main_dir).ok().and_then(Path::parent) {
            std::fs::create_dir_all(out.join(folder))?;
        }
    }
    Ok(())
}

fn files_with(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![(dir.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if !hidden && depth < 6 {
                    folders.push((path, depth + 1));
                }
            } else if project::has_extension(&path, extensions) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn fingerprint(out: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    for file in files_with(out, CARRIED) {
        file.hash(&mut hasher);
        std::fs::read(&file).unwrap_or_default().hash(&mut hasher);
    }
    hasher.finish()
}

fn remove_carried(out: &Path) {
    for file in files_with(out, CARRIED) {
        let _ = std::fs::remove_file(file);
    }
}

/// True for the error of a program packed with Perl's PAR while its files are locked.
fn still_unpacking(output: &str) -> bool {
    output.contains("par-") && output.contains("cache-") && output.contains("Permission denied")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_biber_that_is_still_unpacking() {
        let locked = r#"Can't read "C:\Temp\par-7275\cache-8c8f/abeb.pm": Permission denied at -e line 146."#;
        assert!(still_unpacking(locked));
        assert!(!still_unpacking("ERROR - Cannot find 'references.bib'!"));
    }

    #[test]
    fn picks_the_engine() {
        let text = "\\usepackage[a]{fontspec}";
        assert_eq!(wanted_engine(text, text), Engine::XeLatex);
        assert_eq!(wanted_engine("", "\\usepackage{inputenc}\\usepackage{fontspec}"), Engine::PdfLatex);
        assert_eq!(wanted_engine("% !TEX program = lualatex", ""), Engine::LuaLatex);
        assert_eq!(wanted_engine("%!TeX TS-program = pdflatex", text), Engine::PdfLatex);
        assert_eq!(wanted_engine("", ""), Engine::PdfLatex);
    }
}
