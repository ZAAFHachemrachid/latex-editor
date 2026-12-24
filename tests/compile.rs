//! Real TeX runs. Skipped with a message where TeX is not installed.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use latex_editor::compile::{self, Engine, Outcome};
use latex_editor::synctex::SyncTex;
use latex_editor::templates::TEMPLATES;
use latex_editor::texlog::Severity;
use latex_editor::tools;

fn has_tex() -> bool {
    let found = tools::find("pdflatex").is_some() && tools::find("biber").is_some();
    if !found {
        assert!(std::env::var_os("REQUIRE_TEX").is_none(), "REQUIRE_TEX is set, but TeX is missing");
        eprintln!("skipped: TeX is not installed");
    }
    found
}

fn build(root: &Path, main: &str, out: &Path) -> Outcome {
    compile::compile(root, Path::new(main), out, &AtomicBool::new(false), &|_| {}).unwrap()
}

#[test]
fn every_template_compiles_cleanly() {
    if !has_tex() {
        return;
    }
    std::thread::scope(|scope| {
        for template in TEMPLATES {
            scope.spawn(move || {
                let dir = tempfile::tempdir().unwrap();
                // A space in the path is common on Windows.
                let root = template.create(dir.path(), "My project").unwrap();
                for main in ["main.tex", "main-twocolumn.tex"] {
                    if !root.join(main).exists() {
                        continue;
                    }
                    let out = dir.path().join(format!("out {main}"));
                    let outcome = build(&root, main, &out);
                    let serious: Vec<_> =
                        outcome.problems.iter().filter(|p| p.severity != Severity::Layout).collect();
                    assert!(serious.is_empty(), "{} {main}: {serious:#?}", template.name);
                    assert!(outcome.pdf.is_some() && outcome.synctex.is_some());
                    let again = build(&root, main, &out);
                    assert_eq!(again.passes, 1, "{} {main}: nothing changed, one pass is enough", template.name);
                }
                let left: Vec<_> = std::fs::read_dir(&root)
                    .unwrap()
                    .flatten()
                    .map(|e| e.file_name().into_string().unwrap())
                    .filter(|n| n.ends_with(".aux") || n.ends_with(".pdf") || n.ends_with(".log"))
                    .collect();
                assert!(left.is_empty(), "build files leaked into the project: {left:?}");
            });
        }
    });
}

#[test]
fn an_error_has_a_place_and_a_fix_recovers() {
    if !has_tex() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (root, out) = (dir.path().join("doc"), dir.path().join("out"));
    std::fs::create_dir_all(root.join("parts")).unwrap();
    std::fs::write(root.join("main.tex"), "\\documentclass{article}\n\\begin{document}\n\\include{parts/one}\n\\end{document}\n").unwrap();
    std::fs::write(root.join("parts/one.tex"), "Fine.\n\nBad \\nosuchthing here.\n").unwrap();
    let outcome = build(&root, "main.tex", &out);
    let first = &outcome.problems[0];
    assert_eq!((first.severity, first.line), (Severity::Error, Some(3)));
    assert_eq!(first.message, "Undefined command \\nosuchthing");
    assert_eq!(first.file.as_deref(), Some(tools::canonical(&root.join("parts/one.tex")).as_path()));

    std::fs::write(root.join("parts/one.tex"), "Fine.\n").unwrap();
    assert_eq!(build(&root, "main.tex", &out).count(Severity::Error), 0);
}

#[test]
fn a_document_cannot_run_programs() {
    if !has_tex() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("doc");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("main.tex"),
        "\\documentclass{article}\\begin{document}\\immediate\\write18{echo x > ran.txt}Hi\\end{document}",
    )
    .unwrap();
    build(&root, "main.tex", &dir.path().join("out"));
    assert!(!root.join("ran.txt").exists());
}

#[test]
fn a_running_build_can_be_stopped() {
    if !has_tex() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("doc");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.tex"), "\\documentclass{article}\\begin{document}\\def\\x{\\x}\\x\\end{document}").unwrap();
    let cancel = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(700));
            cancel.store(true, Ordering::Relaxed);
        });
        let stopped = compile::compile(&root, Path::new("main.tex"), &dir.path().join("out"), &cancel, &|_| {});
        assert_eq!(stopped.unwrap_err().to_string(), "Stopped");
    });
}

/// In a two-column document the PDF and the source must point at each other.
#[test]
fn source_and_pdf_positions_agree() {
    if !has_tex() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("doc");
    std::fs::create_dir_all(&root).unwrap();
    let mut text = String::from("\\documentclass[twocolumn]{article}\n\\begin{document}\n");
    for number in 0..120 {
        text.push_str(&format!("Paragraph {number} has enough words to fill more than one line of a column.\n\n"));
    }
    text.push_str("\\end{document}\n");
    std::fs::write(root.join("main.tex"), &text).unwrap();
    let outcome = build(&root, "main.tex", &dir.path().join("out"));
    assert_eq!(outcome.engine, Engine::PdfLatex);
    let sync = SyncTex::load(&outcome.synctex.unwrap()).unwrap();
    let file = root.join("main.tex");
    let mut left = 0;
    let mut right = 0;
    for number in 0..120 {
        let line = 3 + number * 2;
        let area = sync.area_of(&file, line).unwrap();
        assert!(area.width < 300.0, "line {line} should be one column wide, got {area:?}");
        if area.x < 300.0 { left += 1 } else { right += 1 }
        let (found, back) = sync
            .source_at(area.page, area.x + area.width / 2.0, area.y + area.height / 2.0)
            .unwrap();
        assert_eq!(found, tools::canonical(&file));
        assert!(back.abs_diff(line) <= 1, "line {line} came back as {back}");
    }
    assert!(left > 20 && right > 20, "both columns are used: {left} and {right}");
}
