//! The app's own look: paper on a desk, with one ink colour.

use std::borrow::Cow;

use gpui_kit::App;
use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};

pub fn init(cx: &mut App) {
    // The same writing font on Linux and Windows.
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/IBMPlexMono-SemiBold.ttf")),
    ];
    if let Err(problem) = cx.text_system().add_fonts(fonts) {
        eprintln!("The writing font could not be loaded: {problem}");
    }
    let registry = ThemeRegistry::global_mut(cx);
    registry.load_themes_from_str(include_str!("../assets/theme.json")).expect("the built-in theme is valid");
    let find = |name: &str| registry.themes().get(name).cloned();
    if let (Some(light), Some(dark)) = (find("Paper Light"), find("Paper Dark")) {
        let theme = Theme::global_mut(cx);
        theme.light_theme = light;
        theme.dark_theme = dark;
    }
}

pub fn set_dark(dark: bool, cx: &mut App) {
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
}
