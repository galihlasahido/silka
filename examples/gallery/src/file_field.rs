//! Demo page: **file field** (`KOMPONEN.md` Tier 2).
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | A long name does not push the button out | the second field |
//! | Removing the file keeps the focus on the row | choose, then remove by keyboard |
//!
//! The gallery puts an example name in; the page "File upload" opens the real
//! dialog.
//!
//! ```text
//! cargo run -p silka-gallery -- --page file-field
//! ```

use silka_core::app::BuildCtx;
use silka_core::signals::use_signal;
use silka_core::tree::BoxConstraints;
use silka_core::view::{column, constrained, View};
use silka_widgets::file_field;

use crate::header;

/// The page title.
pub const TITLE: &str = "File field";

/// The paragraph under the title.
pub const CAPTION: &str = "The name of a chosen file and a button to choose \
    one. The field asks and the application opens the system's dialog. Here the \
    button puts in an example.";

/// The file the button chooses.
pub const EXAMPLE: &str = "/home/ana/Documents/contract.pdf";

/// The view tree for the whole page.
pub fn page(cx: &BuildCtx) -> View {
    let t = header::start(cx);
    let path = use_signal(String::new);
    let fields = column([
        file_field(path.get())
            .label("Contract")
            .on_browse(move || path.set(EXAMPLE.into()))
            .on_clear(move || path.set(String::new())),
        file_field(
            "/tmp/A very long name that nobody would type but every camera produces 0001.png",
        )
        .label("Photo")
        .button_label("Replace…")
        .on_browse(|| {}),
        file_field("")
            .label("Signature")
            .disabled(true)
            .on_browse(|| {}),
    ])
    .spacing(t.space(3.0));
    header::page(
        cx,
        &t,
        TITLE,
        CAPTION,
        [column([constrained(BoxConstraints::width(420.0), fields)])
            .cross(silka_core::tree::CrossAlign::Start)
            .into()],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_platform::headless_app;
    use silka_theme::Theme;

    #[test]
    fn the_field_shows_the_name_without_its_folder() {
        let mut ui = headless_app(Theme::default(), |cx| {
            let chosen = use_signal(|| EXAMPLE.to_string());
            let _ = cx;
            file_field(chosen.get())
                .label("Contract")
                .on_browse(|| {})
                .on_clear(move || chosen.set(String::new()))
                .into()
        })
        .sized(420.0, 60.0);
        ui.frame();
        let tree = ui.access_tree();
        let field = tree.find_label("Contract").unwrap();
        assert_eq!(field.node.value.as_deref(), Some("contract.pdf"));
        let button = tree.find_label("Choose…").unwrap().bounds;
        assert!(button.max_x() <= 420.0 && button.size.height >= 44.0);
        assert!(tree.find_label("Remove file").is_some());
    }
}
