//! Compiles a project without a window: `cargo run --example check -- FOLDER MAIN.tex OUT`.
//! With `FILE:LINE` as a fourth argument, it also prints where that line is in the PDF.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use latex_editor::{compile, synctex::SyncTex, texlog::Severity};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder, main, out, rest @ ..] = args.as_slice() else { anyhow::bail!("FOLDER MAIN OUT [FILE:LINE]…") };
    let root = std::fs::canonicalize(folder)?;
    let done = compile::compile(&root, Path::new(main), Path::new(out), &AtomicBool::new(false), &|text| {
        eprintln!("  {text}")
    })?;
    println!(
        "{main}: {} passes, {:.1} s, {} errors, {} warnings, {} layout",
        done.passes,
        done.time.as_secs_f32(),
        done.count(Severity::Error),
        done.count(Severity::Warning),
        done.count(Severity::Layout)
    );
    for problem in done.problems.iter().filter(|p| p.severity != Severity::Layout).take(8) {
        println!("  {:?} {:?}:{:?} {}", problem.severity, problem.file, problem.line, problem.message);
    }
    if let Some(path) = done.synctex.filter(|_| !rest.is_empty()) {
        let sync = SyncTex::load(&path)?;
        for place in rest {
            let (file, line) = place.rsplit_once(':').unwrap_or((place, "1"));
            let area = sync.area_of(&root.join(file), line.parse()?);
            let back = area.and_then(|a| sync.source_at(a.page, a.x + a.width / 2.0, a.y + a.height / 2.0));
            println!("  {place} -> {area:?} -> {back:?}");
        }
    }
    Ok(())
}
