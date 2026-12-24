# LaTeX Editor

A simple desktop LaTeX editor for Linux and Windows. It shows the PDF beside the text and syncs each project with GitHub.

![The editor with an article and its PDF](docs/screenshot.png)

## Install

1. Download the file for your system from [Releases](https://github.com/ZAAFHachemrachid/latex-editor/releases) and unpack it.
2. Install LaTeX and Git:
   - **Windows:** `winget install MiKTeX.MiKTeX Git.Git`
   - **Arch Linux:** `sudo pacman -S texlive biber git`
   - **Ubuntu or Debian:** `sudo apt install texlive-full biber git`
3. Start `latex-editor`.

Windows may show a SmartScreen warning because the program is not signed. Choose **More info**, then **Run anyway**.

## What it does

- **Real LaTeX.** It runs pdfLaTeX, XeLaTeX or LuaLaTeX with biber, BibTeX and makeindex, so your packages work. Build files stay out of your project.
- **One or two columns.** A switch changes `\documentclass`. The article and thesis templates also have a file for each layout that share the same text.
- **Linked PDF.** Click the PDF to go to the source line. A green mark in the PDF margin follows your cursor, and Ctrl+J scrolls to it.
- **Suggestions.** Commands, environments, labels, citation keys and file names, including the ones you define.
- **Insert menu.** Figures, tables, equations, lists, code, algorithms and TikZ, with wide versions for two-column pages.

## GitHub

**Put on GitHub** creates a repository for the open project. It is private unless you choose public. After that, **Sync** saves, commits, receives and sends. Auto-sync does this every 5 minutes.

If the same lines changed on two computers, the app asks which version to use. Both versions stay in the Git history. The app never rebases or force-pushes.

The app has no login of its own and stores no password or token. It uses the login that Git already has. On Windows, Git opens the browser the first time. On Linux, run `gh auth login` once.

## Shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+S | Save, and compile if "Compile on save" is on |
| Ctrl+B or F5 | Compile |
| Ctrl+J | Show the current line in the PDF |
| Ctrl+Shift+S | Sync |
| Ctrl+\ | Show or hide the files and outline |
| Ctrl+/ | Comment or uncomment |
| Ctrl+F | Find and replace |

## Choosing the TeX engine

The app uses pdfLaTeX, or XeLaTeX when the document loads `fontspec`. To choose yourself, put this on the first line of the main file:

```latex
% !TEX program = lualatex
```

Documents cannot run programs: the app always compiles with `-no-shell-escape`. Packages that need it, such as `minted`, do not work. Use `listings` instead.

## Build from source

Install [Rust](https://rustup.rs), then run `cargo run --release`. On Ubuntu, first install the packages listed in [the build file](.github/workflows/build.yml).

`cargo test` runs the tests. The LaTeX tests are skipped when TeX is not installed.

## Licence

MIT. The writing font is [IBM Plex Mono](https://github.com/IBM/plex) under the [SIL Open Font License](assets/fonts/OFL.txt). The window is built with [GPUI Kit](https://github.com/longbridge/gpui-kit), and PDF pages are drawn by [hayro](https://github.com/LaurenzV/hayro).
