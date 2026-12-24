//! Keeps a project folder in step with GitHub, using the installed git.
//!
//! The rule behind every function here: text the user wrote is committed
//! before anything else happens, and is never dropped, rebased or force-pushed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::tools;

/// GitHub refuses files over 100 MB, and a refused commit is hard to undo.
const MAX_FILE_BYTES: u64 = 95 * 1024 * 1024;

pub const NO_GIT: &str = if cfg!(windows) {
    "Git is not installed. In a terminal, run: winget install Git.Git"
} else {
    "Git is not installed. Install the git package."
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prefer {
    Ask,
    Mine,
    Theirs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Synced {
    UpToDate,
    Done { committed: bool, received: usize, sent: usize },
    /// The commit is safe on this computer; GitHub could not be reached.
    Offline { waiting: usize },
    /// Both sides changed the same lines. Nothing was merged.
    Conflict { files: Vec<String> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub is_repo: bool,
    pub remote: Option<String>,
    pub branch: String,
    pub changed: usize,
    pub ahead: usize,
    pub behind: usize,
    /// Set when the project is a folder inside a larger repository.
    pub parent_repo: Option<PathBuf>,
}

struct Output {
    ok: bool,
    text: String,
    error: String,
}

fn run(dir: &Path, args: &[&str]) -> Result<Output> {
    let git = tools::find("git").ok_or_else(|| anyhow!(NO_GIT))?;
    let output = tools::command(git)
        .current_dir(dir)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        // A hidden terminal question would hang the app. Browser login still works.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    Ok(Output {
        ok: output.status.success(),
        text: String::from_utf8_lossy(&output.stdout).trim_end().to_string(),
        error: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = run(dir, args)?;
    if !output.ok {
        bail!(explain(if output.error.is_empty() { &output.text } else { &output.error }));
    }
    Ok(output.text)
}

/// Git's message, or a plainer one for the failures people meet most.
fn explain(message: &str) -> String {
    let lower = message.to_lowercase();
    if lower.contains("could not read username")
        || lower.contains("authentication failed")
        || lower.contains("terminal prompts disabled")
    {
        "GitHub login is needed. Run `gh auth login` once, or sign in when the browser opens.".into()
    } else if lower.contains("repository not found") {
        "GitHub cannot find this repository, or this account may not open it.".into()
    } else {
        message.to_string()
    }
}

fn is_offline(message: &str) -> bool {
    ["could not resolve host", "failed to connect", "couldn't connect", "timed out", "network is unreachable"]
        .iter()
        .any(|part| message.to_lowercase().contains(part))
}

fn remote_name(root: &Path, branch: &str) -> Option<String> {
    let configured = git(root, &["config", &format!("branch.{branch}.remote")]).ok();
    let remotes = git(root, &["remote"]).ok()?;
    configured
        .filter(|name| remotes.lines().any(|remote| remote == name))
        .or_else(|| remotes.lines().find(|name| *name == "origin").map(String::from))
        .or_else(|| remotes.lines().next().map(String::from))
}

fn exists(root: &Path, reference: &str) -> bool {
    run(root, &["rev-parse", "--verify", "--quiet", reference]).is_ok_and(|output| output.ok)
}

/// `(ahead, behind)` compared with the last fetched state.
fn distance(root: &Path, upstream: &str) -> Result<(usize, usize)> {
    let counts = git(root, &["rev-list", "--left-right", "--count", &format!("HEAD...{upstream}")])?;
    let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
    Ok((counts.next().unwrap_or(0), counts.next().unwrap_or(0)))
}

/// Reads local state only; never touches the network.
pub fn status(root: &Path) -> Status {
    let Ok(top) = git(root, &["rev-parse", "--show-toplevel"]) else { return Status::default() };
    let top = tools::canonical(Path::new(&top));
    let branch = git(root, &["branch", "--show-current"]).unwrap_or_default();
    let remote = remote_name(root, &branch);
    let mut status = Status {
        is_repo: true,
        changed: git(root, &["status", "--porcelain", "--untracked-files=all", "--", "."])
            .map_or(0, |text| text.lines().count()),
        parent_repo: (top != tools::canonical(root)).then_some(top),
        remote: remote.as_ref().and_then(|name| git(root, &["remote", "get-url", name]).ok()),
        branch,
        ..Status::default()
    };
    if let Some(remote) = remote
        && let Ok((ahead, behind)) = distance(root, &format!("refs/remotes/{remote}/{}", status.branch))
    {
        (status.ahead, status.behind) = (ahead, behind);
    }
    status
}

/// Git refuses to commit without a name. Uses the GitHub account when possible.
fn ensure_identity(root: &Path) -> Result<()> {
    if git(root, &["config", "user.email"]).is_ok_and(|email| !email.is_empty())
        && git(root, &["config", "user.name"]).is_ok_and(|name| !name.is_empty())
    {
        return Ok(());
    }
    let (name, email) = match token(root).and_then(|token| api("GET", "user", &token, None)) {
        Ok(user) => {
            let login = user["login"].as_str().context("GitHub sent no account name")?.to_string();
            let email = format!("{}+{login}@users.noreply.github.com", user["id"]);
            (login, email)
        }
        Err(_) => ("LaTeX Editor".to_string(), "latex-editor@localhost".to_string()),
    };
    git(root, &["config", "user.name", &name])?;
    git(root, &["config", "user.email", &email])?;
    Ok(())
}

/// A commit message that names what changed, such as "Edit main.tex and 2 more".
pub fn message(root: &Path) -> String {
    let changed = git(root, &["status", "--porcelain", "-z", "--untracked-files=all", "--", "."]).unwrap_or_default();
    let mut names = changed.split('\0').filter_map(|entry| entry.get(3..)).filter(|name| !name.is_empty());
    match (names.next(), names.count()) {
        (None, _) => "Update".into(),
        (Some(first), 0) => format!("Edit {first}"),
        (Some(first), more) => format!("Edit {first} and {more} more"),
    }
}

/// Commits everything changed inside `root`, and nothing outside it.
pub fn commit(root: &Path, message: &str) -> Result<bool> {
    let git_dir = PathBuf::from(git(root, &["rev-parse", "--absolute-git-dir"])?);
    if ["MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD"].iter().any(|n| git_dir.join(n).exists()) {
        bail!("A merge or rebase started outside this app is not finished. Finish it in git first.");
    }
    let listed = git(root, &["ls-files", "-z", "--others", "--modified", "--exclude-standard", "--", "."])?;
    for name in listed.split('\0').filter(|name| !name.is_empty()) {
        if std::fs::metadata(root.join(name)).is_ok_and(|meta| meta.len() > MAX_FILE_BYTES) {
            bail!("{name} is too large for GitHub (limit 100 MB). Move it out of the project, then sync again.");
        }
    }
    git(root, &["add", "--all", "--", "."])?;
    if run(root, &["diff", "--cached", "--quiet", "--", "."])?.ok {
        return Ok(false);
    }
    ensure_identity(root)?;
    git(root, &["commit", "--quiet", "-m", message, "--", "."])?;
    Ok(true)
}

/// Commit, fetch, merge, push.
pub fn sync(root: &Path, message: &str, prefer: Prefer) -> Result<Synced> {
    let branch = git(root, &["branch", "--show-current"])?;
    if branch.is_empty() {
        bail!("This project is not on a branch, so there is nothing to sync.");
    }
    let remote = remote_name(root, &branch).context("This project is not on GitHub yet")?;
    let committed = commit(root, message)?;
    if !exists(root, "HEAD") {
        bail!("The project is empty. Add a file first.");
    }
    let upstream = format!("refs/remotes/{remote}/{branch}");
    let mut received = 0;

    // A second try covers a push from the other computer in between.
    for attempt in 0..2 {
        let fetched = run(root, &["fetch", "--quiet", &remote])?;
        if !fetched.ok {
            if is_offline(&fetched.error) {
                let waiting = distance(root, &upstream).map_or(1, |(ahead, _)| ahead);
                return Ok(Synced::Offline { waiting });
            }
            bail!(explain(&fetched.error));
        }
        let known = exists(root, &upstream);
        if known {
            let (_, behind) = distance(root, &upstream)?;
            if behind > 0 {
                if let Some(files) = merge(root, &upstream, prefer)? {
                    return Ok(Synced::Conflict { files });
                }
                received += behind;
            }
        }
        let sent = if known { distance(root, &upstream)?.0 } else { 1 };
        if sent == 0 {
            return Ok(if committed || received > 0 {
                Synced::Done { committed, received, sent }
            } else {
                Synced::UpToDate
            });
        }
        let pushed = run(root, &["push", "--quiet", "--set-upstream", &remote, &format!("HEAD:refs/heads/{branch}")])?;
        if pushed.ok {
            return Ok(Synced::Done { committed, received, sent });
        }
        if is_offline(&pushed.error) {
            return Ok(Synced::Offline { waiting: sent });
        }
        let lost_race = pushed.error.contains("fetch first") || pushed.error.contains("non-fast-forward");
        if !lost_race || attempt == 1 {
            bail!(explain(&pushed.error));
        }
    }
    unreachable!("the loop always returns on its second turn")
}

/// Merges `upstream`. Returns the files in conflict after undoing the merge.
fn merge(root: &Path, upstream: &str, prefer: Prefer) -> Result<Option<Vec<String>>> {
    ensure_identity(root)?;
    let mut args = vec!["merge", "--no-edit", "--quiet"];
    match prefer {
        Prefer::Ask => {}
        Prefer::Mine => args.extend(["-X", "ours"]),
        Prefer::Theirs => args.extend(["-X", "theirs"]),
    }
    args.push(upstream);
    let merged = run(root, &args)?;
    if merged.ok {
        return Ok(None);
    }
    // Paths are relative to the top of the repository, not to `root`.
    let top = PathBuf::from(git(root, &["rev-parse", "--show-toplevel"])?);
    let unmerged = git(&top, &["diff", "--name-only", "--diff-filter=U"])?;
    let files: Vec<String> = unmerged.lines().map(String::from).collect();
    if files.is_empty() {
        let _ = run(&top, &["merge", "--abort"]);
        bail!(explain(if merged.error.is_empty() { &merged.text } else { &merged.error }));
    }
    if prefer == Prefer::Ask {
        git(&top, &["merge", "--abort"])?;
        return Ok(Some(files));
    }
    // Left over: a file deleted on one side and edited on the other.
    let side = if prefer == Prefer::Mine { "--ours" } else { "--theirs" };
    for file in &files {
        let settled = if run(&top, &["checkout", side, "--", file])?.ok {
            git(&top, &["add", "--", file])
        } else {
            git(&top, &["rm", "--quiet", "--force", "--", file])
        };
        if let Err(problem) = settled {
            let _ = run(&top, &["merge", "--abort"]);
            return Err(problem);
        }
    }
    git(&top, &["commit", "--quiet", "--no-edit"])?;
    Ok(None)
}

/// `owner/name`, a web address or an SSH address, as a clone address.
pub fn clone_url(input: &str) -> Result<String> {
    let input = input.trim().trim_end_matches('/');
    let valid = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['-', '.'])
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let path = input
        .strip_prefix("https://github.com/")
        .or_else(|| input.strip_prefix("http://github.com/"))
        .or_else(|| input.strip_prefix("github.com/"))
        .or_else(|| input.strip_prefix("git@github.com:"))
        .unwrap_or(input);
    let mut parts = path.split('/');
    match (parts.next(), parts.next()) {
        (Some(owner), Some(name)) if valid(owner) && valid(name.trim_end_matches(".git")) => {
            let name = name.trim_end_matches(".git");
            if input.starts_with("git@") {
                Ok(format!("git@github.com:{owner}/{name}.git"))
            } else {
                Ok(format!("https://github.com/{owner}/{name}.git"))
            }
        }
        _ => bail!("Type it like owner/name, or paste the address of the GitHub page."),
    }
}

/// Clones into a new folder inside `parent` and returns that folder.
pub fn clone(input: &str, parent: &Path) -> Result<PathBuf> {
    let url = clone_url(input)?;
    let name = url.rsplit('/').next().unwrap_or("project").trim_end_matches(".git");
    let target = parent.join(name);
    if target.exists() {
        bail!("{} already exists. Open that folder instead.", target.display());
    }
    std::fs::create_dir_all(parent)?;
    git(parent, &["clone", "--quiet", "--", &url, name])?;
    Ok(target)
}

/// Creates the GitHub repository for a project and uploads it.
pub fn publish(root: &Path, name: &str, private: bool) -> Result<String> {
    let state = status(root);
    if let Some(parent) = state.parent_repo {
        bail!("This folder is already part of the repository {}.", parent.display());
    }
    if state.remote.is_some() {
        bail!("This project is already on GitHub. Use Sync.");
    }
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        bail!("Use only letters, numbers, - and _ in the name.");
    }
    if !state.is_repo {
        git(root, &["init", "--quiet", "--initial-branch=main"])?;
    }
    commit(root, "First version")?;
    if !exists(root, "HEAD") {
        bail!("The project is empty. Add a file first.");
    }
    let token = token(root)?;
    let created = api("POST", "user/repos", &token, Some(json!({ "name": name, "private": private })))?;
    let url = created["clone_url"].as_str().context("GitHub sent no address")?.to_string();
    git(root, &["remote", "add", "origin", &url])?;
    let branch = git(root, &["branch", "--show-current"])?;
    git(root, &["push", "--quiet", "--set-upstream", "origin", &branch])?;
    Ok(created["html_url"].as_str().unwrap_or(&url).to_string())
}

/// Asks git's login helper for the GitHub token. This opens the browser when
/// needed. The token stays in memory for one request and is never saved.
fn token(root: &Path) -> Result<String> {
    let git = tools::find("git").ok_or_else(|| anyhow!(NO_GIT))?;
    let mut child = tools::command(git)
        .current_dir(root)
        .args(["credential", "fill"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    child.stdin.take().context("no input")?.write_all(b"protocol=https\nhost=github.com\n\n")?;
    let output = child.wait_with_output()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("password=").map(String::from))
        .context("GitHub login is needed. Run `gh auth login` once, or sign in when the browser opens.")
}

fn api(method: &str, path: &str, token: &str, body: Option<Value>) -> Result<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into();
    let request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("https://api.github.com/{path}"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "latex-editor");
    let mut response = match body {
        Some(body) => agent.run(request.header("Content-Type", "application/json").body(body.to_string())?),
        None => agent.run(request.body(())?),
    }
    .context("Cannot reach GitHub")?;
    let status = response.status();
    let answer: Value = response.body_mut().read_json().unwrap_or(Value::Null);
    if !status.is_success() {
        let detail = answer["errors"][0]["message"].as_str().or(answer["message"].as_str()).unwrap_or("no reason given");
        bail!("GitHub refused ({}): {detail}", status.as_u16());
    }
    Ok(answer)
}
