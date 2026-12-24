//! Starting points for new projects.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::settings::write_file;

pub struct Template {
    pub name: &'static str,
    pub about: &'static str,
    files: &'static [(&'static str, &'static str)],
    /// The first page with some filler text, drawn from the template itself.
    page: &'static [u8],
}

macro_rules! files {
    ($folder:literal: $($file:literal),+ $(,)?) => {
        &[$(($file, include_str!(concat!("../templates/", $folder, "/", $file))),)+
          ("references.bib", include_str!("../templates/references.bib"))]
    };
}

pub const TEMPLATES: &[Template] = &[
    Template {
        name: "Article",
        about: "One or two columns",
        page: include_bytes!("../assets/templates/article.png"),
        files: files!("article": "main.tex", "main-twocolumn.tex", "preamble.tex", "body.tex"),
    },
    Template {
        name: "IEEE paper",
        about: "Two-column journal",
        page: include_bytes!("../assets/templates/ieee.png"),
        files: files!("ieee": "main.tex"),
    },
    Template {
        name: "Thesis",
        about: "Chapters, one or two columns",
        page: include_bytes!("../assets/templates/thesis.png"),
        files: files!("thesis": "main.tex", "main-twocolumn.tex", "preamble.tex", "body.tex",
            "frontmatter/titlepage.tex", "frontmatter/abstract.tex",
            "chapters/01-introduction.tex", "chapters/02-method.tex", "chapters/03-conclusion.tex"),
    },
];

const IGNORED: &str = "# LaTeX build files\n*.aux\n*.bbl\n*.bcf\n*.blg\n*.log\n*.out\n*.run.xml\n*.synctex.gz\n*.toc\n*.lof\n*.lot\n.*.saving\n";

impl Template {
    pub fn picture(&self) -> std::sync::Arc<gpui_kit::Image> {
        std::sync::Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, self.page.to_vec()))
    }

    /// Writes the template into a new folder `parent/name`.
    pub fn create(&self, parent: &Path, name: &str) -> Result<PathBuf> {
        let name = name.trim();
        let reserved = |c: char| c.is_control() || "/\\:*?\"<>|".contains(c);
        if name.is_empty() || name.starts_with('.') || name.ends_with('.') || name.contains(reserved) {
            bail!("Use a name without / \\ : * ? \" < > |");
        }
        let target = parent.join(name);
        if target.exists() {
            bail!("{} already exists. Pick another name.", target.display());
        }
        for (file, text) in self.files {
            let path = target.join(file);
            std::fs::create_dir_all(path.parent().unwrap_or(&target))?;
            write_file(&path, text)?;
        }
        write_file(&target.join(".gitignore"), IGNORED)?;
        Ok(target)
    }
}
