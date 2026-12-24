//! Reads a folder of LaTeX files: outline, labels, citation keys, main files.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

const MAX_FILES: usize = 5_000;
const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    pub file: PathBuf,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    pub key: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    /// 0 is a part, 1 a chapter, 2 a section, and so on.
    pub level: usize,
    pub title: String,
    pub file: PathBuf,
    /// Counted from 1.
    pub line: usize,
}

/// Everything the editor knows about a project. Paths are relative to the root.
#[derive(Clone, Debug, Default)]
pub struct Index {
    pub files: Vec<PathBuf>,
    pub mains: Vec<PathBuf>,
    pub labels: Vec<Label>,
    pub citations: Vec<Citation>,
    pub commands: BTreeSet<String>,
    pub environments: BTreeSet<String>,
}

macro_rules! re {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

re!(LABEL, r"\\label\{([^}]+)\}|label=\{?([A-Za-z][\w:.-]*)");
re!(NEW_COMMAND, r"\\(?:re)?(?:newcommand|providecommand|DeclareMathOperator|NewDocumentCommand)\*?\s*\{?\\([A-Za-z]+)");
re!(NEW_ENVIRONMENT, r"\\(?:newenvironment|newtheorem|NewDocumentEnvironment|newtcolorbox|newtcbtheorem|lstnewenvironment)\*?\s*(?:\[[^\]]*\])?\s*\{([A-Za-z*]+)\}");
re!(BIB_ENTRY, r"(?m)^\s*@(\w+)\s*[{(]\s*([^,\s]+)\s*,");
re!(BIB_TITLE, r"(?i)\btitle\s*=\s*[{\x22]+([^\n]*)");
re!(INPUT, r"\\(?:input|include|subfile)\s*\{([^}]+)\}");
re!(HEADING, r"\\(part|chapter|section|subsection|subsubsection|paragraph)\*?\s*(?:\[[^\]]*\])?\s*\{");
re!(DOCUMENT_CLASS, r"\\documentclass\s*(\[[^\]]*\])?\s*\{([^}]*)\}");

/// The line without its comment. `\%` is a percent sign, not a comment.
pub fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'%' => return &line[..index],
            _ => index += 1,
        }
    }
    line
}

/// The text with comments blanked, so offsets still match the original.
fn blank_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let kept = strip_comment(line);
        out.push_str(kept);
        out.extend(line[kept.len()..].bytes().map(|byte| if byte == b'\n' { '\n' } else { ' ' }));
    }
    out
}

fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset].iter().filter(|byte| **byte == b'\n').count() + 1
}

/// Reads a text file, or `None` when it is missing, too large or not UTF-8.
pub fn read_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= MAX_TEXT_BYTES).then(|| std::fs::read_to_string(path).ok())?
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if files.len() >= MAX_FILES {
            return;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        // `file_type` does not follow links, so a link loop cannot trap us.
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() {
            walk(root, &path, files);
        } else if path.is_file()
            && let Ok(relative) = path.strip_prefix(root)
        {
            files.push(relative.to_path_buf());
        }
    }
}

pub fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| wanted.iter().any(|item| extension.eq_ignore_ascii_case(item)))
}

impl Index {
    pub fn scan(root: &Path) -> Self {
        let mut index = Self::default();
        walk(root, root, &mut index.files);
        index.files.sort();

        let mut citations = BTreeMap::new();
        for file in &index.files {
            if has_extension(file, &["bib"]) {
                let Some(text) = read_text(&root.join(file)) else { continue };
                for citation in parse_bib(&text) {
                    citations.entry(citation.key.clone()).or_insert(citation);
                }
            } else if has_extension(file, &["tex", "sty", "cls", "ltx"]) {
                let Some(text) = read_text(&root.join(file)) else { continue };
                let text = blank_comments(&text);
                for found in LABEL.captures_iter(&text) {
                    let Some(name) = found.get(1).or(found.get(2)) else { continue };
                    // `\label{#1}` inside a macro is not a real label.
                    if !name.as_str().contains('#') {
                        index.labels.push(Label {
                            name: name.as_str().to_string(),
                            file: file.clone(),
                            line: line_of(&text, name.start()),
                        });
                    }
                }
                index.commands.extend(NEW_COMMAND.captures_iter(&text).map(|c| c[1].to_string()));
                index
                    .environments
                    .extend(NEW_ENVIRONMENT.captures_iter(&text).map(|c| c[1].to_string()));
                if DOCUMENT_CLASS.is_match(&text) && text.contains("\\begin{document}") {
                    index.mains.push(file.clone());
                }
            }
        }
        index.citations = citations.into_values().collect();
        index.mains.sort_by_key(|main| {
            let stem = main.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            (main.components().count(), !stem.starts_with("main"), stem.len(), main.clone())
        });
        index
    }
}

pub fn parse_bib(text: &str) -> Vec<Citation> {
    let starts: Vec<_> = BIB_ENTRY.captures_iter(text).collect();
    let mut entries = Vec::new();
    for (position, entry) in starts.iter().enumerate() {
        let kind = entry[1].to_lowercase();
        if matches!(kind.as_str(), "string" | "comment" | "preamble") {
            continue;
        }
        let from = entry.get(0).unwrap().end();
        let to = starts.get(position + 1).map_or(text.len(), |next| next.get(0).unwrap().start());
        let title = BIB_TITLE
            .captures(&text[from..to])
            .map(|found| found[1].trim_end_matches([',', '}', '"', ' ', '\r']).replace(['{', '}'], ""))
            .unwrap_or_default();
        entries.push(Citation { key: entry[2].to_string(), title });
    }
    entries
}

/// The text inside a brace group that starts just before `from`.
fn braced(text: &str, from: usize) -> Option<&str> {
    let mut depth = 1;
    let mut escaped = false;
    for (offset, character) in text[from..].char_indices() {
        match character {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[from..from + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Finds the file an `\input{name}` means, as TeX does: from the main folder.
fn resolve_input(root: &Path, main_dir: &Path, current_dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.trim().trim_matches('"');
    for base in [main_dir, current_dir] {
        for candidate in [format!("{name}.tex"), name.to_string()] {
            let path = base.join(candidate);
            if root.join(&path).is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// Visits the main file and everything it inputs, in reading order.
fn visit(
    root: &Path,
    main_dir: &Path,
    file: &Path,
    seen: &mut HashSet<PathBuf>,
    found: &mut dyn FnMut(&Path, &str, std::ops::Range<usize>),
) {
    if !seen.insert(file.to_path_buf()) {
        return;
    }
    let Some(text) = read_text(&root.join(file)) else { return };
    let text = blank_comments(&text);
    let current_dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut cursor = 0;
    for input in INPUT.captures_iter(&text) {
        let whole = input.get(0).unwrap();
        if let Some(next) = resolve_input(root, main_dir, &current_dir, &input[1]) {
            found(file, &text, cursor..whole.start());
            visit(root, main_dir, &next, seen, found);
            cursor = whole.end();
        }
    }
    found(file, &text, cursor..text.len());
}

pub fn outline(root: &Path, main: &Path) -> Vec<Heading> {
    let mut headings = Vec::new();
    let main_dir = main.parent().unwrap_or(Path::new(""));
    visit(root, main_dir, main, &mut HashSet::new(), &mut |file, text, range| {
        for heading in HEADING.captures_iter(&text[range.clone()]) {
            let whole = heading.get(0).unwrap();
            let Some(title) = braced(text, range.start + whole.end()) else { continue };
            if title.contains('#') {
                continue;
            }
            let level = match &heading[1] {
                "part" => 0,
                "chapter" => 1,
                "section" => 2,
                "subsection" => 3,
                "subsubsection" => 4,
                _ => 5,
            };
            headings.push(Heading {
                level,
                title: plain_title(title),
                file: file.to_path_buf(),
                line: line_of(text, range.start + whole.start()),
            });
        }
    });
    headings
}

/// All text of the document with comments removed, inputs included, plus the
/// project's own packages. Used to pick the TeX engine.
pub fn document_text(root: &Path, main: &Path) -> String {
    let mut all = String::new();
    let main_dir = main.parent().unwrap_or(Path::new(""));
    visit(root, main_dir, main, &mut HashSet::new(), &mut |_, text, range| {
        all.push_str(&text[range]);
    });
    all
}

fn plain_title(title: &str) -> String {
    re!(COMMAND, r"\\[A-Za-z]+\*?\s*");
    let title = title.replace("\\&", "&").replace("\\%", "%").replace("\\_", "_").replace('~', " ");
    let title = COMMAND.replace_all(&title, "");
    title.replace(['{', '}'], "").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 1 or 2, or `None` when the file has no `\documentclass`.
pub fn columns(text: &str) -> Option<u8> {
    let blanked = blank_comments(text);
    let class = DOCUMENT_CLASS.captures(&blanked)?;
    let options = class.get(1).map_or("", |options| options.as_str());
    let has = |name: &str| options.trim_matches(['[', ']']).split(',').any(|o| o.trim() == name);
    Some(if has("twocolumn") || (two_by_default(&class[2]) && !has("onecolumn")) { 2 } else { 1 })
}

fn two_by_default(class: &str) -> bool {
    matches!(class.trim(), "IEEEtran" | "IEEEconf")
}

/// The text with its `\documentclass` options changed to one or two columns.
pub fn set_columns(text: &str, wanted: u8) -> Option<String> {
    let blanked = blank_comments(text);
    let class = DOCUMENT_CLASS.captures(&blanked)?;
    // Cut from the original, so a comment inside the options is not kept.
    let mut options: Vec<&str> = class
        .get(1)
        .map_or("", |options| options.as_str())
        .trim_matches(['[', ']'])
        .split(',')
        .map(str::trim)
        .filter(|option| !matches!(*option, "" | "onecolumn" | "twocolumn"))
        .collect();
    match (wanted, two_by_default(&class[2])) {
        (2, _) => options.push("twocolumn"),
        (_, true) => options.push("onecolumn"),
        _ => {}
    }
    let options = if options.is_empty() { String::new() } else { format!("[{}]", options.join(",")) };
    let whole = class.get(0).unwrap();
    Some(format!(
        "{}\\documentclass{options}{{{}}}{}",
        &text[..whole.start()],
        &class[2],
        &text[whole.end()..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn comments_keep_escaped_percent() {
        assert_eq!(strip_comment(r"50\% done % note"), r"50\% done ");
        assert_eq!(strip_comment(r"a \\% note"), r"a \\");
        assert_eq!(blank_comments("a%é\nb").len(), "a%é\nb".len());
    }

    #[test]
    fn scans_a_project() {
        let dir = project(&[
            ("main.tex", "\\documentclass{report}\n\\input{preamble}\n\\begin{document}\n\\input{ch/one}\n\\end{document}"),
            ("main-twocolumn.tex", "\\documentclass[twocolumn]{report}\\begin{document}\\end{document}"),
            ("preamble.tex", "\\newcommand{\\term}[1]{#1}\n\\newenvironment{note}{}{}\n% \\newcommand{\\gone}{}"),
            ("ch/one.tex", "% \\chapter{No}\n\\chapter{One \\emph{big} \\& small}\\label{ch:one}\n\\section*[s]{Inner}\n"),
            ("refs.bib", "@string{x = 1}\n@article{ada1843,\n  title = {Notes on the {Engine}},\n}\n"),
            (".git/hidden.tex", "\\label{hidden}"),
        ]);
        let index = Index::scan(dir.path());
        assert_eq!(index.mains, [PathBuf::from("main.tex"), PathBuf::from("main-twocolumn.tex")]);
        assert_eq!(index.labels.len(), 1);
        assert_eq!((index.labels[0].name.as_str(), index.labels[0].line), ("ch:one", 2));
        assert_eq!(index.citations, [Citation { key: "ada1843".into(), title: "Notes on the Engine".into() }]);
        assert!(index.commands.contains("term") && !index.commands.contains("gone"));
        assert!(index.environments.contains("note"));

        let outline = outline(dir.path(), Path::new("main.tex"));
        let titles: Vec<_> = outline.iter().map(|h| (h.level, h.title.as_str(), h.line)).collect();
        assert_eq!(titles, [(1, "One big & small", 2), (2, "Inner", 3)]);
    }

    #[test]
    fn inputs_in_a_loop_end() {
        let dir = project(&[("main.tex", "\\section{A}\\input{b}"), ("b.tex", "\\section{B}\\input{main}")]);
        assert_eq!(outline(dir.path(), Path::new("main.tex")).len(), 2);
    }

    #[test]
    fn switches_columns() {
        let one = "% \\documentclass{x}\n\\documentclass[11pt,a4paper]{article}\nText";
        assert_eq!(columns(one), Some(1));
        let two = set_columns(one, 2).unwrap();
        assert_eq!(two, "% \\documentclass{x}\n\\documentclass[11pt,a4paper,twocolumn]{article}\nText");
        assert_eq!(columns(&two), Some(2));
        assert_eq!(set_columns(&two, 1).unwrap(), one);
        assert_eq!(set_columns("\\documentclass{report}", 2).unwrap(), "\\documentclass[twocolumn]{report}");
        assert_eq!(columns("\\documentclass[journal]{IEEEtran}"), Some(2));
        let ieee = set_columns("\\documentclass[journal,twocolumn]{IEEEtran}", 1).unwrap();
        assert_eq!(ieee, "\\documentclass[journal,onecolumn]{IEEEtran}");
        assert_eq!(columns(&ieee), Some(1));
        assert_eq!(columns("plain"), None);
    }
}
