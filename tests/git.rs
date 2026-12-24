//! Two computers sharing one repository, played by two folders.

use std::path::{Path, PathBuf};
use std::process::Command;

use latex_editor::git::{self, Prefer, Synced};

struct World {
    _dir: tempfile::TempDir,
    server: PathBuf,
    laptop: PathBuf,
    desktop: PathBuf,
}

fn sh(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn identity(dir: &Path) {
    sh(dir, &["config", "user.name", "Test"]);
    sh(dir, &["config", "user.email", "test@example.org"]);
    sh(dir, &["config", "core.autocrlf", "false"]);
    sh(dir, &["config", "commit.gpgsign", "false"]);
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap()
}

fn sync(dir: &Path) -> Synced {
    git::sync(dir, "test", Prefer::Ask).unwrap()
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let (server, laptop, desktop) = (at("server.git"), at("laptop"), at("desktop"));
        sh(dir.path(), &["init", "-q", "--bare", "-b", "main", "server.git"]);
        sh(dir.path(), &["init", "-q", "-b", "main", "laptop"]);
        identity(&laptop);
        sh(&laptop, &["remote", "add", "origin", server.to_str().unwrap()]);
        write(&laptop, "main.tex", "one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
        assert_eq!(sync(&laptop), Synced::Done { committed: true, received: 0, sent: 1 });
        // Git for Windows would otherwise rewrite the line ends while cloning.
        sh(dir.path(), &["clone", "-q", "-c", "core.autocrlf=false", "server.git", "desktop"]);
        identity(&desktop);
        Self { _dir: dir, server, laptop, desktop }
    }
}

#[test]
fn changes_travel_both_ways() {
    let world = World::new();
    assert_eq!(sync(&world.desktop), Synced::UpToDate);
    write(&world.laptop, "main.tex", "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    write(&world.laptop, "é new.tex", "new");
    assert_eq!(git::status(&world.laptop).changed, 2);
    sync(&world.laptop);
    // The other computer edits a different line before it syncs.
    write(&world.desktop, "main.tex", "one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n");
    assert_eq!(sync(&world.desktop), Synced::Done { committed: true, received: 1, sent: 2 });
    assert_eq!(read(&world.desktop, "main.tex"), "ONE\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n");
    assert_eq!(read(&world.desktop, "é new.tex"), "new");
    sync(&world.laptop);
    assert_eq!(read(&world.laptop, "main.tex"), read(&world.desktop, "main.tex"));
    let status = git::status(&world.laptop);
    assert_eq!((status.changed, status.ahead, status.behind), (0, 0, 0));
}

fn collide(world: &World) {
    write(&world.laptop, "main.tex", "LAPTOP\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    sync(&world.laptop);
    write(&world.desktop, "main.tex", "DESKTOP\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n");
}

#[test]
fn the_same_line_changed_twice_asks_and_loses_nothing() {
    let world = World::new();
    collide(&world);
    let mine = read(&world.desktop, "main.tex");
    assert_eq!(sync(&world.desktop), Synced::Conflict { files: vec!["main.tex".into()] });
    assert_eq!(read(&world.desktop, "main.tex"), mine, "the text on disk is untouched");
    assert_eq!(sh(&world.desktop, &["status", "--porcelain"]), "", "and it is committed");

    git::sync(&world.desktop, "test", Prefer::Mine).unwrap();
    assert_eq!(read(&world.desktop, "main.tex"), mine);
    let history = sh(&world.server, &["log", "-p", "main"]);
    assert!(history.contains("+LAPTOP") && history.contains("+DESKTOP"), "both versions stay in the history");
}

#[test]
fn taking_the_github_version_keeps_other_edits() {
    let world = World::new();
    collide(&world);
    git::sync(&world.desktop, "test", Prefer::Theirs).unwrap();
    assert_eq!(read(&world.desktop, "main.tex"), "LAPTOP\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n");
}

#[test]
fn a_file_deleted_here_and_edited_there_can_be_settled() {
    for (prefer, stays) in [(Prefer::Mine, false), (Prefer::Theirs, true)] {
        let world = World::new();
        write(&world.laptop, "main.tex", "edited\n");
        sync(&world.laptop);
        std::fs::remove_file(world.desktop.join("main.tex")).unwrap();
        write(&world.desktop, "other.tex", "x");
        assert!(matches!(sync(&world.desktop), Synced::Conflict { .. }));
        git::sync(&world.desktop, "test", prefer).unwrap();
        assert_eq!(world.desktop.join("main.tex").exists(), stays, "{prefer:?}");
        assert_eq!(sync(&world.desktop), Synced::UpToDate);
    }
}

#[test]
fn offline_work_is_committed_and_sent_later() {
    let world = World::new();
    let address = world.server.to_str().unwrap().to_string();
    // Nothing listens on this port, like a computer without internet.
    sh(&world.laptop, &["remote", "set-url", "origin", "http://127.0.0.1:9/x.git"]);
    write(&world.laptop, "main.tex", "offline\n");
    assert_eq!(sync(&world.laptop), Synced::Offline { waiting: 1 });
    sh(&world.laptop, &["remote", "set-url", "origin", &address]);
    assert_eq!(sync(&world.laptop), Synced::Done { committed: false, received: 0, sent: 1 });
}

#[test]
fn a_project_inside_a_bigger_repository_commits_only_itself() {
    let world = World::new();
    let thesis = world.laptop.join("thesis");
    std::fs::create_dir(&thesis).unwrap();
    write(&thesis, "main.tex", "text");
    write(&world.laptop, "unrelated.txt", "private");
    sh(&world.laptop, &["add", "unrelated.txt"]);
    assert!(git::status(&thesis).parent_repo.is_some());
    sync(&thesis);
    assert_eq!(sh(&world.laptop, &["show", "--name-only", "--format=", "HEAD"]), "thesis/main.tex");
    assert_eq!(sh(&world.laptop, &["status", "--porcelain"]), "A  unrelated.txt");
}

#[test]
fn an_unfinished_merge_is_left_alone() {
    let world = World::new();
    collide(&world);
    sh(&world.desktop, &["commit", "-qam", "mine"]);
    sh(&world.desktop, &["fetch", "-q"]);
    let _ = Command::new("git").current_dir(&world.desktop).args(["merge", "origin/main"]).output();
    let problem = git::sync(&world.desktop, "test", Prefer::Ask).unwrap_err();
    assert!(problem.to_string().contains("not finished"));
}

#[test]
fn clone_addresses() {
    let https = "https://github.com/ada/engine.git";
    for input in ["ada/engine", " https://github.com/ada/engine/ ", "https://github.com/ada/engine.git", "github.com/ada/engine/tree/main"] {
        assert_eq!(git::clone_url(input).unwrap(), https, "{input}");
    }
    assert_eq!(git::clone_url("git@github.com:ada/engine.git").unwrap(), "git@github.com:ada/engine.git");
    for input in ["", "engine", "--upload-pack=x/y", "https://example.org/a/b", "a/../b", "a/b c"] {
        assert!(git::clone_url(input).is_err(), "{input}");
    }
}
