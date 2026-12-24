//! The three dialogs that ask for something: new project, open from GitHub, publish.

use std::path::{Path, PathBuf};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    radio::RadioGroup,
    v_flex,
};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::app::{Workspace, blocking};
use crate::git;
use crate::templates::TEMPLATES;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    New,
    Clone,
    Publish,
}

pub struct Form {
    kind: Kind,
    workspace: WeakEntity<Workspace>,
    name: Entity<InputState>,
    /// The parent folder for a new project, or the project itself to publish.
    folder: PathBuf,
    choice: usize,
    busy: bool,
    error: Option<SharedString>,
    _enter: Subscription,
}

fn default_folder() -> PathBuf {
    dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("LaTeX")
}

/// A path as people read it, with `~` for the home folder.
pub fn friendly(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

/// The top of a template's first page, as it prints.
pub fn page(template: usize, width: f32, height: f32, cx: &App) -> Div {
    div()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .bg(white())
        .border_1()
        .border_color(cx.theme().border)
        .child(img(TEMPLATES[template].picture()).w(px(width)))
}

pub fn open(
    kind: Kind,
    project: Option<PathBuf>,
    choice: usize,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let suggested = project
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().replace(' ', "-"))
        .unwrap_or_default();
    let form = cx.new(|cx| {
        let name = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder(match kind {
                Kind::New => "My article",
                Kind::Clone => "owner/name or https://github.com/…",
                Kind::Publish => "my-article",
            });
            if kind == Kind::Publish { input.default_value(suggested) } else { input }
        });
        let _enter = cx.subscribe_in(&name, window, |form: &mut Form, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                form.submit(window, cx);
            }
        });
        Form {
            kind,
            workspace,
            name,
            folder: project.unwrap_or_else(default_folder),
            choice,
            busy: false,
            error: None,
            _enter,
        }
    });
    let title = match kind {
        Kind::New => "New project",
        Kind::Clone => "Open from GitHub",
        Kind::Publish => "Put this project on GitHub",
    };
    let first = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            form.read(cx).name.focus_handle(cx).focus(window, cx);
        }
        dialog.title(title).w(px(480.)).child(form.clone())
    });
}

impl Form {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name.read(cx).value().trim().to_string();
        let (kind, folder, choice) = (self.kind, self.folder.clone(), self.choice);
        self.busy = true;
        self.error = None;
        cx.notify();
        let work = blocking(move || match kind {
            Kind::New => TEMPLATES[choice].create(&folder, &name),
            Kind::Clone => git::clone(&name, &folder),
            // The first choice is private.
            Kind::Publish => git::publish(&folder, &name, choice == 0).map(PathBuf::from),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Some(Ok(path)) => {
                        window.close_dialog(cx);
                        let _ = this.workspace.update(cx, |workspace, cx| match kind {
                            Kind::Publish => workspace.published(&path.to_string_lossy(), window, cx),
                            _ => workspace.open_project(path, window, cx),
                        });
                    }
                    Some(Err(problem)) => this.error = Some(format!("{problem:#}").into()),
                    None => this.error = Some("Something went wrong. Try again.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.folder = path;
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let label = |text: &'static str| div().text_sm().font_weight(FontWeight::MEDIUM).child(text);
        let choices: Vec<String> = match self.kind {
            Kind::New => TEMPLATES.iter().map(|template| template.name.to_string()).collect(),
            Kind::Clone => Vec::new(),
            Kind::Publish => {
                vec!["Private: only you can see it".into(), "Public: anyone can read and copy it".into()]
            }
        };
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(label(if self.kind == Kind::Clone { "Repository" } else { "Name" }))
                    .child(Input::new(&self.name).disabled(self.busy)),
            )
            .when(!choices.is_empty(), |form| {
                form.child(
                    v_flex()
                        .gap_2()
                        .child(label(if self.kind == Kind::New { "Start with" } else { "Who can see it" }))
                        .child(
                            h_flex()
                                .items_start()
                                .justify_between()
                                .gap_4()
                                .child(
                                    v_flex()
                                        .gap_3()
                                        .child(
                                            RadioGroup::vertical("form-choice")
                                                .children(choices)
                                                .selected_index(Some(self.choice))
                                                .on_change(cx.listener(|this, choice: &usize, _, cx| {
                                                    this.choice = *choice;
                                                    cx.notify();
                                                })),
                                        )
                                        .when(self.kind == Kind::New, |side| {
                                            side.child(
                                                div()
                                                    .text_sm()
                                                    .text_color(muted)
                                                    .child(TEMPLATES[self.choice].about),
                                            )
                                        }),
                                )
                                .when(self.kind == Kind::New, |row| {
                                    row.child(page(self.choice, 180., 156., cx).flex_none())
                                }),
                        ),
                )
            })
            .when(self.kind != Kind::Publish, |form| {
                form.child(
                    v_flex().gap_1().child(label("Save in")).child(
                        h_flex()
                            .gap_2()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(friendly(&self.folder)),
                            )
                            .child(
                                Button::new("choose-folder")
                                    .label("Change…")
                                    .small()
                                    .outline()
                                    .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx))),
                            ),
                    ),
                )
            })
            .when_some(self.error.clone(), |form, error| {
                form.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("form-cancel")
                            .label("Cancel")
                            .outline()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("form-ok")
                            .label(match self.kind {
                                Kind::New => "Create",
                                Kind::Clone => "Open",
                                Kind::Publish => "Upload",
                            })
                            .primary()
                            .loading(self.busy)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}
