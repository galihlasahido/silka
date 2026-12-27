//! Demo page: **drag and drop** (`KOMPONEN.md` Tier 6).
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | The preview is above everything | drag a card from one column to another |
//! | Targets answer while something is over them | the column lights up |
//! | Escape puts it back | hold a card and press Escape |
//! | It works without a mouse | focus a card, Space, Tab to another column, Space |
//!
//! ```text
//! cargo run -p silka-gallery -- --page drag-drop
//! ```

use silka_core::app::BuildCtx;
use silka_core::signals::{use_signal, Signal};
use silka_core::tree::CrossAlign;
use silka_core::view::{column, div, expanded, row, View};
use silka_theme::{ColorToken, RadiusToken, SpaceToken};
use silka_widgets::{
    drag_layer, drag_source, drop_target, text, use_drag_state, DragItem, DragState, DropPhase,
};

use crate::header;

/// The page title.
pub const TITLE: &str = "Drag and drop";

/// The paragraph under the title.
pub const CAPTION: &str = "Pick a card up and let it go in another column. \
    Escape puts it back. With the keyboard: Space picks up, Tab goes to the next \
    column, Space lets go.";

/// The columns, in order.
pub const COLUMNS: [&str; 3] = ["To do", "Doing", "Done"];

const TASKS: [(&str, usize); 5] = [
    ("Write the invoice", 0),
    ("Call the printer", 0),
    ("Order paper", 0),
    ("Check the stock", 1),
    ("Pay the rent", 2),
];

/// What a card carries: which task it is.
struct Task(usize);

/// The view tree for the whole page.
pub fn page(cx: &BuildCtx) -> View {
    let t = header::start(cx);
    let drag = use_drag_state();
    let place = use_signal(|| TASKS.map(|t| t.1));
    let over = use_signal(|| None);
    let columns = (0..COLUMNS.len()).map(|i| expanded(lane(&drag, place, over, i)));
    let board = row(columns).spacing(t.space(3.0));
    drag_layer(&drag, header::page(cx, &t, TITLE, CAPTION, [board.into()]))
}

fn lane(
    drag: &DragState,
    place: Signal<[usize; 5]>,
    over: Signal<Option<usize>>,
    index: usize,
) -> View {
    let mut cards: Vec<View> = vec![text(COLUMNS[index])
        .font_semibold()
        .text_color(ColorToken::Label)
        .into()];
    for (task, (name, _)) in TASKS.iter().enumerate() {
        if place.get()[task] != index {
            continue;
        }
        let card = div()
            .p(SpaceToken::S3)
            .bg(ColorToken::SurfaceElevated)
            .rounded(RadiusToken::Md)
            .shadow_sm()
            .child(text(*name).text_color(ColorToken::Label));
        cards.push(
            drag_source(drag, DragItem::new(Task(task)).label(*name), card)
                .key(task as i64)
                .into(),
        );
    }
    let lit = over.get() == Some(index);
    let panel = div()
        .p(SpaceToken::S3)
        .gap_token(SpaceToken::S2)
        .rounded(RadiusToken::Lg)
        .bg(if lit {
            ColorToken::AccentMuted
        } else {
            ColorToken::SurfaceSunken
        })
        .children(cards)
        .child(silka_core::view::fixed(1.0, 80.0));
    drop_target::<Task>(column([panel]).cross(CrossAlign::Stretch))
        .on_drag(move |e| match e.phase {
            DropPhase::Enter => over.set(Some(index)),
            DropPhase::Move => {}
            DropPhase::Leave => over.set(None),
            DropPhase::Drop => {
                over.set(None);
                place.update(|p| p[e.payload.0] = index);
            }
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::app::AppRuntime;
    use silka_core::input::{
        Event, KeyCode, KeyEvent, NamedKey, PointerButton, PointerEvent, PointerPhase,
    };
    use silka_paint::Point;
    use silka_platform::headless_app;
    use silka_theme::Theme;
    use std::time::Duration;

    fn at(ui: &AppRuntime, label: &str) -> Point {
        ui.access_tree()
            .find_label(label)
            .expect(label)
            .bounds
            .center()
    }

    #[test]
    fn a_card_can_be_moved_with_the_pointer_and_with_the_keyboard() {
        let mut ui = headless_app(Theme::default(), page).sized(900.0, 600.0);
        ui.frame();
        let from = at(&ui, "Order paper");
        let doing = Point::new(at(&ui, "Check the stock").x, from.y);
        for (phase, p) in [
            (PointerPhase::Down, from),
            (PointerPhase::Move, Point::new(from.x + 9.0, from.y)),
            (PointerPhase::Move, doing),
            (PointerPhase::Up, doing),
        ] {
            let e = PointerEvent::new(phase, p, Duration::ZERO).button(PointerButton::Primary);
            ui.dispatch(&Event::Pointer(e));
            ui.frame();
        }
        let after = at(&ui, "Order paper");
        assert!((after.x - doing.x).abs() < 40.0, "{after:?}");

        // It has the focus of its press no longer: it is a new card in a new
        // column. Tab to the first card and carry that one.
        for key in [
            NamedKey::Tab,
            NamedKey::Space,
            NamedKey::Tab,
            NamedKey::Space,
        ] {
            ui.dispatch(&Event::Key(KeyEvent::pressed(
                KeyCode::Named(key),
                Duration::ZERO,
            )));
            ui.frame();
        }
        let moved = at(&ui, "Write the invoice");
        assert!((moved.x - doing.x).abs() < 40.0, "{moved:?}");
    }
}
