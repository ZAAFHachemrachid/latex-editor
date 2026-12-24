//! The main window: files on the left, text in the middle, the PDF on the right.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, TitleBar,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    highlighter::{Diagnostic, DiagnosticSeverity},
    kbd::Kbd,
    input::{Editor, EditorState, InputEvent, Position, RopeExt as _, TabSize},
    list::ListItem,
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
    resizable::{h_resizable, resizable_panel, v_resizable},
    status_bar::StatusBar,
    switch::Switch,
    tab::{Tab, TabBar},
    tree::{TreeItem, TreeState, tree},
    v_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::compile::{self, Outcome};
use crate::completion::{Known, LatexCompletions};
use crate::forms::{self, Kind};
use crate::git::{self, Prefer, Synced};
use crate::pdf_view::{PdfEvent, PdfView, Zoom, page_sizes};
use crate::project::{self, Heading, Index, has_extension};
use crate::settings::{Settings, write_file};
use crate::snippets::SNIPPETS;
use crate::synctex::SyncTex;
use crate::templates::TEMPLATES;
use crate::texlog::{Problem, Severity, hint};
use crate::theme;
use crate::tools;

actions!(latex_editor, [
    Save, Compile, Sync, OpenFolder, NewProject, CloneProject, CloseTab, ShowInPdf, ToggleComment, ToggleSidebar, ExportPdf, Quit,
]);

const AUTO_SYNC_EVERY: Duration = Duration::from_secs(5 * 60);
/// The height of the bars above the three panes.
const BAR: Pixels = px(36.);
/// Auto-sync waits for a pause in typing, because it locks the text for a moment.
const AUTO_SYNC_IDLE: Duration = Duration::from_secs(20);
const TEXT_FILES: &[&str] = &["tex", "bib", "sty", "cls", "bst", "ltx", "txt", "md", "d2", "gitignore", "csv", "json", "yml", "toml", "sh", "py"];

pub fn init(cx: &mut App) {
    theme::init(cx);
    cx.bind_keys([
        KeyBinding::new("ctrl-s", Save, None),
        KeyBinding::new("ctrl-b", Compile, None),
        KeyBinding::new("f5", Compile, None),
        KeyBinding::new("ctrl-shift-s", Sync, None),
        KeyBinding::new("ctrl-o", OpenFolder, None),
        KeyBinding::new("ctrl-n", NewProject, None),
        KeyBinding::new("ctrl-w", CloseTab, None),
        KeyBinding::new("ctrl-j", ShowInPdf, None),
        KeyBinding::new("ctrl-/", ToggleComment, None),
        KeyBinding::new("ctrl-\\", ToggleSidebar, None),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
}

/// Runs slow work on its own thread, so git and TeX never stall the window.
pub fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Option<T>> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = sender.send_blocking(work());
    });
    async move { receiver.recv().await.ok() }
}

struct OpenFile {
    path: PathBuf,
    state: Entity<EditorState>,
    /// The text as it was last read from or written to disk, with `\n` ends.
    saved: String,
    windows_line_ends: bool,
    dirty: bool,
    _changes: [Subscription; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Files,
    Outline,
}

struct Build {
    cancel: Arc<AtomicBool>,
    status: SharedString,
}

pub struct Workspace {
    settings: Settings,
    root: Option<PathBuf>,
    /// Goes up with every opened project, so late results of an old one are ignored.
    session: usize,
    known: Rc<RefCell<Known>>,
    main: Option<PathBuf>,
    columns: Option<u8>,
    tree: Entity<TreeState>,
    outline: Vec<Heading>,
    /// The heading the text cursor is under.
    heading: Option<usize>,
    /// The place last looked up in the PDF, so blinking does not repeat the search.
    caret: Option<(PathBuf, usize)>,
    side: Side,
    tabs: Vec<OpenFile>,
    active: usize,
    pdf: Entity<PdfView>,
    pdf_file: Option<PathBuf>,
    positions: Option<Arc<SyncTex>>,
    build: Option<Build>,
    build_again: bool,
    build_result: SharedString,
    problems: Vec<Problem>,
    show_problems: bool,
    /// The list opened by itself, so it also closes by itself.
    problems_opened_by_build: bool,
    git: git::Status,
    syncing: bool,
    sync_result: SharedString,
    nested_allowed: bool,
    last_sync: Instant,
    last_edit: Instant,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    _auto_sync: Task<()>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Reads a file as `\n` text, and says whether it had Windows line ends.
fn read_document(path: &Path) -> anyhow::Result<(String, bool)> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("This file is not UTF-8 text. Convert it to UTF-8 to edit it here."))?;
    let windows = text.contains("\r\n");
    Ok((if windows { text.replace("\r\n", "\n") } else { text }, windows))
}

impl Workspace {
    pub fn new(folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        theme::set_dark(settings.dark, cx);
        let pdf = cx.new(PdfView::new);
        let subscriptions = vec![
            cx.subscribe_in(&pdf, window, |this, _, event: &PdfEvent, window, cx| {
                let PdfEvent::Clicked { page, x, y } = *event;
                let place = this
                    .positions
                    .as_ref()
                    .and_then(|positions| positions.source_at(page, x, y))
                    .map(|(file, line)| (file.to_path_buf(), line));
                if let Some((file, line)) = place
                    && this.is_inside(&file)
                {
                    this.open_file(&file, Some(line), window, cx);
                }
            }),
            // Another program may have changed files while this window was away.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && !this.syncing {
                    this.reload_changed_files(window, cx);
                }
            }),
        ];
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.may_close(window, cx)).unwrap_or(true)
        });
        let auto_sync = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(10)).await;
                let ticked = this.update_in(cx, |this, window, cx| {
                    let due = this.last_sync.elapsed() >= AUTO_SYNC_EVERY && this.last_edit.elapsed() >= AUTO_SYNC_IDLE;
                    let ready = this.git.remote.is_some() && this.git.parent_repo.is_none();
                    if this.settings.auto_sync && due && ready && !this.syncing {
                        this.sync(Prefer::Ask, true, window, cx);
                    }
                });
                if ticked.is_err() {
                    return;
                }
            }
        });
        let mut this = Self {
            settings,
            root: None,
            session: 0,
            known: Rc::default(),
            main: None,
            columns: None,
            tree: cx.new(|cx| TreeState::new(cx)),
            outline: Vec::new(),
            heading: None,
            caret: None,
            side: Side::Files,
            tabs: Vec::new(),
            active: 0,
            pdf,
            pdf_file: None,
            positions: None,
            build: None,
            build_again: false,
            build_result: "".into(),
            problems: Vec::new(),
            show_problems: false,
            problems_opened_by_build: false,
            git: git::Status::default(),
            syncing: false,
            sync_result: "".into(),
            nested_allowed: false,
            last_sync: Instant::now(),
            last_edit: Instant::now(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
            _auto_sync: auto_sync,
        };
        this.focus.focus(window, cx);
        if let Some(folder) = folder {
            this.open_project(folder, window, cx);
        }
        this
    }

    fn fail(&self, title: &str, detail: impl std::fmt::Display, window: &mut Window, cx: &mut App) {
        window.push_notification(
            Notification::error(detail.to_string()).title(title.to_string()).autohide(false),
            cx,
        );
    }

    fn is_inside(&self, file: &Path) -> bool {
        self.root.as_ref().is_some_and(|root| file.starts_with(root))
    }

    // ---- Projects ---------------------------------------------------------

    pub fn open_project(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let mut root = tools::canonical(&path);
        let mut wanted = None;
        if root.is_file() {
            // `latex-editor paper/main.tex` opens the folder around it.
            wanted = Some(root.clone());
            root = root.parent().map(Path::to_path_buf).unwrap_or(root);
        }
        if !root.is_dir() {
            self.fail("Cannot open the folder", path.display(), window, cx);
            return;
        }
        if self.tabs.iter().any(|tab| tab.dirty) && !self.save_all(window, cx) {
            return;
        }
        self.stop_build();
        self.session += 1;
        self.tabs.clear();
        self.active = 0;
        self.problems.clear();
        self.positions = None;
        self.pdf_file = None;
        self.build_result = "".into();
        self.sync_result = "".into();
        self.nested_allowed = false;
        self.main = None;
        self.git = git::Status::default();
        self.pdf.update(cx, |pdf, cx| pdf.clear(cx));
        self.settings.remember(&root);
        self.root = Some(root.clone());
        self.refresh_index(cx);
        self.refresh_git(cx);
        if let Some(main) = &self.main {
            self.show_last_pdf(&root, &main.clone(), cx);
        }
        // Many main files only input others, so start where the text is.
        let text = self.outline.first().map(|heading| &heading.file).or(self.main.as_ref());
        let first = wanted.or_else(|| text.map(|file| root.join(file)));
        if let Some(first) = first {
            self.open_file(&first, None, window, cx);
        }
        cx.notify();
    }

    /// Reads the project again: tree, outline, labels, citations.
    fn refresh_index(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let index = Index::scan(&root);
        if !self.main.as_ref().is_some_and(|main| index.mains.contains(main)) {
            self.main = index.mains.first().cloned();
        }
        let items = tree_items(&index.files);
        self.tree.update(cx, |tree, cx| tree.set_items(items, cx));
        let mut known = self.known.borrow_mut();
        known.index = index;
        known.main_dir = self.main.as_ref().and_then(|main| main.parent()).unwrap_or(Path::new("")).to_path_buf();
        drop(known);
        self.refresh_outline(cx);
    }

    fn refresh_outline(&mut self, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        self.outline = self.main.as_ref().map(|main| project::outline(root, main)).unwrap_or_default();
        self.columns =
            self.main.as_ref().and_then(|main| project::read_text(&root.join(main))).and_then(|text| project::columns(&text));
        self.locate_caret(cx);
    }

    fn choose_main(&mut self, main: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if self.main.as_ref() == Some(&main) {
            return;
        }
        self.main = Some(main.clone());
        self.known.borrow_mut().main_dir = main.parent().unwrap_or(Path::new("")).to_path_buf();
        self.refresh_outline(cx);
        self.problems.clear();
        self.positions = None;
        self.pdf_file = None;
        self.pdf.update(cx, |pdf, cx| pdf.clear(cx));
        self.show_last_pdf(&root, &main, cx);
        self.compile(window, cx);
    }

    fn set_columns(&mut self, wanted: u8, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(main)) = (self.root.clone(), self.main.clone()) else { return };
        if self.columns == Some(wanted) {
            return;
        }
        let path = root.join(main);
        self.open_file(&path, None, window, cx);
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.path == path) else { return };
        let text = tab.state.read(cx).text().to_string();
        let Some(changed) = project::set_columns(&text, wanted) else { return };
        // Replaces only the part that differs, so Undo and the caret stay useful.
        let start = text.bytes().zip(changed.bytes()).take_while(|(a, b)| a == b).count();
        let start = (0..=start).rev().find(|at| text.is_char_boundary(*at)).unwrap_or(0);
        let tail = text[start..].bytes().rev().zip(changed[start..].bytes().rev()).take_while(|(a, b)| a == b).count();
        let tail = (0..=tail).rev().find(|len| text.is_char_boundary(text.len() - len)).unwrap_or(0);
        let replacement = changed[start..changed.len() - tail].to_string();
        tab.state.update(cx, |state, cx| {
            state.set_selected_range(start..text.len() - tail, cx);
            state.replace(replacement, window, cx);
        });
        // The change event only arrives after this, too late for the save below.
        tab.dirty = true;
        self.compile(window, cx);
    }

    // ---- Files ------------------------------------------------------------

    fn open_file(&mut self, path: &Path, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let index = match self.tabs.iter().position(|tab| tab.path == path) {
            Some(index) => index,
            None => {
                let (text, windows_line_ends) = match read_document(path) {
                    Ok(read) => read,
                    Err(problem) => {
                        self.fail(&format!("Cannot open {}", self.short(path)), problem, window, cx);
                        return;
                    }
                };
                let known = self.known.clone();
                let state = cx.new(|cx| {
                    let mut state = EditorState::new(window, cx)
                        .language(language(path))
                        .line_number(true)
                        .indent_guides(false)
                        .tab_size(TabSize { tab_size: 2, hard_tabs: false })
                        .soft_wrap(true)
                        .default_value(text.clone());
                    if has_extension(path, &["tex", "ltx", "sty", "cls"]) {
                        state.lsp_mut().completion_provider = Some(Rc::new(LatexCompletions(known)));
                    }
                    state
                });
                let changes = cx.subscribe(&state, |this, state, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    this.last_edit = Instant::now();
                    if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.state == state) {
                        let text = state.read(cx).text();
                        let dirty = text.len() != tab.saved.len() || *text != tab.saved.as_str();
                        if tab.dirty != dirty {
                            tab.dirty = dirty;
                            cx.notify();
                        }
                    }
                });
                let caret = cx.observe(&state, |this, _, cx| this.follow_caret(cx));
                self.tabs.push(OpenFile {
                    path: path.to_path_buf(),
                    state,
                    saved: text,
                    windows_line_ends,
                    dirty: false,
                    _changes: [changes, caret],
                });
                self.tabs.len() - 1
            }
        };
        self.activate(index, window, cx);
        if let Some(line) = line {
            self.tabs[index].state.update(cx, |state, cx| {
                state.set_cursor_position(Position::new(line.saturating_sub(1) as u32, 0), window, cx);
            });
        }
        self.show_diagnostics(cx);
        cx.notify();
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.active = index;
        if let Some(tab) = self.tabs.get(index) {
            tab.state.update(cx, |state, cx| state.focus(window, cx));
        }
        self.follow_caret(cx);
        cx.notify();
    }

    /// A path as people say it: relative to the project.
    fn short(&self, path: &Path) -> String {
        let relative = self.root.as_ref().and_then(|root| path.strip_prefix(root).ok()).unwrap_or(path);
        relative.display().to_string()
    }

    /// Writes one tab. Returns false, and asks, when the file changed on disk too.
    fn save_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tab = &self.tabs[index];
        if !tab.dirty {
            return true;
        }
        let path = tab.path.clone();
        if let Ok((on_disk, _)) = read_document(&path)
            && on_disk != tab.saved
        {
            self.ask_which_version(path, on_disk, window, cx);
            return false;
        }
        self.write_tab(index, window, cx)
    }

    fn write_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tab = &mut self.tabs[index];
        let text = tab.state.read(cx).text().to_string();
        let output = if tab.windows_line_ends { text.replace('\n', "\r\n") } else { text.clone() };
        if let Err(problem) = write_file(&tab.path, &output) {
            let title = format!("Cannot save {}", tab.path.display());
            self.fail(&title, problem, window, cx);
            return false;
        }
        tab.saved = text;
        tab.dirty = false;
        cx.notify();
        true
    }

    fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty: Vec<usize> = (0..self.tabs.len()).filter(|index| self.tabs[*index].dirty).collect();
        let mut saved = true;
        for index in &dirty {
            saved &= self.save_tab(*index, window, cx);
        }
        if !dirty.is_empty() {
            self.refresh_index(cx);
        }
        saved
    }

    fn ask_which_version(&mut self, path: PathBuf, on_disk: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("{} changed outside this window", self.short(&path));
        self.ask(
            title,
            "The file on disk is different from the one you started editing. Which text do you want to keep?",
            [
                ("Keep my text", {
                    let path = path.clone();
                    Rc::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                        if let Some(index) = this.tabs.iter().position(|tab| tab.path == path) {
                            this.write_tab(index, window, cx);
                            this.refresh_git(cx);
                        }
                    })
                }),
                (
                    "Use the file on disk",
                    Rc::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                        if let Some(index) = this.tabs.iter().position(|tab| tab.path == path) {
                            this.replace_text(index, on_disk.clone(), window, cx);
                        }
                    }),
                ),
            ],
            window,
            cx,
        );
    }

    /// Puts text from disk in a tab and keeps the caret and the scroll place.
    fn replace_text(&mut self, index: usize, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        tab.state.update(cx, |state, cx| {
            let (caret, scroll) = (state.cursor_position(), state.scroll_offset());
            state.set_value(text.clone(), window, cx);
            let offset = state.text().position_to_offset(&caret);
            state.set_selected_range(offset..offset, cx);
            state.set_scroll_offset(scroll, cx);
        });
        tab.saved = text;
        tab.dirty = false;
        cx.notify();
    }

    /// Takes over changes made by sync or by other programs. Unsaved text is
    /// never replaced; saving it later asks which version to keep.
    fn reload_changed_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let mut index = 0;
        while index < self.tabs.len() {
            let tab = &self.tabs[index];
            if !tab.dirty {
                match read_document(&tab.path) {
                    Ok((text, _)) if text != tab.saved => {
                        self.replace_text(index, text, window, cx);
                        changed = true;
                    }
                    Err(_) if !tab.path.exists() => {
                        self.tabs.remove(index);
                        self.active = self.active.min(self.tabs.len().saturating_sub(1));
                        changed = true;
                        continue;
                    }
                    _ => {}
                }
            }
            index += 1;
        }
        if changed {
            self.refresh_index(cx);
        }
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Closing saves, like leaving a page in a notebook.
        if index >= self.tabs.len() || !self.save_tab(index, window, cx) {
            return;
        }
        self.tabs.remove(index);
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.activate(self.active, window, cx);
        self.refresh_git(cx);
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let picked = cx.prompt_for_new_path(&root, Some("new.tex"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let created = std::fs::OpenOptions::new().write(true).create_new(true).open(&path);
                match created {
                    Err(problem) if problem.kind() != std::io::ErrorKind::AlreadyExists => {
                        this.fail("Cannot create the file", problem, window, cx);
                    }
                    _ => {
                        this.refresh_index(cx);
                        this.open_file(&tools::canonical(&path), None, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.tabs.iter().any(|tab| tab.dirty) {
            self.stop_build();
            return true;
        }
        self.ask(
            "Save your changes?".into(),
            "Some files have text that is not saved yet.",
            [
                (
                    "Save and close",
                    Rc::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                        if this.save_all(window, cx) {
                            window.remove_window();
                        }
                    }) as Answer,
                ),
                (
                    "Close without saving",
                    Rc::new(|_: &mut Self, window: &mut Window, _: &mut Context<Self>| window.remove_window()),
                ),
            ],
            window,
            cx,
        );
        false
    }

    /// A question with two answers and Cancel. The first answer is the main one.
    fn ask(
        &mut self,
        title: String,
        text: impl Into<SharedString>,
        answers: [(&'static str, Answer); 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity();
        let (title, text): (SharedString, SharedString) = (title.into(), text.into());
        window.open_dialog(cx, move |dialog, _, _| {
            let button = |id: &'static str, (label, answer): &(&'static str, Answer)| {
                let (view, answer) = (view.clone(), answer.clone());
                Button::new(id).label(*label).on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    view.update(cx, |this, cx| answer(this, window, cx));
                })
            };
            dialog.title(title.clone()).w(px(520.)).child(
                v_flex().gap_4().child(div().text_sm().child(text.clone())).child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("ask-cancel")
                                .label("Cancel")
                                .ghost()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(button("ask-second", &answers[1]).outline())
                        .child(button("ask-first", &answers[0]).primary()),
                ),
            )
        });
    }

    // ---- Compile and preview ----------------------------------------------

    fn stop_build(&mut self) {
        self.build_again = false;
        if let Some(build) = self.build.take() {
            build.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn compile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(main)) = (self.root.clone(), self.main.clone()) else {
            if self.root.is_some() {
                self.fail("Nothing to compile", "No file in this folder has \\documentclass and \\begin{document}.", window, cx);
            }
            return;
        };
        if !self.save_all(window, cx) {
            return;
        }
        if let Some(build) = &self.build {
            // The running build has old text. Stop it and start over.
            build.cancel.store(true, Ordering::Relaxed);
            self.build_again = true;
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.build = Some(Build { cancel: cancel.clone(), status: "Starting".into() });
        let (progress, steps) = async_channel::unbounded::<String>();
        let work = blocking({
            let (root, main) = (root.clone(), main.clone());
            move || {
                let out = compile::output_dir(&root, &main);
                let outcome = compile::compile(&root, &main, &out, &cancel, &|step| {
                    let _ = progress.send_blocking(step.to_string());
                })?;
                let positions = outcome.synctex.as_ref().and_then(|path| SyncTex::load(path).ok());
                let document = outcome.pdf.as_ref().map(|path| load_pdf(path)).transpose()?;
                anyhow::Ok((outcome, positions, document))
            }
        });
        let session = self.session;
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(step) = steps.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(build) = this.build.as_mut().filter(|_| this.session == session) {
                        build.status = step.into();
                        cx.notify();
                    }
                });
            }
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.session != session {
                    return;
                }
                this.build = None;
                if std::mem::take(&mut this.build_again) {
                    this.compile(window, cx);
                    return;
                }
                match result {
                    Some(Ok((outcome, positions, document))) => {
                        this.positions = positions.map(Arc::new);
                        if let Some((bytes, pages)) = document {
                            this.pdf.update(cx, |pdf, cx| pdf.show(bytes, pages, cx));
                        }
                        this.finish_build(outcome, cx);
                    }
                    Some(Err(problem)) if problem.to_string() == "Stopped" => this.build_result = "Stopped".into(),
                    Some(Err(problem)) => {
                        this.build_result = "Not compiled".into();
                        this.fail("Cannot compile", format!("{problem:#}"), window, cx);
                    }
                    None => this.build_result = "Not compiled".into(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_build(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let errors = outcome.count(Severity::Error);
        self.build_result = if errors > 0 {
            "Compiled with errors".into()
        } else {
            format!("Compiled in {:.1} s", outcome.time.as_secs_f32()).into()
        };
        self.pdf_file = outcome.pdf;
        self.locate_caret(cx);
        self.problems = outcome.problems;
        if errors > 0 && !self.show_problems {
            self.show_problems = true;
            self.problems_opened_by_build = true;
        } else if errors == 0 && self.problems_opened_by_build {
            self.show_problems = false;
            self.problems_opened_by_build = false;
        }
        self.show_diagnostics(cx);
    }

    /// Shows the PDF of an earlier run right away when a project opens.
    fn show_last_pdf(&mut self, root: &Path, main: &Path, cx: &mut Context<Self>) {
        let stem = main.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let out = compile::output_dir(root, main);
        let path = out.join(format!("{stem}.pdf"));
        if !path.is_file() {
            return;
        }
        let (session, main) = (self.session, main.to_path_buf());
        let work = blocking({
            let path = path.clone();
            move || (load_pdf(&path), SyncTex::load(&out.join(format!("{stem}.synctex.gz"))).ok())
        });
        cx.spawn(async move |this, cx| {
            let Some((Ok((bytes, pages)), positions)) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                // A build that finished first has a newer PDF.
                if this.session == session && this.main.as_ref() == Some(&main) && this.pdf_file.is_none() {
                    this.positions = positions.map(Arc::new);
                    this.pdf_file = Some(path);
                    this.pdf.update(cx, |pdf, cx| pdf.show(bytes, pages, cx));
                    this.locate_caret(cx);
                }
            });
        })
        .detach();
    }

    /// Underlines the lines TeX complained about.
    fn show_diagnostics(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let found: Vec<Diagnostic> = self
                .problems
                .iter()
                .filter(|problem| problem.file.as_ref() == Some(&tab.path) && problem.severity != Severity::Layout)
                .filter_map(|problem| {
                    let line = problem.line?.saturating_sub(1);
                    let text = tab.state.read(cx).text().clone();
                    let length = (line < text.lines_len()).then(|| text.slice_line(line).to_string().trim_end().len())?;
                    let severity = match problem.severity {
                        Severity::Error => DiagnosticSeverity::Error,
                        _ => DiagnosticSeverity::Warning,
                    };
                    let message = match hint(&problem.message) {
                        Some(hint) => format!("{}\n{hint}", problem.message),
                        None => problem.message.clone(),
                    };
                    let range = Position::new(line as u32, 0)..Position::new(line as u32, length.max(1) as u32);
                    Some(Diagnostic::new(range, message).with_severity(severity))
                })
                .collect();
            tab.state.update(cx, |state, cx| {
                let text = state.text().clone();
                if let Some(set) = state.diagnostics_mut() {
                    set.reset(&text);
                    set.extend(found);
                }
                cx.notify();
            });
        }
    }

    /// Keeps the outline and the mark in the PDF at the line being edited.
    fn follow_caret(&mut self, cx: &mut Context<Self>) {
        let place = self
            .tabs
            .get(self.active)
            .map(|tab| (tab.path.clone(), tab.state.read(cx).cursor_position().line as usize + 1));
        if place == self.caret {
            return;
        }
        self.caret = place;
        self.locate_caret(cx);
    }

    fn locate_caret(&mut self, cx: &mut Context<Self>) {
        let (mut heading, mut area) = (None, None);
        if let Some((path, line)) = &self.caret {
            let relative = self.root.as_ref().and_then(|root| path.strip_prefix(root).ok());
            heading = self
                .outline
                .iter()
                .rposition(|heading| Some(heading.file.as_path()) == relative && heading.line <= *line);
            area = self.positions.as_ref().and_then(|positions| positions.area_of(path, *line));
        }
        self.heading = heading;
        self.pdf.update(cx, |pdf, cx| pdf.set_caret(area, cx));
        cx.notify();
    }

    fn show_in_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let line = tab.state.read(cx).cursor_position().line as usize + 1;
        let area = self.positions.as_ref().and_then(|positions| positions.area_of(&tab.path, line));
        match area {
            Some(area) => self.pdf.update(cx, |pdf, cx| pdf.reveal(area, cx)),
            None => window.push_notification(Notification::info("This line is not in the PDF. Compile first."), cx),
        }
    }

    fn export_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(main), Some(pdf)) = (&self.root, &self.main, &self.pdf_file) else {
            window.push_notification(Notification::info("Compile first, then export."), cx);
            return;
        };
        let target = root.join(main).with_extension("pdf");
        match std::fs::copy(pdf, &target) {
            Ok(_) => {
                window.push_notification(Notification::success(format!("Saved {}", self.short(&target))), cx);
                self.refresh_index(cx);
                self.refresh_git(cx);
            }
            Err(problem) => self.fail("Cannot export the PDF", problem, window, cx),
        }
    }

    // ---- Editing helpers --------------------------------------------------

    fn insert_snippet(&mut self, body: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if self.syncing {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        tab.state.update(cx, |state, cx| {
            let caret = state.cursor();
            let position = state.cursor_position();
            let item = lsp_types::CompletionItem {
                label: String::new(),
                insert_text_format: Some(lsp_types::InsertTextFormat::SNIPPET),
                text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit {
                    range: lsp_types::Range { start: position, end: position },
                    new_text: body.to_string(),
                })),
                ..Default::default()
            };
            state.insert_completion(&item, caret..caret, window, cx);
        });
    }

    fn toggle_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.syncing {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        tab.state.update(cx, |state, cx| {
            let selected = state.selected_range();
            let text = state.text().clone();
            let first = text.offset_to_position(selected.start).line as usize;
            let mut last = text.offset_to_position(selected.end).line as usize;
            if last > first && text.line_start_offset(last) == selected.end {
                last -= 1; // a selection that stops at a line start does not include that line
            }
            let start = text.line_start_offset(first);
            let end = text.line_start_offset(last) + text.slice_line(last).to_string().trim_end_matches(['\r', '\n']).len();
            let changed = toggle_comments(&text.slice(start..end).to_string());
            let length = changed.len();
            state.set_selected_range(start..end, cx);
            state.replace(changed, window, cx);
            state.set_selected_range(if first == last { start + length..start + length } else { start..start + length }, cx);
        });
    }

    // ---- GitHub -----------------------------------------------------------

    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let session = self.session;
        let work = blocking(move || git::status(&root));
        cx.spawn(async move |this, cx| {
            let Some(status) = work.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.session == session {
                    this.git = status;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn published(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        let address = address.to_string();
        window.push_notification(
            Notification::success(address.clone())
                .title("Your project is on GitHub")
                .on_click(move |_, _, cx| cx.open_url(&address)),
            cx,
        );
        self.last_sync = Instant::now();
        self.refresh_git(cx);
    }

    fn start_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if self.syncing || !self.save_all(window, cx) {
            return;
        }
        // Asks git itself, because the shown status can be a moment old.
        let status = git::status(&root);
        self.git = status.clone();
        if status.remote.is_none() {
            if let Some(parent) = status.parent_repo {
                let text = format!("This folder is part of {}, which has no GitHub address.", parent.display());
                self.fail("Cannot sync", text, window, cx);
            } else {
                forms::open(Kind::Publish, Some(root), 0, cx.weak_entity(), window, cx);
            }
            return;
        }
        if let Some(parent) = status.parent_repo.filter(|_| !self.nested_allowed) {
            let text = format!(
                "This folder is part of {}. Only files in this folder are committed, but GitHub also receives every earlier commit on the branch “{}”.",
                parent.display(),
                status.branch
            );
            self.ask(
                "Sync a folder inside a bigger repository?".into(),
                text,
                [
                    (
                        "Sync",
                        Rc::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                            this.nested_allowed = true;
                            this.sync(Prefer::Ask, false, window, cx);
                        }) as Answer,
                    ),
                    ("Not now", Rc::new(|_: &mut Self, _: &mut Window, _: &mut Context<Self>| {})),
                ],
                window,
                cx,
            );
            return;
        }
        self.sync(Prefer::Ask, false, window, cx);
    }

    fn sync(&mut self, prefer: Prefer, quiet: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if self.syncing || !self.save_all(window, cx) {
            return;
        }
        self.syncing = true;
        self.last_sync = Instant::now();
        self.sync_result = "Syncing…".into();
        let session = self.session;
        let work = blocking({
            let root = root.clone();
            move || {
                let result = git::sync(&root, &git::message(&root), prefer);
                (result, git::status(&root))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.syncing = false;
                if this.session != session {
                    return;
                }
                let Some((result, status)) = result else { return };
                this.git = status;
                this.last_sync = Instant::now();
                match result {
                    Ok(done) => this.finish_sync(done, quiet, window, cx),
                    Err(problem) => {
                        this.sync_result = "Not synced".into();
                        // Auto-sync repeats, so it only shows the short status.
                        if !quiet {
                            this.fail("Cannot sync", format!("{problem:#}"), window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_sync(&mut self, done: Synced, quiet: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_changed_files(window, cx);
        self.refresh_index(cx);
        match done {
            Synced::UpToDate => self.sync_result = "Up to date".into(),
            Synced::Done { received, sent, .. } => {
                self.sync_result = "Synced".into();
                if received > 0 && !quiet {
                    window.push_notification(
                        Notification::success(format!("{received} received, {sent} sent")).title("Synced with GitHub"),
                        cx,
                    );
                }
                if received > 0 && self.settings.compile_on_save {
                    self.compile(window, cx);
                }
            }
            Synced::Offline { waiting } => {
                self.sync_result = format!("Offline, {waiting} waiting").into();
                if !quiet {
                    window.push_notification(
                        Notification::warning("Your text is saved on this computer. Sync again when you are online.")
                            .title("GitHub cannot be reached"),
                        cx,
                    );
                }
            }
            Synced::Conflict { files } => {
                self.sync_result = "Needs your choice".into();
                self.settings.auto_sync = false;
                let text = format!(
                    "The same lines changed here and on GitHub in: {}. Nothing is lost: both versions stay in the history. Other changes are combined either way.",
                    files.join(", ")
                );
                let settle = |prefer: Prefer| -> Answer {
                    Rc::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                        this.sync(prefer, false, window, cx);
                    })
                };
                self.ask(
                    "Which version of these lines do you want?".into(),
                    text,
                    [("Keep mine", settle(Prefer::Mine)), ("Use GitHub's", settle(Prefer::Theirs))],
                    window,
                    cx,
                );
            }
        }
    }

    // ---- Actions ----------------------------------------------------------

    fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.open_project(path, window, cx));
        })
        .detach();
    }

    fn new_project(&mut self, template: usize, window: &mut Window, cx: &mut Context<Self>) {
        forms::open(Kind::New, None, template, cx.weak_entity(), window, cx);
    }

    fn form(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        forms::open(kind, None, 0, cx.weak_entity(), window, cx);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_all(window, cx) {
            self.refresh_git(cx);
            if self.settings.compile_on_save {
                self.compile(window, cx);
            }
        }
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.settings.dark = !self.settings.dark;
        self.settings.save();
        theme::set_dark(self.settings.dark, cx);
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar = !self.settings.sidebar;
        self.settings.save();
        cx.notify();
    }

    // ---- Drawing ----------------------------------------------------------

    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let name = self
            .root
            .as_ref()
            .and_then(|root| root.file_name())
            .map_or("LaTeX Editor".to_string(), |name| name.to_string_lossy().into_owned());
        let recent: Vec<PathBuf> =
            self.settings.recent.iter().filter(|path| Some(*path) != self.root.as_ref()).cloned().collect();
        let item = {
            let view = view.clone();
            move |label: &str, act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                let view = view.clone();
                PopupMenuItem::new(label.to_string())
                    .on_click(move |_, window, cx| view.update(cx, |this, cx| act(this, window, cx)))
            }
        };
        let has_project = self.root.is_some();
        let project_menu = Button::new("project-menu")
            .label(name)
            .icon(IconName::Folder)
            .ghost()
            .small()
            .dropdown_caret(true)
            .dropdown_menu({
                let view = view.clone();
                move |menu, _, _| {
                    let mut menu = menu
                        .item(item("New project…", |this, window, cx| this.form(Kind::New, window, cx)))
                        .item(item("Open folder…", Self::open_folder))
                        .item(item("Open from GitHub…", |this, window, cx| this.form(Kind::Clone, window, cx)));
                    if has_project {
                        menu = menu
                            .separator()
                            .item(item("New file…", Self::new_file))
                            .item(item("Export PDF into the project", Self::export_pdf))
                            .item(item("Show folder", |this, _, cx| {
                                if let Some(root) = &this.root {
                                    cx.reveal_path(root);
                                }
                            }));
                    }
                    if !recent.is_empty() {
                        menu = menu.separator().label("Recent");
                    }
                    for path in &recent {
                        let (view, path) = (view.clone(), path.clone());
                        let label = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| this.open_project(path.clone(), window, cx));
                        }));
                    }
                    menu
                }
            });

        TitleBar::new()
            .on_close_window({
                let view = view.clone();
                move |_, window, cx| {
                    if view.update(cx, |this, cx| this.may_close(window, cx)) {
                        window.remove_window();
                    }
                }
            })
            .child(
                h_flex()
                    .w_full()
                    .pr_2()
                    .gap_2()
                    .justify_between()
                    .child(h_flex().gap_1().when(has_project, |bar| bar.child(self.sidebar_button(cx))).child(project_menu).when(has_project, |bar| {
                        bar.child(self.main_menu(cx)).child(self.column_switch(cx)).child(self.insert_menu(cx))
                    }))
                    .when(has_project, |bar| {
                        bar.child(h_flex().gap_2().child(self.sync_button(cx)).child(self.compile_button(cx)))
                    }),
            )
    }

    fn main_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let mains = self.known.borrow().index.mains.clone();
        let current = self.main.clone();
        let label = current.as_ref().map_or("No main file".into(), |main| main.display().to_string());
        Button::new("main-menu")
            .label(label)
            .icon(IconName::FileText)
            .ghost()
            .small()
            .dropdown_caret(true)
            .tooltip("The file that is compiled")
            .disabled(mains.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for main in &mains {
                    let (view, target) = (view.clone(), main.clone());
                    menu = menu.item(
                        PopupMenuItem::new(main.display().to_string())
                            .checked(current.as_ref() == Some(main))
                            .on_click(move |_, window, cx| {
                                view.update(cx, |this, cx| this.choose_main(target.clone(), window, cx));
                            }),
                    );
                }
                menu
            })
    }

    fn sidebar_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, tooltip) = match self.settings.sidebar {
            true => (IconName::PanelLeftClose, "Hide files and outline (Ctrl+\\)"),
            false => (IconName::PanelLeftOpen, "Show files and outline (Ctrl+\\)"),
        };
        Button::new("sidebar-toggle")
            .icon(icon)
            .ghost()
            .small()
            .tooltip(tooltip)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
    }

    fn column_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let off = self.columns.is_none() || self.syncing;
        let bar = TabBar::new("columns")
            .segmented()
            .small()
            .child(Tab::new().label("1 column").disabled(off))
            .child(Tab::new().label("2 columns").disabled(off))
            .on_click(cx.listener(|this, index: &usize, window, cx| this.set_columns(*index as u8 + 1, window, cx)));
        div().mx_1().child(match self.columns {
            Some(count) => bar.selected_index(usize::from(count.clamp(1, 2)) - 1),
            None => bar,
        })
    }

    fn insert_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        Button::new("insert-menu")
            .label("Insert")
            .icon(IconName::Plus)
            .ghost()
            .small()
            .dropdown_caret(true)
            .disabled(self.tabs.is_empty() || self.syncing)
            .dropdown_menu(move |mut menu, _, _| {
                let mut group = "";
                for snippet in SNIPPETS {
                    if snippet.group != group {
                        if !group.is_empty() {
                            menu = menu.separator();
                        }
                        group = snippet.group;
                        menu = menu.label(group);
                    }
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(snippet.label).on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| this.insert_snippet(snippet.body, window, cx));
                    }));
                }
                menu.scrollable(true).max_h(px(560.))
            })
    }

    fn sync_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = self.git.changed + self.git.ahead;
        let label = match (&self.git.remote, waiting) {
            (None, _) => "Put on GitHub".to_string(),
            (Some(_), 0) => "Sync".to_string(),
            (Some(_), count) => format!("Sync ({count})"),
        };
        Button::new("sync")
            .label(label)
            .icon(IconName::Github)
            .small()
            .outline()
            .loading(self.syncing)
            .tooltip(match (&self.git.remote, waiting) {
                (None, _) => "Make a GitHub repository for this project".to_string(),
                (Some(_), 0) => "Save, send and receive changes (Ctrl+Shift+S)".to_string(),
                (Some(_), count) => format!("{} not on GitHub yet (Ctrl+Shift+S)", counted(count, "change")),
            })
            .on_click(cx.listener(|this, _, window, cx| this.start_sync(window, cx)))
    }

    fn compile_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.build.is_some() {
            Button::new("stop").label("Stop").icon(IconName::Square).small().outline().on_click(cx.listener(
                |this, _, _, cx| {
                    this.build_again = false;
                    if let Some(build) = &this.build {
                        build.cancel.store(true, Ordering::Relaxed);
                    }
                    cx.notify();
                },
            ))
        } else {
            Button::new("compile")
                .label("Compile")
                .icon(IconName::Play)
                .small()
                .primary()
                .tooltip("Ctrl+B or F5")
                .disabled(self.main.is_none())
                .on_click(cx.listener(|this, _, window, cx| this.compile(window, cx)))
        }
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .child(
                h_flex().h(BAR).flex_none().px_2().child(
                    TabBar::new("side")
                        .segmented()
                        .small()
                        .child(Tab::new().label("Files"))
                        .child(Tab::new().label("Outline"))
                        .selected_index(usize::from(self.side == Side::Outline))
                        .on_click(cx.listener(|this, index: &usize, _, cx| {
                            this.side = if *index == 0 { Side::Files } else { Side::Outline };
                            cx.notify();
                        })),
                ),
            )
            .child(div().flex_1().min_h_0().child(match self.side {
                Side::Files => self.file_tree(cx).into_any_element(),
                Side::Outline => self.outline_list(cx).into_any_element(),
            }))
    }

    fn file_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let open = self.tabs.get(self.active).map(|tab| self.short(&tab.path));
        let main = self.main.as_ref().map(|main| main.display().to_string());
        tree(&self.tree, move |index, entry, _, _, cx| {
            let item = entry.item().clone();
            let icon = match (entry.is_folder(), entry.is_expanded()) {
                (true, true) => IconName::FolderOpen,
                (true, false) => IconName::Folder,
                _ if has_extension(Path::new(item.id.as_str()), &["tex", "bib"]) => IconName::FileText,
                _ => IconName::File,
            };
            let view = view.clone();
            ListItem::new(index)
                .w_full()
                .py_0p5()
                .px_2()
                .pl(px(14.) * entry.depth() + px(8.))
                .rounded(cx.theme().radius)
                .selected(open.as_deref() == Some(item.id.as_str()))
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(icon).flex_none().text_color(cx.theme().muted_foreground))
                        .child(div().overflow_hidden().text_ellipsis().child(item.label.clone()))
                        .when(main.as_deref() == Some(item.id.as_str()), |row| {
                            row.child(div().text_xs().text_color(cx.theme().muted_foreground).child("main file"))
                        }),
                )
                .on_click(move |_, window, cx| {
                    if !item.is_folder() {
                        let path = item.id.to_string();
                        view.update(cx, |this, cx| this.open_from_tree(&path, window, cx));
                    }
                })
        })
        .size_full()
        .p_1()
    }

    fn open_from_tree(&mut self, relative: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let path = root.join(relative);
        let is_text = has_extension(&path, TEXT_FILES) || path.extension().is_none();
        if is_text { self.open_file(&path, None, window, cx) } else { cx.open_with_system(&path) }
    }

    fn outline_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let top = self.outline.iter().map(|heading| heading.level).min().unwrap_or(0);
        v_flex()
            .id("outline")
            .size_full()
            .p_1()
            .overflow_y_scroll()
            .when(self.outline.is_empty(), |list| {
                list.child(
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Add a \\section{…} and it appears here."),
                )
            })
            .children(self.outline.iter().enumerate().map(|(index, heading)| {
                let (file, line) = (heading.file.clone(), heading.line);
                ListItem::new(("heading", index))
                    .w_full()
                    .py_0p5()
                    .px_2()
                    .pl(px(12.) * (heading.level - top) + px(8.))
                    .rounded(cx.theme().radius)
                    .selected(self.heading == Some(index))
                    .child(
                        div()
                            .text_sm()
                            .when(heading.level == top, |title| title.font_weight(FontWeight::MEDIUM))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(heading.title.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(root) = this.root.clone() {
                            this.open_file(&root.join(&file), Some(line), window, cx);
                            this.show_in_pdf(window, cx);
                        }
                    }))
            }))
    }

    fn editor_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs.iter().enumerate().map(|(index, tab)| {
            let name = tab.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            Tab::new().label(if tab.dirty { format!("{name} •") } else { name }).suffix(
                Button::new(("close-tab", index)).icon(IconName::Close).ghost().xsmall().mr_1().on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_tab(index, window, cx);
                    },
                )),
            )
        });
        v_flex()
            .size_full()
            .when(!self.tabs.is_empty(), |pane| {
                pane.child(
                    TabBar::new("files")
                        .menu(true)
                        .selected_index(self.active)
                        .on_click(cx.listener(|this, index: &usize, window, cx| this.activate(*index, window, cx)))
                        .children(tabs),
                )
            })
            .child(match self.tabs.get(self.active) {
                Some(tab) => div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Editor::new(&tab.state)
                            .readonly(self.syncing)
                            .bordered(false)
                            .h(relative(1.))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(cx.theme().mono_font_size),
                    )
                    .into_any_element(),
                None => h_flex()
                    .flex_1()
                    .justify_center()
                    .text_color(cx.theme().muted_foreground)
                    .child("Choose a file on the left.")
                    .into_any_element(),
            })
    }

    fn problem_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("problems")
            .size_full()
            .p_1()
            .overflow_y_scroll()
            .when(self.problems.is_empty(), |list| {
                list.child(div().p_2().text_sm().text_color(cx.theme().muted_foreground).child("No problems."))
            })
            .children(self.problems.iter().take(300).enumerate().map(|(index, problem)| {
                let (icon, color) = match problem.severity {
                    Severity::Error => (IconName::CircleX, cx.theme().danger),
                    Severity::Warning => (IconName::TriangleAlert, cx.theme().warning),
                    Severity::Layout => (IconName::Info, cx.theme().muted_foreground),
                };
                let inside = problem.file.clone().filter(|file| self.is_inside(file));
                let place = match (&problem.file, problem.line) {
                    (Some(file), Some(line)) => format!("{}:{line}", self.short(file)),
                    (Some(file), None) => self.short(file),
                    _ => String::new(),
                };
                let line = problem.line;
                ListItem::new(("problem", index))
                    .w_full()
                    .py_0p5()
                    .px_2()
                    .rounded(cx.theme().radius)
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(Icon::new(icon).text_color(color))
                            .child(div().child(problem.message.trim_start_matches("LaTeX Error: ").to_string()))
                            .when_some(hint(&problem.message), |row, hint| {
                                row.child(div().text_color(cx.theme().muted_foreground).child(hint))
                            })
                            .child(div().flex_1())
                            .child(div().text_color(cx.theme().muted_foreground).child(place)),
                    )
                    .when_some(inside, |item, file| {
                        item.on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file(&file, line, window, cx);
                        }))
                    })
            }))
    }

    fn preview_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pdf = self.pdf.read(cx);
        let pages = pdf.page_count();
        let label = if pages == 0 { String::new() } else { format!("Page {} of {pages}", pdf.current_page()) };
        let percent = if pages == 0 { String::new() } else { format!("{}%", pdf.percent()) };
        let fits = pdf.zoom() == Zoom::FitWidth;
        let step = self.build.as_ref().map(|build| build.status.clone());
        let zoom = |id: &'static str, icon: IconName, factor: f32| {
            let pdf = self.pdf.clone();
            Button::new(id)
                .icon(icon)
                .ghost()
                .xsmall()
                .disabled(pages == 0)
                .on_click(move |_, _, cx| pdf.update(cx, |pdf, cx| pdf.step_zoom(factor, cx)))
        };
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_2()
                    .h(BAR)
                    .flex_none()
                    .gap_1()
                    .bg(cx.theme().title_bar)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .text_sm()
                    .child(
                        Button::new("show-in-pdf")
                            .icon(IconName::ArrowRight)
                            .label("Find my line")
                            .ghost()
                            .xsmall()
                            .tooltip("Scrolls the PDF to the green mark beside your line (Ctrl+J)")
                            .disabled(self.positions.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.show_in_pdf(window, cx))),
                    )
                    .when_some(step.clone().filter(|_| pages > 0), |bar, step| {
                        bar.child(div().text_xs().text_color(cx.theme().muted_foreground).child(step))
                    })
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(label))
                    .child(zoom("zoom-out", IconName::Minus, 1.0 / 1.15))
                    .child(div().w(px(42.)).text_xs().text_center().child(percent))
                    .child(zoom("zoom-in", IconName::Plus, 1.15))
                    .child(
                        Button::new("fit")
                            .label("Fit")
                            .ghost()
                            .xsmall()
                            .selected(fits)
                            .disabled(pages == 0)
                            .on_click({
                                let pdf = self.pdf.clone();
                                move |_, _, cx| pdf.update(cx, |pdf, cx| pdf.set_zoom(Zoom::FitWidth, cx))
                            }),
                    ),
            )
            .child(match (pages, step) {
                (0, step) => v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .bg(cx.theme().muted)
                    .child(match (&step, &self.main) {
                        (Some(_), _) => "Compiling…",
                        (None, Some(_)) => "Your page appears here",
                        (None, None) => "No file here has \\documentclass yet",
                    })
                    .child(match step {
                        Some(step) => div().text_sm().text_color(cx.theme().muted_foreground).child(step),
                        None => h_flex()
                            .gap_2()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(Kbd::label("Ctrl+S"))
                            .child("saves and compiles"),
                    })
                    .into_any_element(),
                _ => div().flex_1().min_h_0().child(self.pdf.clone()).into_any_element(),
            })
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |severity| self.problems.iter().filter(|problem| problem.severity == severity).count();
        let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
        let build = match &self.build {
            Some(build) => format!("Compiling · {}", build.status).into(),
            None => self.build_result.clone(),
        };
        let caret = self.tabs.get(self.active).map(|tab| tab.state.read(cx).cursor_position());
        let sync = match (&self.git.remote, self.git.behind) {
            (Some(_), behind) if behind > 0 => format!("{} · {behind} to receive", self.git.branch).into(),
            (Some(_), _) if self.sync_result.is_empty() => SharedString::from(self.git.branch.clone()),
            (Some(_), _) => self.sync_result.clone(),
            (None, _) => "Only on this computer".into(),
        };
        StatusBar::new()
            .left(
                Button::new("problems-toggle")
                    .label(format!("{}, {}", counted(errors, "error"), counted(warnings, "warning")))
                    .icon(if errors > 0 { IconName::CircleX } else { IconName::CircleCheck })
                    .ghost()
                    .xsmall()
                    .selected(self.show_problems)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_problems = !this.show_problems;
                        this.problems_opened_by_build = false;
                        cx.notify();
                    })),
            )
            .left(div().text_xs().child(build))
            .right(div().text_xs().child(sync))
            .right(
                Switch::new("auto-sync")
                    .label("Auto-sync")
                    .xsmall()
                    .text_xs()
                    .checked(self.settings.auto_sync)
                    .disabled(self.git.remote.is_none() || self.git.parent_repo.is_some())
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.settings.auto_sync = *on;
                        this.settings.save();
                        cx.notify();
                    })),
            )
            .right(
                Switch::new("compile-on-save")
                    .label("Compile on save")
                    .xsmall()
                    .text_xs()
                    .checked(self.settings.compile_on_save)
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.settings.compile_on_save = *on;
                        this.settings.save();
                        cx.notify();
                    })),
            )
            .when_some(caret, |bar, caret| {
                bar.right(div().text_xs().child(format!("Line {}, column {}", caret.line + 1, caret.character + 1)))
            })
            .right(
                Button::new("theme")
                    .icon(if self.settings.dark { IconName::Sun } else { IconName::Moon })
                    .ghost()
                    .xsmall()
                    .tooltip("Light or dark")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
            )
    }

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let heading = |text: &'static str| div().text_lg().font_weight(FontWeight::SEMIBOLD).child(text);
        let recent = self.settings.recent.iter().take(5).enumerate().map(|(index, path)| {
            let target = path.clone();
            let folder = path.parent().map(forms::friendly).unwrap_or_default();
            ListItem::new(("recent", index))
                .w_full()
                .py_1p5()
                .px_2()
                .rounded(cx.theme().radius)
                .child(
                    h_flex()
                        .gap_3()
                        .child(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
                        .child(div().text_sm().text_color(muted).overflow_hidden().text_ellipsis().child(folder)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.open_project(target.clone(), window, cx)))
        });
        let templates = TEMPLATES.iter().enumerate().map(|(index, template)| {
            Button::new(("template", index))
                .accessibility_label(format!("{}: {}", template.name, template.about))
                .ghost()
                .h_auto()
                .p_2()
                .child(
                    v_flex()
                        .gap_2()
                        .items_start()
                        .child(forms::page(index, 184., 168., cx))
                        .child(
                            v_flex()
                                .items_start()
                                .child(div().font_weight(FontWeight::MEDIUM).child(template.name))
                                .child(div().text_sm().text_color(muted).child(template.about)),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.new_project(index, window, cx)))
        });
        h_flex().flex_1().justify_center().child(
            v_flex()
                .w(px(620.))
                .gap_8()
                .when(!self.settings.recent.is_empty(), |page| {
                    page.child(
                        v_flex().gap_1().child(div().px_2().child(heading("Continue writing"))).children(recent),
                    )
                })
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().px_2().child(heading("Start a document")))
                        .child(h_flex().justify_between().items_start().children(templates)),
                )
                .child(
                    h_flex()
                        .px_2()
                        .gap_2()
                        .child(
                            Button::new("welcome-open")
                                .label("Open folder…")
                                .icon(IconName::FolderOpen)
                                .outline()
                                .on_click(cx.listener(|this, _, window, cx| this.open_folder(window, cx))),
                        )
                        .child(
                            Button::new("welcome-clone")
                                .label("Open from GitHub…")
                                .icon(IconName::Github)
                                .outline()
                                .on_click(cx.listener(|this, _, window, cx| this.form(Kind::Clone, window, cx))),
                        ),
                ),
        )
    }
}

type Answer = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.root.is_none() {
            self.welcome(cx).into_any_element()
        } else {
            let columns = // Each layout remembers its own widths; sharing them would mix up the panes.
                h_resizable(if self.settings.sidebar { "columns" } else { "columns-without-sidebar" })
                .when(self.settings.sidebar, |columns| {
                    columns.child(
                        resizable_panel().size(px(230.)).size_range(px(170.)..px(480.)).child(self.sidebar(cx)),
                    )
                })
                .child(resizable_panel().child(self.editor_pane(cx)))
                .child(resizable_panel().child(self.preview_pane(cx)));
            v_flex()
                .flex_1()
                .min_h_0()
                .child(if self.show_problems {
                    v_resizable("rows")
                        .child(resizable_panel().child(columns))
                        .child(
                            resizable_panel()
                                .size(px(170.))
                                .size_range(px(80.)..px(500.))
                                .child(self.problem_list(cx)),
                        )
                        .into_any_element()
                } else {
                    columns.into_any_element()
                })
                .into_any_element()
        };
        v_flex()
            .id("workspace")
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &Compile, window, cx| this.compile(window, cx)))
            .on_action(cx.listener(|this, _: &Sync, window, cx| this.start_sync(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.open_folder(window, cx)))
            .on_action(cx.listener(|this, _: &NewProject, window, cx| this.form(Kind::New, window, cx)))
            .on_action(cx.listener(|this, _: &CloneProject, window, cx| this.form(Kind::Clone, window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| this.close_tab(this.active, window, cx)))
            .on_action(cx.listener(|this, _: &ShowInPdf, window, cx| this.show_in_pdf(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleComment, window, cx| this.toggle_comment(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ExportPdf, window, cx| this.export_pdf(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                if this.may_close(window, cx) {
                    window.remove_window();
                }
            }))
            .child(self.title_bar(cx))
            .child(body)
            .when(self.root.is_some(), |view| view.child(self.status_bar(cx)))
    }
}

fn counted(count: usize, thing: &str) -> String {
    format!("{count} {thing}{}", if count == 1 { "" } else { "s" })
}

type LoadedPdf = (Arc<Vec<u8>>, Vec<(f32, f32)>);

fn load_pdf(path: &Path) -> anyhow::Result<LoadedPdf> {
    let bytes = Arc::new(std::fs::read(path)?);
    let pages = page_sizes(&bytes)?;
    Ok((bytes, pages))
}

fn language(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("tex" | "sty" | "cls" | "ltx") => "latex",
        Some("bib") => "bibtex",
        Some("md") => "markdown",
        Some("json") => "json",
        Some("py") => "python",
        Some("sh") => "bash",
        Some("yml") => "yaml",
        Some("toml") => "toml",
        _ => "text",
    }
}

/// Comments the lines out, or back in when all of them are comments already.
fn toggle_comments(lines: &str) -> String {
    let is_comment = |line: &str| line.trim_start().starts_with('%');
    let blank = |line: &str| line.trim().is_empty();
    let mut filled = lines.split('\n').filter(|line| !blank(line)).peekable();
    let remove = filled.peek().is_some() && filled.all(is_comment);
    let changed: Vec<String> = lines
        .split('\n')
        .map(|line| {
            if blank(line) {
                line.to_string()
            } else if remove {
                let at = line.find('%').unwrap_or(0);
                let rest = &line[at + 1..];
                format!("{}{}", &line[..at], rest.strip_prefix(' ').unwrap_or(rest))
            } else {
                format!("% {line}")
            }
        })
        .collect();
    changed.join("\n")
}

/// Folders first, then files, both by name. Ids are paths from the project folder.
fn tree_items(files: &[PathBuf]) -> Vec<TreeItem> {
    fn level(files: &[&Path], depth: usize, prefix: &Path) -> Vec<TreeItem> {
        let mut folders: Vec<(String, Vec<&Path>)> = Vec::new();
        let mut items = Vec::new();
        for file in files {
            let mut parts = file.components().skip(depth);
            let Some(name) = parts.next() else { continue };
            let name = name.as_os_str().to_string_lossy().into_owned();
            if parts.next().is_none() {
                items.push(TreeItem::new(file.to_string_lossy().into_owned(), name));
            } else if let Some(folder) = folders.iter_mut().find(|folder| folder.0 == name) {
                folder.1.push(file);
            } else {
                folders.push((name, vec![file]));
            }
        }
        folders
            .into_iter()
            .map(|(name, inside)| {
                let path = prefix.join(&name);
                TreeItem::new(path.to_string_lossy().into_owned(), name).children(level(&inside, depth + 1, &path))
            })
            .chain(items)
            .collect()
    }
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    level(&files, 0, Path::new(""))
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would bring in GPUI's own `test` macro.
    use super::{Path, PathBuf, toggle_comments, tree_items};

    #[test]
    fn comments_toggle_there_and_back() {
        let text = "one\n\n  two";
        let commented = toggle_comments(text);
        assert_eq!(commented, "% one\n\n%   two");
        assert_eq!(toggle_comments(&commented), text);
        assert_eq!(toggle_comments("% a\nb"), "% % a\n% b", "a mixed block is commented as a whole");
    }

    #[test]
    fn the_tree_lists_folders_first() {
        let files = ["a.tex", "z/deep/x.tex", "z/y.tex"].map(PathBuf::from);
        let items = tree_items(&files);
        assert_eq!(items.iter().map(|item| item.label.to_string()).collect::<Vec<_>>(), ["z", "a.tex"]);
        assert_eq!(items[0].children[0].children[0].id.as_str(), Path::new("z/deep/x.tex").to_str().unwrap());
    }
}
