//! Turns a TeX log into a list of problems with a file and a line.

use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    /// Overfull and underfull boxes.
    Layout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    pub message: String,
    /// As TeX printed it: absolute, or relative to the main file's folder.
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
}

static FILE_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^((?:[A-Za-z]:)?[^:()]+\.\w+):(\d+): (.*)$").unwrap());
static WARNING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:LaTeX|Package|Class|Module)(?: ([\w@.-]+))?(?: \w+)? Warning: (.*)$").unwrap());
static INPUT_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" on input line (\d+)\.?").unwrap());
static BOX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^((?:Over|Under)full \\[hv]box \([^)]*\)).*?(?:at lines? (\d+))?(?:--\d+)?$").unwrap());
static CONTINUED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\([\w@.-]+\)\s{2,}(.*)$").unwrap());

/// Old engines break log lines at 79 characters. Joins them again.
fn unwrap_lines(log: &str) -> Vec<String> {
    let wraps = log.lines().next().is_some_and(|line| line.contains("MiKTeX"));
    let mut lines: Vec<String> = Vec::new();
    let mut joining = false;
    for line in log.lines() {
        match lines.last_mut() {
            Some(last) if joining => last.push_str(line),
            _ => lines.push(line.to_string()),
        }
        joining = wraps && line.chars().count() == 79;
    }
    lines
}

/// Tracks which file TeX is reading from the `(file … )` marks in the log.
#[derive(Default)]
struct FileStack(Vec<Option<PathBuf>>);

impl FileStack {
    fn feed(&mut self, line: &str) {
        let mut rest = line;
        while let Some(at) = rest.find(['(', ')']) {
            let open = rest.as_bytes()[at] == b'(';
            rest = &rest[at + 1..];
            if open {
                let end = rest.find(['(', ')', '{', '}', '[', '<', '"']).unwrap_or(rest.len());
                let name = rest[..end].trim();
                let is_file = name.rsplit_once('.').is_some_and(|(stem, extension)| {
                    !stem.is_empty()
                        && (1..=8).contains(&extension.len())
                        && extension.chars().all(|c| c.is_ascii_alphanumeric())
                        && (name.contains(['/', '\\']) || !name.contains(' '))
                });
                self.0.push(is_file.then(|| PathBuf::from(name)));
            } else {
                self.0.pop();
            }
        }
    }

    fn current(&self) -> Option<PathBuf> {
        self.0.iter().rev().flatten().next().cloned()
    }
}

pub fn parse(log: &str) -> Vec<Problem> {
    let lines = unwrap_lines(log);
    let mut problems: Vec<Problem> = Vec::new();
    let mut files = FileStack::default();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].as_str();
        index += 1;

        let located = FILE_LINE.captures(line);
        if let Some(message) = located.as_ref().map(|f| f[3].to_string()).or_else(|| line.strip_prefix("! ").map(String::from)) {
            let mut problem = Problem {
                severity: Severity::Error,
                message,
                file: located.as_ref().map(|f| PathBuf::from(&f[1])).or_else(|| files.current()),
                line: located.as_ref().and_then(|f| f[2].parse().ok()),
            };
            // TeX ends the line after the message with the unknown command. Inside a
            // macro that is not the `l.12` line, which only says how far TeX had read.
            if problem.message.starts_with("Undefined control sequence")
                && let Some(top) = lines.get(index)
                && let Some(at) = top.rfind('\\')
            {
                problem.message = format!("Undefined command {}", top[at..].trim());
            }
            for next in lines[index..].iter().take(12) {
                let Some(source) = next.strip_prefix("l.") else { continue };
                let digits = source.find(|c: char| !c.is_ascii_digit()).unwrap_or(source.len());
                problem.line = problem.line.or(source[..digits].parse().ok());
                break;
            }
            let aftermath = problem.message.starts_with(" ==>") || problem.message.starts_with("==>");
            if !aftermath && !problems.contains(&problem) {
                problems.push(problem);
            }
            continue;
        }

        if let Some(found) = WARNING.captures(line) {
            let mut message = found[2].to_string();
            while let Some(more) = lines.get(index).and_then(|next| CONTINUED.captures(next)) {
                message.push(' ');
                message.push_str(more[1].trim());
                index += 1;
            }
            // Core LaTeX warnings wrap without the `(package)` mark.
            if found.get(1).is_none() && !message.ends_with('.') {
                while let Some(next) = lines.get(index).filter(|next| !next.trim().is_empty()) {
                    message.push(' ');
                    message.push_str(next.trim());
                    index += 1;
                    if message.ends_with('.') {
                        break;
                    }
                }
            }
            let at = INPUT_LINE.captures(&message).and_then(|line| line[1].parse().ok());
            let mut text = INPUT_LINE.replace(&message, "").trim().to_string();
            if let Some(package) = found.get(1) {
                text = format!("{}: {text}", package.as_str());
            }
            let problem = Problem { severity: Severity::Warning, message: text, file: files.current(), line: at };
            // We turn shell escape off ourselves, so this one tells nobody anything.
            let expected = problem.message == "epstopdf: Shell escape feature is not enabled.";
            if !expected && !problems.contains(&problem) {
                problems.push(problem);
            }
            continue;
        }

        if let Some(found) = BOX.captures(line) {
            problems.push(Problem {
                severity: Severity::Layout,
                message: found[1].to_string(),
                file: files.current(),
                line: found.get(2).and_then(|line| line.as_str().parse().ok()),
            });
            // The next line quotes document text, whose brackets mean nothing.
            index += 1;
            continue;
        }

        files.feed(line);
    }
    problems.sort_by_key(|problem| problem.severity);
    problems
}

/// What to do about an error, for the few that puzzle people most.
pub fn hint(message: &str) -> Option<&'static str> {
    if message.contains(".sty' not found") || message.contains(".cls' not found") {
        Some("The package is not installed. Add it with your TeX package manager.")
    } else if message.contains("Missing $ inserted") {
        Some("A math symbol such as _ or ^ is used outside $…$.")
    } else if message.contains("Runaway argument") || message.contains("File ended while scanning") {
        Some("A closing brace } is missing.")
    } else if message.contains("\\begin{") && message.contains("ended by") {
        Some("An environment is closed with the wrong \\end.")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "This is pdfTeX, Version 3.14 (TeX Live 2026)
(./main.tex (/usr/share/tex/article.cls
Document Class: article 2026/01/01 Standard (LaTeX) class
) (./main.aux) (./ch/one.tex
./ch/one.tex:12: Undefined control sequence.
l.12 Some \\badcommand
                      {x}
Overfull \\hbox (12.5pt too wide) in paragraph at lines 20--22
[]\\OT1/cmr/m/n/10 text with ( an open bracket
LaTeX Warning: Reference `fig:x' on page 1 undefined on input line 30.

) 
Package hyperref Warning: Token not allowed in a PDF string (Unicode):
(hyperref)                removing `math shift' on input line 7.

LaTeX Warning: There were undefined references.
";

    #[test]
    fn reads_errors_warnings_and_boxes() {
        let problems = parse(LOG);
        let brief: Vec<_> = problems
            .iter()
            .map(|p| (p.severity, p.message.as_str(), p.file.as_ref().unwrap().to_str().unwrap(), p.line))
            .collect();
        assert_eq!(
            brief,
            [
                (Severity::Error, "Undefined command \\badcommand", "./ch/one.tex", Some(12)),
                (Severity::Warning, "Reference `fig:x' on page 1 undefined", "./ch/one.tex", Some(30)),
                (Severity::Warning, "hyperref: Token not allowed in a PDF string (Unicode): removing `math shift'", "./main.tex", Some(7)),
                (Severity::Warning, "There were undefined references.", "./main.tex", None),
                (Severity::Layout, "Overfull \\hbox (12.5pt too wide)", "./ch/one.tex", Some(20)),
            ]
        );
    }

    #[test]
    fn names_the_unknown_command_inside_a_table() {
        let log = "(./main.tex\n./main.tex:32: Undefined control sequence.\n<recently read> \\oops \n\nl.32   \\end{tabularx}\n";
        assert_eq!(parse(log)[0].message, "Undefined command \\oops");
        assert_eq!(parse(log)[0].line, Some(32));
    }

    #[test]
    fn reads_windows_paths_and_wrapped_lines() {
        let long = "C:/Users/me/doc/main.tex:3: LaTeX Error: File `missing-package.sty' not found, sorry";
        let (a, b) = long.split_at(79);
        let problems = parse(&format!("This is pdfTeX (MiKTeX 26)\n{a}\n{b}\n"));
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].line, Some(3));
        assert_eq!(problems[0].file, Some("C:/Users/me/doc/main.tex".into()));
        assert!(problems[0].message.ends_with("sorry"));
        assert!(hint("LaTeX Error: File `x.sty' not found.").is_some());
    }
}
