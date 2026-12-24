//! Suggestions while typing: commands, environments, labels, citations, files.

use std::cell::RefCell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use gpui_kit::component::input::{CompletionProvider, Rope, RopeExt};
use gpui_kit::{App, Task, Window};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, InsertTextFormat, TextEdit,
};
use regex::Regex;

use crate::project::{Index, has_extension};

const MAX_ITEMS: usize = 50;

/// Name, then how many `{}` arguments it takes.
const COMMANDS: &[(&str, usize)] = &[
    ("documentclass", 1), ("usepackage", 1), ("begin", 1), ("end", 1), ("input", 1), ("include", 1),
    ("part", 1), ("chapter", 1), ("section", 1), ("subsection", 1), ("subsubsection", 1), ("paragraph", 1),
    ("title", 1), ("author", 1), ("date", 1), ("maketitle", 0), ("tableofcontents", 0), ("listoffigures", 0),
    ("listoftables", 0), ("appendix", 0), ("label", 1), ("ref", 1), ("cref", 1), ("Cref", 1), ("eqref", 1),
    ("pageref", 1), ("autoref", 1), ("cite", 1), ("parencite", 1), ("textcite", 1), ("autocite", 1), ("footcite", 1),
    ("printbibliography", 0), ("addbibresource", 1), ("bibliography", 1), ("bibliographystyle", 1), ("nocite", 1),
    ("textbf", 1), ("textit", 1), ("texttt", 1), ("textsc", 1), ("textsf", 1), ("underline", 1), ("emph", 1),
    ("textcolor", 2), ("color", 1), ("definecolor", 3), ("colorbox", 2), ("url", 1), ("href", 2), ("footnote", 1),
    ("includegraphics", 1), ("caption", 1), ("captionof", 2), ("centering", 0), ("raggedright", 0), ("rotatebox", 2),
    ("item", 0), ("toprule", 0), ("midrule", 0), ("bottomrule", 0), ("cmidrule", 1), ("addlinespace", 0), ("hline", 0),
    ("multicolumn", 3), ("multirow", 3), ("rowcolor", 1), ("endhead", 0), ("endfirsthead", 0), ("endfoot", 0),
    ("newcommand", 2), ("renewcommand", 2), ("newenvironment", 3), ("newtheorem", 2), ("DeclareMathOperator", 2),
    ("setlength", 2), ("addtolength", 2), ("vspace", 1), ("hspace", 1), ("hfill", 0), ("vfill", 0), ("noindent", 0),
    ("smallskip", 0), ("medskip", 0), ("bigskip", 0), ("newpage", 0), ("clearpage", 0), ("pagebreak", 0), ("linebreak", 0),
    ("columnbreak", 0), ("pagestyle", 1), ("thispagestyle", 1), ("pagenumbering", 1), ("markboth", 2),
    ("addcontentsline", 3), ("linewidth", 0), ("textwidth", 0), ("columnwidth", 0), ("textheight", 0), ("columnsep", 0),
    ("onecolumn", 0), ("twocolumn", 0), ("tiny", 0), ("scriptsize", 0), ("footnotesize", 0), ("small", 0), ("normalsize", 0),
    ("large", 0), ("Large", 0), ("huge", 0), ("bfseries", 0), ("itshape", 0), ("ttfamily", 0), ("sffamily", 0), ("today", 0),
    ("frac", 2), ("dfrac", 2), ("sqrt", 1), ("sum", 0), ("prod", 0), ("int", 0), ("lim", 0), ("infty", 0), ("partial", 0),
    ("nabla", 0), ("text", 1), ("mathrm", 1), ("mathbf", 1), ("mathcal", 1), ("mathbb", 1), ("mathit", 1), ("hat", 1),
    ("bar", 1), ("vec", 1), ("overline", 1), ("left", 0), ("right", 0), ("cdot", 0), ("cdots", 0), ("ldots", 0), ("times", 0),
    ("leq", 0), ("geq", 0), ("neq", 0), ("approx", 0), ("equiv", 0), ("pm", 0), ("in", 0), ("notin", 0), ("subset", 0),
    ("subseteq", 0), ("cup", 0), ("cap", 0), ("emptyset", 0), ("forall", 0), ("exists", 0), ("land", 0), ("lor", 0), ("neg", 0),
    ("to", 0), ("rightarrow", 0), ("leftarrow", 0), ("Rightarrow", 0), ("Leftrightarrow", 0), ("mapsto", 0), ("quad", 0),
    ("qquad", 0), ("alpha", 0), ("beta", 0), ("gamma", 0), ("Gamma", 0), ("delta", 0), ("Delta", 0), ("epsilon", 0),
    ("varepsilon", 0), ("zeta", 0), ("eta", 0), ("theta", 0), ("Theta", 0), ("kappa", 0), ("lambda", 0), ("Lambda", 0),
    ("mu", 0), ("nu", 0), ("xi", 0), ("pi", 0), ("Pi", 0), ("rho", 0), ("sigma", 0), ("Sigma", 0), ("tau", 0), ("phi", 0),
    ("varphi", 0), ("Phi", 0), ("chi", 0), ("psi", 0), ("Psi", 0), ("omega", 0), ("Omega", 0),
    ("draw", 0), ("node", 0), ("path", 0), ("fill", 0), ("foreach", 0), ("usetikzlibrary", 1), ("State", 0), ("If", 1),
    ("EndIf", 0), ("For", 1), ("EndFor", 0), ("While", 1), ("EndWhile", 0), ("Return", 0), ("Require", 0), ("Ensure", 0),
    ("lstset", 1), ("lstinline", 1), ("lstinputlisting", 1),
];

const ENVIRONMENTS: &[&str] = &[
    "document", "abstract", "figure", "figure*", "table", "table*", "tabular", "tabularx", "xltabular", "longtable",
    "itemize", "enumerate", "description", "equation", "equation*", "align", "align*", "gather", "multline", "cases",
    "matrix", "pmatrix", "bmatrix", "center", "flushleft", "flushright", "quote", "minipage", "multicols", "landscape",
    "tikzpicture", "scope", "axis", "lstlisting", "verbatim", "algorithm", "algorithmic", "theorem", "proof", "definition",
    "tcolorbox", "titlepage", "otherlanguage", "IEEEkeywords", "IEEEproof",
];

const PACKAGES: &[&str] = &[
    "algorithm", "algpseudocode", "amsfonts", "amsmath", "amssymb", "amsthm", "array", "babel", "biblatex", "bookmark",
    "booktabs", "caption", "cite", "cleveref", "colortbl", "csquotes", "emptypage", "enumitem", "fancyhdr", "float",
    "fontenc", "fontspec", "geometry", "graphicx", "hyperref", "inputenc", "listings", "lmodern", "longtable", "mathpazo",
    "microtype", "multicol", "multirow", "natbib", "parskip", "pdflscape", "pgfplots", "pifont", "setspace", "siunitx",
    "stfloats", "subcaption", "tabularx", "tcolorbox", "tikz", "titlesec", "titletoc", "tocloft", "url", "xcolor",
    "xltabular", "xspace", "xurl",
];

const CLASSES: &[&str] = &["article", "report", "book", "IEEEtran", "beamer", "letter", "standalone"];

macro_rules! re {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}
re!(ENVIRONMENT, r"\\(begin|end)\{([A-Za-z*]*)$");
re!(REFERENCE, r"\\[A-Za-z]*[rR]ef\*?\{(?:[^{}]*,)?\s*([^{},]*)$");
re!(CITATION, r"\\[A-Za-z]*[cC]ite[A-Za-z]*\*?(?:\[[^\]]*\])*\{(?:[^{}]*,)?\s*([^{},]*)$");
re!(INPUT, r"\\(?:input|include|subfile)\{([^{}]*)$");
re!(IMAGE, r"\\includegraphics\*?(?:\[[^\]]*\])?\{([^{}]*)$");
re!(PACKAGE, r"\\usepackage(?:\[[^\]]*\])?\{(?:[^{}]*,)?\s*([^{},]*)$");
re!(CLASS, r"\\documentclass(?:\[[^\]]*\])?\{([^{}]*)$");
re!(COMMAND, r"\\([A-Za-z]*)$");

#[derive(Debug, PartialEq)]
pub struct Suggestion {
    pub label: String,
    pub detail: String,
    /// LSP snippet text that replaces the typed part.
    pub insert: String,
}

/// What to offer after `before`, the current line up to the caret, and how
/// many bytes of it (and of the text `after` the caret) the choice replaces.
pub fn suggest(index: &Index, main_dir: &Path, before: &str, after: &str) -> (Vec<Suggestion>, usize, usize) {
    // A backslash that is itself escaped (`\\`) starts a line break, not a command.
    let trailing = before.len() - before.trim_end_matches('\\').len();
    if trailing > 0 && trailing % 2 == 0 {
        return (Vec::new(), 0, 0);
    }
    let closing = usize::from(after.starts_with('}'));
    // Taking over the closing brace leaves the caret after it.
    let plain = |label: &str, detail: &str| Suggestion {
        label: label.to_string(),
        detail: detail.to_string(),
        insert: escape(label) + if closing == 1 { "\\}" } else { "" },
    };
    let ranked = |typed: &str, items: Vec<Suggestion>| -> Vec<Suggestion> {
        let typed = typed.to_lowercase();
        let mut found: Vec<(usize, Suggestion)> = items
            .into_iter()
            .filter_map(|item| {
                let label = item.label.trim_start_matches('\\').to_lowercase();
                let rank = if label.starts_with(&typed) {
                    0
                } else if label.contains(&typed) {
                    1
                } else if typed.len() > 2 && item.detail.to_lowercase().contains(&typed) {
                    2
                } else {
                    return None;
                };
                Some((rank, item))
            })
            .collect();
        found.sort_by(|a, b| (a.0, a.1.label.len(), &a.1.label).cmp(&(b.0, b.1.label.len(), &b.1.label)));
        found.dedup_by(|a, b| a.1.label == b.1.label);
        found.into_iter().map(|(_, item)| item).take(MAX_ITEMS).collect()
    };

    if let Some(found) = ENVIRONMENT.captures(before) {
        let typed = &found[2];
        let own = index.environments.iter().map(String::as_str);
        let items = ENVIRONMENTS
            .iter()
            .copied()
            .chain(own)
            .map(|name| Suggestion {
                label: name.to_string(),
                detail: String::new(),
                insert: if &found[1] == "begin" {
                    format!("{name}}}\n  $0\n\\end{{{name}\\}}").replacen('}', "\\}", 1)
                } else {
                    format!("{name}\\}}")
                },
            })
            .collect();
        return (ranked(typed, items), typed.len(), closing);
    }
    if let Some(found) = REFERENCE.captures(before) {
        let items = index
            .labels
            .iter()
            .map(|label| plain(&label.name, &format!("{}:{}", label.file.display(), label.line)))
            .collect();
        return (ranked(&found[1], items), found[1].len(), closing);
    }
    if let Some(found) = CITATION.captures(before) {
        let items = index.citations.iter().map(|citation| plain(&citation.key, &citation.title)).collect();
        return (ranked(&found[1], items), found[1].len(), closing);
    }
    let files = |extensions: &[&str], keep_extension: bool| -> Vec<Suggestion> {
        index
            .files
            .iter()
            .filter(|file| has_extension(file, extensions))
            .filter_map(|file| file.strip_prefix(main_dir).ok())
            .map(|file| {
                let file = if keep_extension { file.to_path_buf() } else { file.with_extension("") };
                // TeX wants forward slashes on Windows too.
                plain(&file.to_string_lossy().replace('\\', "/"), "")
            })
            .collect()
    };
    if let Some(found) = INPUT.captures(before) {
        return (ranked(&found[1], files(&["tex"], false)), found[1].len(), closing);
    }
    if let Some(found) = IMAGE.captures(before) {
        return (ranked(&found[1], files(&["png", "jpg", "jpeg", "pdf"], true)), found[1].len(), closing);
    }
    if let Some(found) = PACKAGE.captures(before) {
        return (ranked(&found[1], PACKAGES.iter().map(|name| plain(name, "")).collect()), found[1].len(), closing);
    }
    if let Some(found) = CLASS.captures(before) {
        return (ranked(&found[1], CLASSES.iter().map(|name| plain(name, "")).collect()), found[1].len(), closing);
    }
    if let Some(found) = COMMAND.captures(before) {
        let known = COMMANDS.iter().map(|(name, arguments)| Suggestion {
            label: format!("\\{name}"),
            detail: "{}".repeat(*arguments),
            insert: match arguments {
                0 => format!("\\\\{name}"),
                _ => {
                    let places: String = (1..=*arguments).map(|n| format!("{{${n}}}")).collect();
                    format!("\\\\{name}{places}$0")
                }
            },
        });
        let own = index
            .commands
            .iter()
            .filter(|name| !COMMANDS.iter().any(|(known, _)| known == name))
            .map(|name| Suggestion {
                label: format!("\\{name}"),
                detail: "yours".into(),
                insert: format!("\\\\{name}"),
            });
        return (ranked(&found[1], own.chain(known).collect()), found[0].len(), 0);
    }
    (Vec::new(), 0, 0)
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}")
}

/// What the suggestions need to know about the open project.
#[derive(Default)]
pub struct Known {
    pub index: Index,
    pub main_dir: PathBuf,
}

pub struct LatexCompletions(pub Rc<RefCell<Known>>);

impl CompletionProvider for LatexCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let caret = text.offset_to_position(offset);
        let line = text.slice_line(caret.line as usize).to_string();
        let column = offset - text.line_start_offset(caret.line as usize);
        let (before, after) = line.split_at(column.min(line.len()));
        let known = self.0.borrow();
        let (items, back, forward) = suggest(&known.index, &known.main_dir, before, after);
        let range: Range<usize> = offset - back..offset + forward;
        let range = lsp_types::Range {
            start: text.offset_to_position(range.start),
            end: text.offset_to_position(range.end),
        };
        let items = items
            .into_iter()
            .map(|item| CompletionItem {
                label: item.label,
                detail: Some(item.detail).filter(|detail| !detail.is_empty()),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: item.insert })),
                ..Default::default()
            })
            .collect();
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        let mut characters = new_text.chars();
        // `{}` arrives as a pair when the editor closes the brace itself.
        match (characters.next(), characters.next()) {
            (Some(c), None) => c.is_ascii_alphanumeric() || "\\{,:-_*/.".contains(c),
            (Some('{'), Some('}')) => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Citation, Label};

    fn index() -> Index {
        Index {
            files: vec!["main.tex".into(), "chapters/one.tex".into(), "img/plot.png".into()],
            labels: vec![Label { name: "fig:plot".into(), file: "main.tex".into(), line: 4 }],
            citations: vec![Citation { key: "ada1843".into(), title: "Notes on the Engine".into() }],
            commands: ["term".to_string()].into(),
            environments: ["note".to_string()].into(),
            ..Index::default()
        }
    }

    fn first(before: &str, after: &str) -> Option<(String, String, usize, usize)> {
        let (items, back, forward) = suggest(&index(), Path::new(""), before, after);
        items.into_iter().next().map(|item| (item.label, item.insert, back, forward))
    }

    #[test]
    fn offers_what_fits_the_place() {
        let label = |before: &str| first(before, "").map(|found| found.0);
        assert_eq!(label(r"see \cref{fig"), Some("fig:plot".into()));
        assert_eq!(label(r"\cite[p.~2]{x,ada"), Some("ada1843".into()));
        assert_eq!(label(r"\cite{engine"), Some("ada1843".into()), "titles are searched too");
        assert_eq!(label(r"\input{ch"), Some("chapters/one".into()));
        assert_eq!(label(r"\includegraphics[width=1cm]{"), Some("img/plot.png".into()));
        assert_eq!(label(r"\usepackage{amsmath,tik"), Some("tikz".into()));
        assert_eq!(label(r"\ter"), Some(r"\term".into()));
        assert_eq!(label(r"\begin{no"), Some("note".into()));
        assert_eq!(label("plain text"), None);
        assert_eq!(label(r"a & b \\"), None, "a line break is not a command");
    }

    #[test]
    fn begin_writes_its_end_and_reuses_the_closing_brace() {
        let (_, insert, back, forward) = first(r"\begin{itemi", "}").unwrap();
        assert_eq!(insert, "itemize\\}\n  $0\n\\end{itemize\\}");
        assert_eq!((back, forward), (5, 1));
        assert_eq!(first(r"\ref{fig", "} x").unwrap().1, "fig:plot\\}");
        assert_eq!(first(r"\ref{fig", ", x").unwrap().1, "fig:plot");
    }
}
