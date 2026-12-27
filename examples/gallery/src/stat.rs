//! Demo page: **stat** (`KOMPONEN.md` Tier 5).
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | A direction is a symbol first, a colour second | look at it in greyscale |
//! | Up is not always good | "Open complaints" rose, and that is red |
//! | One tile is one sentence | a screen reader reads label, figure and change together |
//!
//! ```text
//! cargo run -p silka-gallery -- --page stat --preset tailwind
//! ```

use silka_core::app::BuildCtx;
use silka_core::tree::CrossAlign;
use silka_core::view::{expanded, row, View};

use silka_widgets::{stat, BadgeTone, CardVariant, IconName, Trend};

use crate::header;

/// The page title.
pub const TITLE: &str = "Stat";

/// The paragraph under the title.
pub const CAPTION: &str = "One figure in a tile: what it is, how much, and \
    which way it is going. For a history use a line chart, for a value between \
    two limits a gauge.";

/// The view tree for the whole page.
pub fn page(cx: &BuildCtx) -> View {
    let t = header::start(cx);
    let tiles = |tiles: [silka_widgets::Stat; 3]| -> View {
        row(tiles.map(expanded))
            .spacing(t.space(3.0))
            .cross(CrossAlign::Stretch)
            .into()
    };
    header::page(
        cx,
        &t,
        TITLE,
        CAPTION,
        [
            tiles([
                stat("Revenue", "$12,400")
                    .change(Trend::Up, "8%")
                    .caption("against last month"),
                stat("New customers", "38")
                    .change(Trend::Down, "5")
                    .caption("against last month"),
                stat("Average order", "$326")
                    .change(Trend::Flat, "0%")
                    .caption("against last month"),
            ]),
            tiles([
                stat("Open complaints", "17")
                    .icon(IconName::Warning)
                    .change(Trend::Up, "3")
                    .tone(BadgeTone::Danger),
                stat("Next delivery", "Tuesday").icon(IconName::Calendar),
                stat("Without a tile", "1,204").variant(CardVariant::Ghost),
            ]),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_platform::headless_app;
    use silka_theme::Theme;

    #[test]
    fn a_tile_is_read_as_one_sentence() {
        let mut ui = headless_app(Theme::default(), page).sized(900.0, 600.0);
        ui.frame();
        let tree = ui.access_tree();
        assert!(tree
            .find_label("Revenue: $12,400, up 8%, against last month")
            .is_some());
        assert!(tree.find_label("$12,400").is_none(), "read twice");
    }
}
