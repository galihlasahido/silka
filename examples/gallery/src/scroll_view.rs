//! Demo page: **scroll_view** (`KOMPONEN.md` Tier 1).
//!
//! `KOMPONEN.md` calls scrolling "the earliest native-feel differentiator a user
//! notices" — and that feel is the one thing no unit test can prove. Hence this
//! page: every row of the table below is something that must **feel right in
//! the hand**, not merely be green in CI.
//!
//! | What it proves | How to try it in the window |
//! |---|---|
//! | macOS-style rubber banding | Scroll past the top/bottom edge: the content stretches with growing resistance, then springs back |
//! | The OS's own momentum | Fling with two fingers on the trackpad: the inertial tail is macOS's, not multiplied by us |
//! | Fling → spring handoff | Fling until it hits the edge: the bounce **continues the velocity** of the fling (§3.5) |
//! | Smooth mouse wheel | One wheel click glides on a spring, it does not jump |
//! | Auto-hiding overlay scrollbar | The bar appears while scrolling, then fades on its own once things settle |
//! | Scrollbar widens on hover | Bring the cursor near the right edge: the bar widens on a spring, and its track appears with it |
//! | Dragging the thumb | Drag the bar directly: the content follows instantly, with no animation |
//! | Full keyboard support + focus ring | Tab to the list, then ↑ ↓ PageUp/PageDown Home/End; the focus ring is visible |
//! | Scroll-to | The "To the top"/"Middle"/"To the bottom" buttons |
//! | Both presets & dark mode | `--preset tailwind`, `--appearance dark` |
//! | AccessKit nodes | VoiceOver says "scroll view" along with its position as a percentage |
//! | Reduced motion | Turn on "Reduce motion" in the OS: scrolling **ends up in the same place**, only the glide goes away |
//!
//! What is **absent** from this file: hand-assembled `Scene`s, layout
//! arithmetic, and color numbers. Everything is a token (§2.6, §2.7).

use silka_core::app::{component, BuildCtx, ScaleFactor};
use silka_core::signals::{use_signal, Signal};
use silka_core::tree::{CrossAlign, MainAlign};
use silka_core::view::{column, expanded, row, View};
use silka_paint::Insets;
use silka_text::FontWeight;
use silka_theme::Theme;
use silka_widgets::{active_fonts, button, button_variant, scroll_view, text, ButtonVariant};

/// The page title.
pub const TITLE: &str = "Scroll view";
/// The list's name for screen readers — and the anchor the tests look for.
pub const LIST_NAME: &str = "Transaction list";
/// How many rows are in the list.
pub const ROW: usize = 40;

/// The scroll-to-top button.
pub const TOP_BUTTON: &str = "To the top";
/// The scroll-to-middle button.
pub const MIDDLE_BUTTON: &str = "Middle";
/// The scroll-to-bottom button.
pub const BOTTOM_BUTTON: &str = "To the bottom";

/// The view tree for the whole page — this is what gets handed to
/// `run_app_with`.
pub fn page(cx: &BuildCtx) -> View {
    let t: Theme = cx.expect_env::<Signal<Theme>>().get();
    // Text is rasterized at the real screen resolution (§3.3).
    let dpi: ScaleFactor = cx.expect_env::<Signal<ScaleFactor>>().get();
    active_fonts().set_scale_factor(dpi.get());

    // The position **owned by the application**: only the scroll-to buttons
    // write it. The mouse wheel and trackpad never touch it — the day-to-day
    // scroll position belongs to the node, and that is what prevents the
    // "controlled component" bug that throws the user back to the top every
    // time a signal changes.
    let destination = use_signal(|| 0.0f32);

    column([
        crate::header::opener(
            cx,
            &t,
            TITLE,
            "Scroll past the end: the content stretches, getting heavier as \
                 it goes, then springs back — the macOS rubber band. Trackpad \
                 momentum arrives from the OS as it is; all we do is the bounce, \
                 and that bounce continues the velocity of the throw.",
        ),
        View::from(expanded(list(&t, destination))),
        control_panel(&t, destination),
        View::from(
            text("Keyboard: Tab to the list, then ↑ ↓ · Page Up/Down · Home/End · Space.")
                .size(t.typography.body_size)
                .color(t.color.tertiary_label)
                .single_line(),
        ),
    ])
    .spacing(t.space(4.0))
    .main(MainAlign::Start)
    .cross(CrossAlign::Stretch)
    .padding(Insets::all(t.space(5.0)))
    .into()
}

/// The list viewport: **the only place `destination` is read**, so pressing a
/// scroll-to button rebuilds just this section (§2.5).
fn list(t: &Theme, destination: Signal<f32>) -> View {
    let theme = *t;
    component("list", move |cx| {
        let t: Theme = cx.env::<Signal<Theme>>().map(|s| s.get()).unwrap_or(theme);
        // Stretched, so the stripes and the amounts reach the far edge.
        let content = column((0..ROW).map(|i| demo_row(&t, i))).cross(CrossAlign::Stretch);

        // The scroll axis **must** be bounded (the same rule as Flutter's);
        // the page does that by giving this component the leftover height.
        scroll_view(content)
            .label(LIST_NAME)
            .scroll(destination.get())
            .background(t.color.surface_sunken)
            .corners(t.corners(t.radius.md))
            .border(t.space(0.25), t.color.separator)
            .into()
    })
}

/// One list row — striped so that scrolling is visibly moving.
fn demo_row(t: &Theme, i: usize) -> View {
    let even = i % 2 == 0;
    let background = if even {
        t.color.surface
    } else {
        t.color.surface_hover
    };
    let left = text(format!("Transaction #{:02}", i + 1))
        .size(t.typography.body_size)
        .color(t.color.label)
        .single_line();
    let right = text(format!("Rp {}.000", (i + 1) * 125))
        .size(t.typography.body_size)
        .weight(FontWeight::MEDIUM)
        .color(t.color.secondary_label)
        .single_line();

    row([View::from(left), View::from(right)])
        .key(i as i64)
        .main(MainAlign::SpaceBetween)
        .cross(CrossAlign::Center)
        .padding(Insets::symmetric(t.space(4.0), t.space(1.5)))
        .background(background)
        .into()
}

/// The three scroll-to buttons.
///
/// The value written is an **absolute position**; the container clamps it to
/// the maximum scroll itself, so this page need not know how tall the content
/// turns out to be once the text is laid out.
fn control_panel(t: &Theme, destination: Signal<f32>) -> View {
    row([
        View::from(
            button_variant(TOP_BUTTON, ButtonVariant::Secondary)
                .on_press(move || destination.set(0.0)),
        ),
        View::from(
            button_variant(MIDDLE_BUTTON, ButtonVariant::Secondary)
                // Half the content height; the container clamps the rest.
                .on_press(move || destination.set(ROW as f32 * 24.0)),
        ),
        View::from(button(BOTTOM_BUTTON).on_press(move || destination.set(f32::MAX))),
    ])
    .spacing(t.space(3.0))
    .cross(CrossAlign::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use silka_core::access::{AccessActions, AccessRole};
    use silka_core::app::AppRuntime;
    use silka_core::input::{
        Event, KeyCode, KeyEvent, Modifiers, NamedKey, PointerButton, PointerEvent, PointerId,
        PointerPhase, ScrollDelta, ScrollEvent, ScrollPhase,
    };
    use silka_core::scheduler::Dirty;
    use silka_paint::{Point, Rect, Size};
    use silka_platform::headless_app;
    use silka_theme::{Appearance, Preset};
    use silka_widgets::scroll_view::{nodes, ScrollView};
    use std::time::{Duration, Instant};

    const VIEWPORT: Size = Size::new(900.0, 700.0);

    /// A headless app assembled **exactly the way `run_app_with` does it**.
    fn ui(theme: Theme) -> AppRuntime {
        headless_app(theme, page).sized(VIEWPORT.width, VIEWPORT.height)
    }

    /// One complete frame, animation tick included — the same order as the
    /// shell (`silka_platform::run_app_with`).
    fn frame(ui: &mut AppRuntime, time: Instant) -> Dirty {
        let dirty = ui.animate_at(time, silka_widgets::advance);
        ui.frame();
        dirty
    }

    /// Pump frames until the app is genuinely **idle** — not merely until the
    /// springs stop.
    ///
    /// The difference matters: after scrolling settles there is still the
    /// scrollbar's auto-hide countdown asking for frames, and the "render only
    /// when dirty" promise (§3.5) is only proven once *that* ends too.
    fn finish(ui: &mut AppRuntime) {
        let mut time = Instant::now();
        for _ in 0..600 {
            time += Duration::from_millis(16);
            frame(ui, time);
            if ui.is_idle() {
                return;
            }
        }
        panic!("the page never stops animating");
    }

    fn scroll_node(ui: &AppRuntime) -> &ScrollView {
        let id = *nodes(ui.tree())
            .first()
            .expect("there is a scroll_view on the page");
        ui.tree().node_ref::<ScrollView>(id).expect("scroll node")
    }

    fn bounds(ui: &AppRuntime, label: &str) -> Rect {
        let tree = ui.access_tree();
        tree.find_label(label)
            .unwrap_or_else(|| panic!("no node labelled {label:?}:\n{}", tree.dump()))
            .bounds
    }

    fn wheel(ui: &mut AppRuntime, point: Point, dy: f32) {
        ui.dispatch(&Event::Scroll(ScrollEvent {
            id: PointerId::MOUSE,
            position: point,
            delta: ScrollDelta::Lines { x: 0.0, y: dy },
            phase: ScrollPhase::Wheel,
            modifiers: Modifiers::NONE,
            time: Duration::ZERO,
        }));
    }

    fn click(ui: &mut AppRuntime, point: Point) {
        for e in [
            PointerEvent::new(PointerPhase::Move, point, Duration::ZERO),
            PointerEvent::new(PointerPhase::Down, point, Duration::from_millis(8))
                .button(PointerButton::Primary),
            PointerEvent::new(PointerPhase::Up, point, Duration::from_millis(60))
                .button(PointerButton::Primary),
        ] {
            ui.dispatch(&Event::Pointer(e));
        }
    }

    #[test]
    fn the_page_has_a_list_that_can_be_scrolled_and_announced() {
        let mut ui = ui(Theme::cupertino(Appearance::Dark));
        ui.frame();

        let tree = ui.access_tree();
        let e = tree
            .find_label(LIST_NAME)
            .unwrap_or_else(|| panic!("{}", tree.dump()));
        assert_eq!(e.node.role, AccessRole::ScrollView);
        assert!(e.node.actions.contains(AccessActions::SCROLL));
        assert!(e.node.actions.contains(AccessActions::FOCUS));
        assert_eq!(e.node.value.as_deref(), Some("0%"));

        let scroll = scroll_node(&ui);
        assert!(
            scroll.content() > scroll.extent(),
            "the content must be taller than its window: {scroll:?}"
        );
        assert!(scroll.thumb().is_some(), "the scrollbar has a thumb");
        assert!(ui.is_idle(), "an idle page leaves no work behind");
    }

    #[test]
    fn the_mouse_wheel_scrolls_the_list_on_a_spring() {
        let mut ui = ui(Theme::cupertino(Appearance::Light));
        ui.frame();
        let center = bounds(&ui, LIST_NAME).center();

        wheel(&mut ui, center, -3.0);
        assert!(!ui.is_idle(), "scrolling schedules a frame");

        // Two frames: the first has a `dt` of zero (the animation clock has
        // only just started, see `AnimationDriver::begin_frame`), the second
        // actually advances. Moving but not yet arrived — that is the
        // difference between a spring and a jump.
        let time = Instant::now();
        frame(&mut ui, time);
        frame(&mut ui, time + Duration::from_millis(16));
        let half = scroll_node(&ui).offset();
        assert!(half > 0.0, "it must start moving");
        assert!(half < scroll_node(&ui).target());

        finish(&mut ui);
        assert!(scroll_node(&ui).offset() > 0.0);
        assert_eq!(scroll_node(&ui).offset(), scroll_node(&ui).target());

        // What a screen reader announces changes along with the pixels.
        let percent = ui
            .access_tree()
            .find_label(LIST_NAME)
            .and_then(|e| e.node.value.clone())
            .expect("the position is announced");
        assert_ne!(percent, "0%");
    }

    #[test]
    fn the_scroll_to_button_takes_the_list_to_its_end() {
        let mut ui = ui(Theme::tailwind(Appearance::Dark));
        ui.frame();

        let point = bounds(&ui, BOTTOM_BUTTON).center();
        click(&mut ui, point);
        finish(&mut ui);
        let bottom = scroll_node(&ui);
        assert_eq!(
            bottom.offset(),
            bottom.max_scroll(),
            "it must land exactly at the bottom"
        );
        assert!(bottom.max_scroll() > 0.0);

        let point = bounds(&ui, TOP_BUTTON).center();
        click(&mut ui, point);
        finish(&mut ui);
        assert_eq!(scroll_node(&ui).offset(), 0.0);
    }

    #[test]
    fn the_keyboard_scrolls_without_a_mouse() {
        let mut ui = ui(Theme::cupertino(Appearance::Dark));
        ui.frame();

        // Tab until the list holds focus, then End takes it to the bottom.
        let id = *nodes(ui.tree()).first().expect("there is a scroll_view");
        for _ in 0..8 {
            if ui.router().focus().focused() == Some(id) {
                break;
            }
            ui.dispatch(&Event::Key(KeyEvent::pressed(
                KeyCode::Named(NamedKey::Tab),
                Duration::ZERO,
            )));
        }
        assert_eq!(
            ui.router().focus().focused(),
            Some(id),
            "the list must be reachable with Tab"
        );

        ui.dispatch(&Event::Key(KeyEvent::pressed(
            KeyCode::Named(NamedKey::End),
            Duration::from_millis(20),
        )));
        finish(&mut ui);
        let g = scroll_node(&ui);
        assert_eq!(g.offset(), g.max_scroll());
    }

    #[test]
    fn correct_in_both_presets_and_both_appearances() {
        for preset in Preset::ALL {
            for appearance in [Appearance::Light, Appearance::Dark] {
                let t = Theme::new(preset, appearance);
                let mut ui = ui(t);
                ui.frame();
                assert_eq!(ui.scene().clear_color(), t.color.background);

                // The list's background and corner shape come from tokens, and
                // that shape differs between presets (squircle vs arc).
                let background = ui
                    .scene()
                    .commands()
                    .iter()
                    .filter_map(|c| match c {
                        silka_paint::Command::Quad(q) if q.background == t.color.surface_sunken => {
                            Some(q.clone())
                        }
                        _ => None,
                    })
                    .next()
                    .unwrap_or_else(|| panic!("{preset:?}: the list background is not drawn"));
                assert_eq!(background.corners.style, t.radius.style);
                // The border is drawn on its own, above the content.
                let border = ui.scene().commands().iter().any(|c| {
                    matches!(c, silka_paint::Command::Quad(q) if q.rect == background.rect
                        && q.border_width > 0.0
                        && q.border_color == t.color.separator)
                });
                assert!(border, "{preset:?}: the list border is not drawn");
            }
        }
    }

    #[test]
    fn scrolling_with_a_trackpad_bounces_and_then_rests() {
        let mut ui = ui(Theme::cupertino(Appearance::Dark));
        ui.frame();
        let center = bounds(&ui, LIST_NAME).center();

        // A finger drags downward past the top edge: the content stretches.
        let mut router_time = 0u64;
        for phase in [
            ScrollPhase::Began,
            ScrollPhase::Changed,
            ScrollPhase::Changed,
        ] {
            router_time += 16;
            ui.dispatch(&Event::Scroll(ScrollEvent {
                id: PointerId::MOUSE,
                position: center,
                delta: ScrollDelta::Points { x: 0.0, y: 90.0 },
                phase,
                modifiers: Modifiers::NONE,
                time: Duration::from_millis(router_time),
            }));
        }
        assert!(
            scroll_node(&ui).is_overscrolled(),
            "it must stretch: {:?}",
            scroll_node(&ui)
        );

        // The finger lifts → the spring bounces, then genuinely stops.
        ui.dispatch(&Event::Scroll(ScrollEvent {
            id: PointerId::MOUSE,
            position: center,
            delta: ScrollDelta::Points { x: 0.0, y: 0.0 },
            phase: ScrollPhase::Ended,
            modifiers: Modifiers::NONE,
            time: Duration::from_millis(router_time + 16),
        }));
        finish(&mut ui);
        assert_eq!(scroll_node(&ui).offset(), 0.0);
        assert!(!scroll_node(&ui).is_overscrolled());
        assert!(
            ui.is_idle(),
            "once everything is at rest, the GPU may sleep"
        );
    }

    #[test]
    fn the_scrollbar_appears_while_scrolling_and_then_fades() {
        let mut ui = ui(Theme::cupertino(Appearance::Light));
        ui.frame();
        assert_eq!(scroll_node(&ui).bar_opacity(), 0.0);

        let center = bounds(&ui, LIST_NAME).center();
        wheel(&mut ui, center, -2.0);
        let mut time = Instant::now();
        for _ in 0..6 {
            time += Duration::from_millis(16);
            frame(&mut ui, time);
        }
        assert!(scroll_node(&ui).bar_opacity() > 0.0, "the bar must appear");

        // Left alone long enough: the bar fades on its own and the page
        // returns to idle.
        for _ in 0..200 {
            time += Duration::from_millis(16);
            frame(&mut ui, time);
        }
        assert_eq!(scroll_node(&ui).bar_opacity(), 0.0, "the bar must fade");
        assert!(ui.is_idle());
    }

    #[test]
    fn the_router_never_points_at_a_dead_node_after_a_rebuild() {
        // Pressing a scroll-to button rebuilds the list component; if the
        // node's identity did not survive, focus and scroll position would go
        // with it.
        let mut ui = ui(Theme::cupertino(Appearance::Dark));
        ui.frame();
        let before = *nodes(ui.tree()).first().expect("there is a scroll_view");

        let point = bounds(&ui, MIDDLE_BUTTON).center();
        click(&mut ui, point);
        finish(&mut ui);
        let after = *nodes(ui.tree()).first().expect("there is a scroll_view");
        assert_eq!(before, after, "the scroll node must survive rebuilds");
        assert!(scroll_node(&ui).offset() > 0.0);
    }
}
