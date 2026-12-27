//! Node-level tests for `scroll_view`: scrolling, physics, scrollbar, keyboard,
//! a11y, and both presets.
//!
//! Everything runs without a GPU and without the system clock — time comes in
//! through [`Tick::manual`] and event timestamps, so the results are
//! deterministic in CI (REKOMENDASI §9.5).

use super::*;
use silka_core::access::AccessActions;
use silka_core::animation::Motion;
use silka_core::input::{
    Event, InputRouter, KeyCode, KeyEvent, Modifiers, NamedKey, PointerButton, PointerEvent,
    PointerId, PointerPhase, Response, ScrollDelta, ScrollEvent,
};
use silka_core::tree::RenderTree;
use silka_core::view::{column, fixed, reconcile};
use silka_paint::{Command, Point, Scene, Size};
use silka_theme::{Appearance, Preset, Theme};
use std::time::Duration;

const SPACE: Size = Size::new(320.0, 400.0);
/// Content three times taller than its container.
const CONTENT_HEIGHT: f32 = 1200.0;
const FRAME: Duration = Duration::from_millis(16);

fn theme() -> Theme {
    Theme::cupertino(Appearance::Dark)
}

fn sample_tree(view: impl Into<View>) -> RenderTree {
    let mut tree = RenderTree::new();
    reconcile(&mut tree, view);
    tree.layout(BoxConstraints::tight(SPACE));
    tree
}

/// The standard tree: one window-height `scroll_view` holding a long column.
fn scroll_tree(t: &Theme) -> RenderTree {
    sample_tree(scroll_view_in(t, fixed(320.0, CONTENT_HEIGHT)))
}

fn id(tree: &RenderTree) -> NodeId {
    *nodes(tree).first().expect("scroll_view is in the tree")
}

fn sv(tree: &RenderTree) -> &ScrollView {
    tree.node_ref::<ScrollView>(id(tree)).expect("scroll node")
}

fn content(tree: &RenderTree) -> NodeId {
    tree.children(id(tree))[0]
}

/// A single scroll event at the centre of the container.
fn scroll_by(
    tree: &mut RenderTree,
    router: &mut InputRouter,
    dy: f32,
    phase: ScrollPhase,
    ms: u64,
) -> Response {
    let e = ScrollEvent {
        id: PointerId::MOUSE,
        position: Point::new(100.0, 200.0),
        delta: ScrollDelta::Points { x: 0.0, y: dy },
        phase,
        modifiers: Modifiers::NONE,
        time: Duration::from_millis(ms),
    };
    let result = router.dispatch(tree, &Event::Scroll(e));
    tree.flush_layout();
    result
}

/// Advance the animation by `frames` frames; return the last dirty reason.
fn forward(tree: &mut RenderTree, frames: usize, motion: Motion) -> Dirty {
    let mut dirty = Dirty::NONE;
    for _ in 0..frames {
        let tick = Tick::manual(FRAME, motion);
        dirty = advance(tree, &tick);
        tree.flush_layout();
    }
    dirty
}

/// Advance until every spring settles (with a guard so the test cannot hang).
fn finish(tree: &mut RenderTree) {
    for _ in 0..600 {
        if !is_animating(tree) {
            return;
        }
        forward(tree, 1, Motion::Full);
    }
    panic!("the scroll never settles: {:?}", sv(tree));
}

// ---------------------------------------------------------------------------
// Basic scrolling
// ---------------------------------------------------------------------------

#[test]
fn wheel_scrolls_on_a_spring_and_the_content_really_moves() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();
    assert_eq!(sv(&tree).max_scroll(), CONTENT_HEIGHT - SPACE.height);
    assert_eq!(tree.offset(content(&tree)), Point::ZERO);

    let result = scroll_by(&mut tree, &mut router, -120.0, ScrollPhase::Wheel, 0);
    assert!(result.handled, "a scrollable container owns this event");
    assert!(result.dirty.contains(Dirty::ANIMATION), "wheel = spring");
    assert_eq!(sv(&tree).target(), 120.0);

    // A spring, not a jump: one frame does not reach the target.
    forward(&mut tree, 1, Motion::Full);
    let half = sv(&tree).offset();
    assert!(half > 0.0 && half < 120.0, "must glide, not jump: {half}");

    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 120.0);
    assert_eq!(tree.offset(content(&tree)), Point::new(0.0, -120.0));
    assert!((sv(&tree).progress() - 120.0 / 800.0).abs() < 1e-4);
}

#[test]
fn content_that_fits_does_not_swallow_scrolling() {
    let t = theme();
    // Content shorter than the container: nothing to scroll, and the event
    // must **bubble** so the container above it gets its turn.
    let mut tree = sample_tree(scroll_view_in(&t, fixed(320.0, 100.0)));
    let mut router = InputRouter::new();
    assert!(!sv(&tree).can_scroll());

    let result = scroll_by(&mut tree, &mut router, -120.0, ScrollPhase::Wheel, 0);
    assert!(!result.handled, "must not be swallowed silently");
    assert_eq!(sv(&tree).offset(), 0.0);
    assert!(sv(&tree).thumb().is_none(), "there is no scrollbar at all");
}

#[test]
fn at_the_bottom_limit_the_container_above_takes_over() {
    let t = theme();
    let mut tree = sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)));
    let mut router = InputRouter::new();

    // Get to the bottom first.
    scroll_by(&mut tree, &mut router, -5000.0, ScrollPhase::Wheel, 0);
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 800.0);

    // Another wheel tick the same way: already pinned, so it is not claimed.
    let result = scroll_by(&mut tree, &mut router, -120.0, ScrollPhase::Wheel, 100);
    assert!(
        !result.handled,
        "the wheel must be able to chain at the end"
    );
}

#[test]
fn scroll_is_clamped_when_the_content_shrinks() {
    let t = theme();
    let mut tree = RenderTree::new();
    reconcile(&mut tree, scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)));
    tree.layout(BoxConstraints::tight(SPACE));
    let mut router = InputRouter::new();
    scroll_by(&mut tree, &mut router, -5000.0, ScrollPhase::Wheel, 0);
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 800.0);

    // The content shrinks to 500pt: maximum scroll is down to 100pt.
    reconcile(&mut tree, scroll_view_in(&t, fixed(320.0, 500.0)));
    tree.flush_layout();
    assert_eq!(sv(&tree).max_scroll(), 100.0);
    assert!(
        sv(&tree).offset() <= 100.0,
        "there must be no empty space at the bottom: {:?}",
        sv(&tree)
    );
}

// ---------------------------------------------------------------------------
// Rubber band & momentum
// ---------------------------------------------------------------------------

#[test]
fn gesture_past_the_edge_stretches_then_bounces_back() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();

    scroll_by(&mut tree, &mut router, 200.0, ScrollPhase::Began, 0);
    scroll_by(&mut tree, &mut router, 200.0, ScrollPhase::Changed, 16);
    let stretched = sv(&tree).offset();
    assert!(
        stretched < 0.0,
        "the content must stretch past the top edge: {stretched}"
    );
    assert!(
        stretched > -400.0 * RUBBER_BAND,
        "the stretch must be damped, not 1:1: {stretched}"
    );
    assert!(sv(&tree).is_overscrolled());
    // While the finger is down there is no animation: the content sits exactly
    // under it.
    assert!(!sv(&tree).is_animating() || sv(&tree).target() == stretched);

    scroll_by(&mut tree, &mut router, 0.0, ScrollPhase::Ended, 32);
    assert_eq!(sv(&tree).target(), 0.0, "the bounce heads for the edge");
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 0.0);
    assert!(!sv(&tree).is_overscrolled());
}

#[test]
fn rubber_band_can_be_disabled() {
    let t = theme();
    let mut tree = sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).no_rubber_band());
    let mut router = InputRouter::new();

    scroll_by(&mut tree, &mut router, 200.0, ScrollPhase::Began, 0);
    assert_eq!(
        sv(&tree).offset(),
        0.0,
        "no rubber band = rigid at the edge"
    );
}

#[test]
fn os_momentum_is_used_as_is_and_bounces_with_its_velocity() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();

    // The OS inertia tail scrolls all the way to the end, then stretches with
    // damping — its deltas are used as-is; there is no second fling of our own.
    scroll_by(&mut tree, &mut router, -900.0, ScrollPhase::Momentum, 0);
    let stretched = sv(&tree).offset();
    assert!(stretched > 800.0, "must stretch past the edge: {stretched}");
    assert!(
        stretched < 800.0 + SPACE.height * RUBBER_BAND,
        "the stretch is damped, not 1:1: {stretched}"
    );
    assert_eq!(
        sv(&tree).target(),
        stretched,
        "while momentum packets keep coming, the content follows the OS — no bounce yet"
    );

    // …then one more momentum packet after the impact: this is where the
    // bounce is born, carrying the velocity inherited from that tail.
    let result = scroll_by(&mut tree, &mut router, -100.0, ScrollPhase::Momentum, 16);
    assert!(result.handled);
    assert_eq!(
        sv(&tree).target(),
        800.0,
        "its destination is still the edge"
    );
    assert!(
        sv(&tree).is_animating(),
        "there must be a bounce: {:?}",
        sv(&tree)
    );

    forward(&mut tree, 1, Motion::Full);
    assert!(
        sv(&tree).offset() > 800.0,
        "the spring carries its velocity, it does not jump home: {:?}",
        sv(&tree)
    );
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 800.0);
}

// ---------------------------------------------------------------------------
// Keyboard & focus
// ---------------------------------------------------------------------------

fn press(tree: &mut RenderTree, router: &mut InputRouter, key: NamedKey, ms: u64) -> Response {
    let result = router.dispatch(
        tree,
        &Event::Key(KeyEvent::pressed(
            KeyCode::Named(key),
            Duration::from_millis(ms),
        )),
    );
    tree.flush_layout();
    result
}

#[test]
fn keyboard_scrolls_fully_after_tab() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();

    // Tab lands on the scroll container: it is the only focusable thing here.
    press(&mut tree, &mut router, NamedKey::Tab, 0);
    assert_eq!(router.focus().focused(), Some(id(&tree)));

    let row = sv(&tree).line_height;
    press(&mut tree, &mut router, NamedKey::ArrowDown, 10);
    assert!((sv(&tree).target() - row).abs() < 1e-3, "{:?}", sv(&tree));

    press(&mut tree, &mut router, NamedKey::PageDown, 20);
    assert!(sv(&tree).target() > row * 2.0);

    press(&mut tree, &mut router, NamedKey::End, 30);
    assert_eq!(sv(&tree).target(), 800.0);

    press(&mut tree, &mut router, NamedKey::Home, 40);
    assert_eq!(sv(&tree).target(), 0.0);
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 0.0);

    // Horizontal arrows do not apply in a vertical container — let them bubble.
    let result = press(&mut tree, &mut router, NamedKey::ArrowRight, 50);
    assert!(!result.handled);
}

#[test]
fn container_whose_content_fits_is_not_a_tab_stop() {
    let t = theme();
    let mut tree = sample_tree(scroll_view_in(&t, fixed(320.0, 100.0)));
    let mut router = InputRouter::new();
    press(&mut tree, &mut router, NamedKey::Tab, 0);
    assert_eq!(
        router.focus().focused(),
        None,
        "there is nothing the keyboard can do there"
    );
}

#[test]
fn focus_ring_is_drawn_when_focused() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();

    let ring = |tree: &mut RenderTree| -> usize {
        let mut scene = Scene::new(t.color.background);
        tree.paint_into(&mut scene);
        scene
            .commands()
            .iter()
            .filter(|c| {
                matches!(c, Command::Quad(q)
                    if q.border_width > 0.0 && q.border_color == t.color.focus_ring)
            })
            .count()
    };
    assert_eq!(ring(&mut tree), 0);

    press(&mut tree, &mut router, NamedKey::Tab, 0);
    tree.mark_needs_paint(id(&tree));
    assert_eq!(ring(&mut tree), 1, "the focus ring must be visible (DoD)");
}

// ---------------------------------------------------------------------------
// Scrollbar
// ---------------------------------------------------------------------------

#[test]
fn scrollbar_appears_while_scrolling_then_fades_by_itself() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();
    assert_eq!(sv(&tree).bar_opacity(), 0.0, "idle = invisible");

    scroll_by(&mut tree, &mut router, -120.0, ScrollPhase::Wheel, 0);
    forward(&mut tree, 6, Motion::Full);
    assert!(
        sv(&tree).bar_opacity() > 0.0,
        "the scrollbar must appear while scrolling"
    );

    // The auto-hide countdown runs on frames, not on a timer: while it is
    // still counting, `advance` keeps asking for the next frame.
    let mut old_visible = 0;
    for _ in 0..40 {
        let dirty = forward(&mut tree, 1, Motion::Full);
        if sv(&tree).bar_opacity() > 0.0 {
            old_visible += 1;
            assert!(
                dirty.contains(Dirty::ANIMATION),
                "the countdown must request the next frame"
            );
        }
    }
    assert!(old_visible > 10, "fades too early");

    // Past the auto-hide threshold it is genuinely gone, and nothing is asking
    // for frames any more.
    for _ in 0..200 {
        forward(&mut tree, 1, Motion::Full);
    }
    assert_eq!(sv(&tree).bar_opacity(), 0.0);
    assert_eq!(
        forward(&mut tree, 1, Motion::Full),
        Dirty::NONE,
        "the GPU sleeps"
    );
}

#[test]
fn scrollbar_always_is_always_visible_and_hidden_never_is() {
    let t = theme();
    let always =
        sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).scrollbar(Scrollbar::Always));
    assert_eq!(sv(&always).bar_opacity(), 1.0);

    let mut hidden = sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).no_scrollbar());
    assert_eq!(sv(&hidden).bar_opacity(), 0.0);
    let mut router = InputRouter::new();
    scroll_by(&mut hidden, &mut router, -120.0, ScrollPhase::Wheel, 0);
    forward(&mut hidden, 10, Motion::Full);
    assert_eq!(sv(&hidden).bar_opacity(), 0.0);
    // Still scrollable: this is about appearance, not capability.
    assert!(sv(&hidden).target() > 0.0);
}

#[test]
fn thumb_can_be_dragged_directly() {
    let t = theme();
    let mut tree =
        sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).scrollbar(Scrollbar::Always));
    let mut router = InputRouter::new();

    let t0 = sv(&tree).thumb().expect("there is a thumb");
    let x = SPACE.width - 6.0;
    let hold = Point::new(x, t0.offset + 10.0);
    let result = router.dispatch(
        &mut tree,
        &Event::Pointer(
            PointerEvent::new(PointerPhase::Down, hold, Duration::ZERO)
                .button(PointerButton::Primary),
        ),
    );
    assert!(
        result.handled,
        "a press on the thumb belongs to the scrollbar"
    );
    assert_eq!(router.capture_of(PointerId::MOUSE), Some(id(&tree)));

    let pull = Point::new(x, t0.offset + 110.0);
    router.dispatch(
        &mut tree,
        &Event::Pointer(PointerEvent::new(
            PointerPhase::Move,
            pull,
            Duration::from_millis(16),
        )),
    );
    tree.flush_layout();

    // Dragging the thumb 100pt must scroll the content by its share of that,
    // instantly (direct manipulation, not animation).
    let expected = physics::scroll_for_thumb(SPACE.height, CONTENT_HEIGHT, t0.offset + 100.0, 44.0);
    assert!(
        (sv(&tree).offset() - expected).abs() < 0.5,
        "{:?}",
        sv(&tree)
    );
    assert!(expected > 200.0, "the drag must have an effect: {expected}");

    router.dispatch(
        &mut tree,
        &Event::Pointer(
            PointerEvent::new(PointerPhase::Up, pull, Duration::from_millis(32))
                .button(PointerButton::Primary),
        ),
    );
    assert_eq!(router.capture_of(PointerId::MOUSE), None);
}

#[test]
fn scrollbar_touch_area_is_at_least_44pt_even_when_visually_thin() {
    let t = theme();
    let bar = ScrollbarStyle::from_theme(&t);
    assert!(bar.thickness < 12.0, "it is meant to look thin: {bar:?}");
    assert!(
        bar.hit_width() >= MIN_HIT_TARGET,
        "touch area {} < {MIN_HIT_TARGET}pt (HIG)",
        bar.hit_width()
    );

    // The thumb, too, is never shorter than the hit target, however long the
    // content gets.
    let tree = sample_tree(scroll_view_in(&t, fixed(320.0, 100_000.0)));
    let thumb = sv(&tree).thumb().expect("there is a thumb");
    assert!(thumb.length >= MIN_HIT_TARGET, "{thumb:?}");
}

#[test]
fn hover_on_the_track_widens_the_scrollbar_on_a_spring() {
    let t = theme();
    let mut tree =
        sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).scrollbar(Scrollbar::Always));
    let mut router = InputRouter::new();
    let thickness = |tree: &RenderTree| {
        let thumb = sv(tree).thumb().expect("there is a thumb");
        sv(tree).thumb_rect(thumb).size.width
    };
    let idle = thickness(&tree);

    router.dispatch(
        &mut tree,
        &Event::Pointer(PointerEvent::new(
            PointerPhase::Move,
            Point::new(SPACE.width - 4.0, 30.0),
            Duration::ZERO,
        )),
    );
    // A spring, not a jump: widening takes a few frames.
    assert_eq!(thickness(&tree), idle, "no frame has passed yet");
    forward(&mut tree, 1, Motion::Full);
    assert!(thickness(&tree) > idle, "must widen gradually");
    finish(&mut tree);
    assert!((thickness(&tree) - ScrollbarStyle::from_theme(&t).thickness_hover).abs() < 0.1);
}

// ---------------------------------------------------------------------------
// Token, preset, dark mode
// ---------------------------------------------------------------------------

#[test]
fn scrollbar_color_and_corners_always_come_from_tokens() {
    for preset in Preset::ALL {
        for appearance in [Appearance::Light, Appearance::Dark] {
            let t = Theme::new(preset, appearance);
            let mut tree = sample_tree(
                scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT))
                    .scrollbar(Scrollbar::Always)
                    .background(t.color.surface_sunken),
            );
            let mut scene = Scene::new(t.color.background);
            tree.paint_into(&mut scene);

            let quads: Vec<_> = scene
                .commands()
                .iter()
                .filter_map(|c| match c {
                    Command::Quad(q) => Some(q.clone()),
                    _ => None,
                })
                .collect();
            assert!(quads.len() >= 2, "background + thumb: {}", quads.len());
            assert_eq!(quads[0].background, t.color.surface_sunken, "{preset:?}");

            let thumb = quads.last().expect("the thumb is drawn");
            assert_eq!(
                thumb.corners.style, t.radius.style,
                "{preset:?}: squircle/arc must follow the preset"
            );
            let token = t.color.tertiary_label;
            assert!(
                (thumb.background.r - token.r).abs() < 1e-6
                    && (thumb.background.g - token.g).abs() < 1e-6
                    && (thumb.background.b - token.b).abs() < 1e-6,
                "{preset:?}/{appearance:?}: the thumb color does not come from a token: {:?}",
                thumb.background
            );
        }
    }
}

#[test]
fn wheel_line_height_comes_from_typography_not_a_constant() {
    for preset in Preset::ALL {
        let t = Theme::new(preset, Appearance::Light);
        let tree = sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)));
        assert_eq!(
            sv(&tree).line_height,
            t.typography.body_size * t.typography.body_line_height,
            "{preset:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Reduced motion
// ---------------------------------------------------------------------------

#[test]
fn reduced_motion_removes_the_glide_but_not_the_destination() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let mut router = InputRouter::new();

    scroll_by(&mut tree, &mut router, -240.0, ScrollPhase::Wheel, 0);
    assert_eq!(sv(&tree).target(), 240.0);

    // One frame under reduced motion: it arrives at once, with no glide.
    forward(&mut tree, 1, Motion::Reduced);
    assert_eq!(
        sv(&tree).offset(),
        240.0,
        "the destination is still reached"
    );
    assert!(!sv(&tree).is_animating(), "no glide is left");
    assert_eq!(tree.offset(content(&tree)), Point::new(0.0, -240.0));

    // All that is left is the scrollbar auto-hide countdown — and that ends
    // too, after which genuinely nothing asks for another frame.
    for _ in 0..200 {
        forward(&mut tree, 1, Motion::Reduced);
    }
    assert_eq!(sv(&tree).bar_opacity(), 0.0);
    assert_eq!(forward(&mut tree, 1, Motion::Reduced), Dirty::NONE);
}

// ---------------------------------------------------------------------------
// Accessibility
// ---------------------------------------------------------------------------

#[test]
fn a11y_node_names_its_role_actions_and_position() {
    let t = theme();
    let mut tree =
        sample_tree(scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).label("Transaction list"));
    let a11y = tree.access_tree(None);
    let e = a11y
        .find_label("Transaction list")
        .unwrap_or_else(|| panic!("{}", a11y.dump()));
    assert_eq!(e.node.role, AccessRole::ScrollView);
    assert!(e.node.actions.contains(AccessActions::SCROLL));
    assert!(e.node.actions.contains(AccessActions::FOCUS));
    assert_eq!(e.node.value.as_deref(), Some("0%"));
    assert_eq!(e.bounds.size, SPACE, "its box comes from the layout result");

    // The position is announced too, and the number matches what is drawn.
    let mut router = InputRouter::new();
    scroll_by(&mut tree, &mut router, -800.0, ScrollPhase::Wheel, 0);
    finish(&mut tree);
    let a11y = tree.access_tree(None);
    assert_eq!(
        a11y.find_label("Transaction list")
            .and_then(|e| e.node.value.clone())
            .as_deref(),
        Some("100%")
    );
}

#[test]
fn scroll_action_from_assistive_technology_really_scrolls() {
    let t = theme();
    let mut tree = scroll_tree(&t);
    let sv_id = id(&tree);

    let ask = |action: AccessAction| AccessActionRequest {
        target: sv_id,
        action,
        value: None,
    };

    assert!(handle_access_action(
        &mut tree,
        &ask(AccessAction::ScrollDown)
    ));
    tree.flush_layout();
    assert!(sv(&tree).target() > 0.0, "{:?}", sv(&tree));
    finish(&mut tree);
    let after_down = sv(&tree).offset();

    assert!(handle_access_action(
        &mut tree,
        &ask(AccessAction::ScrollUp)
    ));
    finish(&mut tree);
    assert!(sv(&tree).offset() < after_down);

    // Directions that do not match the axis are refused, not guessed at.
    assert!(!handle_access_action(
        &mut tree,
        &ask(AccessAction::ScrollRight)
    ));
    assert!(!handle_access_action(&mut tree, &ask(AccessAction::Click)));
}

#[test]
fn scroll_into_view_finds_the_nearest_container() {
    let t = theme();
    let mut tree = sample_tree(scroll_view_in(
        &t,
        column((0..20).map(|_| fixed(320.0, 60.0))).spacing(0.0),
    ));
    let column_view = tree.children(id(&tree))[0];
    let row_15 = tree.children(column_view)[15];
    assert!(
        tree.global_offset(row_15).y > SPACE.height,
        "that row really is off screen"
    );

    assert!(scroll_into_view(&mut tree, row_15, 8.0));
    finish(&mut tree);
    let top = tree.global_offset(row_15).y;
    assert!(
        top >= 0.0 && top + 60.0 <= SPACE.height + 0.5,
        "the row must be fully visible: {top}"
    );

    // Already visible = no further movement (focus moving between items that
    // are both on screen must not jump).
    assert!(!scroll_into_view(&mut tree, row_15, 8.0));
    // A node outside every scroll container is refused quietly.
    let root = tree.root();
    assert!(!scroll_into_view(&mut tree, root, 0.0));
}

// ---------------------------------------------------------------------------
// Props & identity
// ---------------------------------------------------------------------------

#[test]
fn controlled_scroll_applies_only_when_its_number_changes() {
    let t = theme();
    let mut tree = RenderTree::new();
    reconcile(
        &mut tree,
        scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).scroll(0.0),
    );
    tree.layout(BoxConstraints::tight(SPACE));

    // The user scrolls on their own…
    let mut router = InputRouter::new();
    scroll_by(&mut tree, &mut router, -300.0, ScrollPhase::Wheel, 0);
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 300.0);

    // …then some other signal rebuilds the page with the **same** prop value.
    // The position must not be thrown back to the top.
    reconcile(
        &mut tree,
        scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).scroll(0.0),
    );
    tree.flush_layout();
    assert_eq!(sv(&tree).offset(), 300.0, "bug controlled component");

    // An app that really does change the number is still obeyed, and as an
    // animation — not a jump.
    reconcile(
        &mut tree,
        scroll_view_in(&t, fixed(320.0, CONTENT_HEIGHT)).scroll(600.0),
    );
    tree.flush_layout();
    assert_eq!(sv(&tree).target(), 600.0);
    assert!(sv(&tree).is_animating());
    finish(&mut tree);
    assert_eq!(sv(&tree).offset(), 600.0);
}

#[test]
fn horizontal_container_uses_the_right_axis() {
    let t = theme();
    let mut tree = sample_tree(scroll_view_in(&t, fixed(1200.0, 400.0)).horizontal());
    let mut router = InputRouter::new();
    assert_eq!(sv(&tree).max_scroll(), 1200.0 - SPACE.width);

    // A vertical wheel over a horizontal list still scrolls it — the only way
    // to use an ordinary mouse there.
    scroll_by(&mut tree, &mut router, -120.0, ScrollPhase::Wheel, 0);
    finish(&mut tree);
    assert_eq!(tree.offset(content(&tree)), Point::new(-120.0, 0.0));

    // Horizontal arrows apply; vertical arrows bubble.
    let mut router = InputRouter::new();
    press(&mut tree, &mut router, NamedKey::Tab, 0);
    assert!(press(&mut tree, &mut router, NamedKey::ArrowRight, 10).handled);
    assert!(!press(&mut tree, &mut router, NamedKey::ArrowDown, 20).handled);
}

#[test]
fn scroll_view_is_a_relayout_boundary_and_clips_its_content() {
    let t = theme();
    let tree = scroll_tree(&t);
    let sv_id = id(&tree);
    assert!(tree.is_relayout_boundary(sv_id));
    assert!(tree
        .render(sv_id)
        .expect("the node is alive")
        .clips_children());
    assert_eq!(
        tree.size(sv_id),
        SPACE,
        "its size belongs entirely to the parent"
    );
}

// ---------------------------------------------------------------------------
// RTL (§9.8, AUDIT P-6)
// ---------------------------------------------------------------------------

/// The tree above, laid out right-to-left.
fn rtl_scroll_tree(t: &Theme) -> RenderTree {
    let mut tree = RenderTree::new();
    reconcile(&mut tree, scroll_view_in(t, fixed(320.0, CONTENT_HEIGHT)));
    tree.set_direction(silka_core::tree::TextDirection::Rtl);
    tree.layout(BoxConstraints::tight(SPACE));
    tree
}

#[test]
fn vertical_scrollbar_changes_sides_in_rtl() {
    let t = theme();

    let ltr = scroll_tree(&t);
    let right = sv(&ltr).bar_region();
    assert!(
        right.origin.x > SPACE.width / 2.0,
        "in LTR the scrollbar is on the right: {right:?}"
    );

    let rtl = rtl_scroll_tree(&t);
    let left = sv(&rtl).bar_region();
    assert_eq!(
        left.origin.x, 0.0,
        "in RTL the scrollbar must move to the leading edge"
    );
    assert_eq!(left.size, right.size, "only its side changes, not its size");
}

#[test]
fn thumb_and_track_move_too_in_rtl() {
    let t = theme();
    let rtl = rtl_scroll_tree(&t);
    let node = sv(&rtl);

    let path = node.bar_track_rect();
    assert_eq!(path.origin.x, 0.0);

    let thumb = physics::thumb(SPACE.height, CONTENT_HEIGHT, 0.0, 24.0).expect("there is a thumb");
    let bounds = node.thumb_rect(thumb);
    assert!(
        bounds.origin.x < SPACE.width / 2.0,
        "the thumb must be drawn on the same side as its track: {bounds:?}"
    );
    // Inside the track, not flush against the window edge: the margin is what
    // keeps a macOS scrollbar from touching the frame.
    assert!(bounds.origin.x >= node.bar.margin - f32::EPSILON);
}

#[test]
fn scrollbar_hit_test_follows_its_side_in_rtl() {
    let t = theme();
    let rtl = rtl_scroll_tree(&t);
    let node = sv(&rtl);
    let bar = node.bar_region();

    // A press on the left edge lands on the bar…
    assert!(bar.contains(Point::new(2.0, 100.0)));
    // …and one on the right edge does not, which is the bug this closes: before
    // it, an RTL user grabbing the visible bar hit the content instead.
    assert!(!bar.contains(Point::new(SPACE.width - 2.0, 100.0)));
}

/// A horizontal container 1200pt wide inside a 320pt window, in one direction.
fn horizontal_tree(t: &Theme, direction: silka_core::tree::TextDirection) -> RenderTree {
    let mut tree = RenderTree::new();
    reconcile(
        &mut tree,
        scroll_view_in(t, fixed(1200.0, 400.0)).horizontal(),
    );
    tree.set_direction(direction);
    tree.layout(BoxConstraints::tight(SPACE));
    tree
}

/// A horizontal scroll event (a trackpad swipe, not a wheel).
fn scroll_x(
    tree: &mut RenderTree,
    router: &mut InputRouter,
    dx: f32,
    phase: ScrollPhase,
    ms: u64,
) -> Response {
    let e = ScrollEvent {
        id: PointerId::MOUSE,
        position: Point::new(100.0, 200.0),
        delta: ScrollDelta::Points { x: dx, y: 0.0 },
        phase,
        modifiers: Modifiers::NONE,
        time: Duration::from_millis(ms),
    };
    let result = router.dispatch(tree, &Event::Scroll(e));
    tree.flush_layout();
    result
}

#[test]
fn horizontal_content_rests_on_the_leading_edge() {
    // The whole reason a horizontal container needs RTL at all: at offset 0 a
    // reader must see the **beginning** of the content, and in a right-to-left
    // document the beginning is on the right. Anchoring it to the left instead
    // opens a horizontal list on its last item.
    let t = theme();
    let ltr = horizontal_tree(&t, silka_core::tree::TextDirection::Ltr);
    let rtl = horizontal_tree(&t, silka_core::tree::TextDirection::Rtl);
    assert!(sv(&ltr).max_scroll() > 0.0);
    assert!(!sv(&ltr).is_mirrored());
    assert!(sv(&rtl).is_mirrored());

    let mut ltr = ltr;
    let mut rtl = rtl;
    assert_eq!(
        tree_x(&mut ltr),
        0.0,
        "LTR: content starts at the left edge"
    );
    assert_eq!(
        tree_x(&mut rtl),
        SPACE.width - 1200.0,
        "RTL: its right end is flush with the container's right edge"
    );
}

/// The content's x offset inside the container, after a fresh layout.
///
/// A `scroll_view` is a relayout boundary, so a clean one is skipped by
/// `RenderTree::layout`; the frame loop marks it through
/// [`advance`]. A test that inspects placement straight after a
/// direct-manipulation gesture (which jumps the position rather than
/// animating it) has to do the marking itself.
fn tree_x(tree: &mut RenderTree) -> f32 {
    let sv_id = id(tree);
    tree.mark_needs_layout(sv_id);
    tree.layout(BoxConstraints::tight(SPACE));
    tree.offset(content(tree)).x
}

#[test]
fn horizontal_drag_runs_in_the_reading_direction() {
    let t = theme();
    let mut ltr = horizontal_tree(&t, silka_core::tree::TextDirection::Ltr);
    let mut rtl = horizontal_tree(&t, silka_core::tree::TextDirection::Rtl);
    let mut router = InputRouter::new();

    // One and the same physical gesture — fingers moving the content leftward.
    scroll_x(&mut ltr, &mut router, -100.0, ScrollPhase::Changed, 0);
    let mut router = InputRouter::new();
    scroll_x(&mut rtl, &mut router, -100.0, ScrollPhase::Changed, 0);
    finish(&mut ltr);
    finish(&mut rtl);

    assert_eq!(
        sv(&ltr).offset(),
        100.0,
        "LTR: dragging the content left advances into it"
    );
    assert!(
        sv(&rtl).offset() < 0.0,
        "RTL: the same drag walks off the *start* — into the rubber band, not \
         into the content: {}",
        sv(&rtl).offset()
    );
    // Put it back on the start line before measuring the mirrored gesture.
    let id_rtl = id(&rtl);
    scroll_to(&mut rtl, id_rtl, 0.0);
    finish(&mut rtl);

    // The mirrored gesture advances the mirrored container by exactly as much.
    let mut router = InputRouter::new();
    scroll_x(&mut rtl, &mut router, 100.0, ScrollPhase::Changed, 20);
    finish(&mut rtl);
    assert_eq!(sv(&rtl).offset(), 100.0);
    // …and the content moved to the *right*, not to the left.
    assert_eq!(tree_x(&mut rtl), SPACE.width - 1200.0 + 100.0);
    assert_eq!(tree_x(&mut ltr), -100.0);
}

#[test]
fn horizontal_arrows_swap_in_rtl() {
    let t = theme();
    let mut rtl = horizontal_tree(&t, silka_core::tree::TextDirection::Rtl);
    let mut router = InputRouter::new();
    press(&mut rtl, &mut router, NamedKey::Tab, 0);

    // Left is "onward" in a document that reads right-to-left…
    assert!(press(&mut rtl, &mut router, NamedKey::ArrowLeft, 10).handled);
    finish(&mut rtl);
    let forward = sv(&rtl).offset();
    assert!(
        forward > 0.0,
        "ArrowLeft must move into the content: {forward}"
    );

    // …and right walks back out of it.
    assert!(press(&mut rtl, &mut router, NamedKey::ArrowRight, 20).handled);
    finish(&mut rtl);
    assert_eq!(sv(&rtl).offset(), 0.0);

    // Home and End are named after the content's ends, not after screen edges,
    // so they do not swap.
    assert!(press(&mut rtl, &mut router, NamedKey::End, 30).handled);
    finish(&mut rtl);
    assert_eq!(sv(&rtl).offset(), sv(&rtl).max_scroll());
    assert_eq!(tree_x(&mut rtl), 0.0, "the far end sits flush left");

    // The same two arrows mean the opposite in an LTR container.
    let mut ltr = horizontal_tree(&t, silka_core::tree::TextDirection::Ltr);
    let mut router = InputRouter::new();
    press(&mut ltr, &mut router, NamedKey::Tab, 0);
    assert!(press(&mut ltr, &mut router, NamedKey::ArrowRight, 10).handled);
    finish(&mut ltr);
    assert_eq!(sv(&ltr).offset(), forward);
}

#[test]
fn horizontal_thumb_and_its_hit_test_are_mirrored() {
    let t = theme();
    let ltr = horizontal_tree(&t, silka_core::tree::TextDirection::Ltr);
    let rtl = horizontal_tree(&t, silka_core::tree::TextDirection::Rtl);

    // At rest the thumb sits at the start of the track: left in LTR, right in
    // RTL. A thumb that stayed left would say "you are at the end" on a list
    // that has not been scrolled at all.
    let t_ltr = sv(&ltr).thumb().expect("there is a thumb");
    let t_rtl = sv(&rtl).thumb().expect("there is a thumb");
    assert_eq!(t_ltr, t_rtl, "the logical thumb is direction-free");

    let ltr_box = sv(&ltr).thumb_rect(t_ltr);
    let rtl_box = sv(&rtl).thumb_rect(t_rtl);
    assert_eq!(ltr_box.origin.x, 0.0);
    assert_eq!(rtl_box.max_x(), SPACE.width);
    assert_eq!(ltr_box.size, rtl_box.size);
    // The bar itself keeps the bottom edge: RTL does not mirror "bottom".
    assert_eq!(ltr_box.origin.y, rtl_box.origin.y);

    // And a press is measured from the same end the thumb was drawn from, so
    // grabbing the visible thumb really grabs it.
    assert!(sv(&rtl).main_of_point(Point::new(SPACE.width - 2.0, 0.0)) < 4.0);
    assert!(sv(&ltr).main_of_point(Point::new(SPACE.width - 2.0, 0.0)) > SPACE.width - 4.0);
}

#[test]
fn vertical_wheel_in_a_horizontal_container_is_not_mirrored() {
    // The fallback that lets an ordinary mouse scroll a horizontal list: a
    // wheel rolled away from the reader means "onward" in every document, so
    // this is the one input that must NOT swap.
    let t = theme();
    let mut rtl = horizontal_tree(&t, silka_core::tree::TextDirection::Rtl);
    let mut router = InputRouter::new();
    scroll_by(&mut rtl, &mut router, -120.0, ScrollPhase::Wheel, 0);
    finish(&mut rtl);
    assert_eq!(sv(&rtl).offset(), 120.0);
}

/// `ScrollView::default()` must stay a blank shell.
///
/// Guards the P-7 back door: a raw literal in `impl Default` is the easiest way
/// for a hard-coded size to re-enter the render tree without passing through
/// `theme.space(…)`. If this test fails, the fix is to move the number into
/// [`scroll_view`](crate::scroll_view()), not to update the expectation.
#[test]
fn default_is_blank() {
    let s = ScrollView::default();
    for (name, value) in [
        ("line_height", s.line_height),
        ("bar.thickness", s.bar.thickness),
        ("bar.thickness_hover", s.bar.thickness_hover),
        ("bar.margin", s.bar.margin),
    ] {
        assert_eq!(
            value, 0.0,
            "ScrollView::default().{name} must not be a raw number"
        );
    }
}

/// Fingers on the trackpad move the content itself, in the same frame — not
/// only the number the scrollbar is drawn from.
#[test]
fn trackpad_moves_the_content_in_the_same_frame() {
    let mut tree = scroll_tree(&theme());
    let mut router = InputRouter::new();
    for step in 1..=5u8 {
        scroll_by(
            &mut tree,
            &mut router,
            -10.0,
            ScrollPhase::Changed,
            u64::from(step) * 8,
        );
        assert_eq!(tree.offset(content(&tree)).y, -10.0 * f32::from(step));
    }
}

/// The wheel answers quickly; a programmatic scroll keeps its calmer spring,
/// also right after a wheel scroll.
#[test]
fn wheel_is_quicker_than_scroll_to() {
    // The content only: the scrollbar fades on a schedule of its own.
    let frames_to_arrive = |tree: &mut RenderTree| {
        let mut frames = 0;
        while (sv(tree).offset() - sv(tree).target()).abs() > 1.0 {
            forward(tree, 1, Motion::Full);
            frames += 1;
            assert!(frames < 600, "never arrived");
        }
        frames
    };
    let mut tree = scroll_tree(&theme());
    scroll_by(
        &mut tree,
        &mut InputRouter::new(),
        -120.0,
        ScrollPhase::Wheel,
        0,
    );
    let wheel = frames_to_arrive(&mut tree);
    let scroll = id(&tree);
    assert!(scroll_to(&mut tree, scroll, 0.0));
    let travel = frames_to_arrive(&mut tree);
    assert!(wheel * 2 < travel, "wheel {wheel}, scroll_to {travel}");
}

#[test]
fn a_horizontal_strip_in_a_vertical_page_is_as_tall_as_its_content() {
    let t = theme();
    let page =
        |height: f32| scroll_view_in(&t, scroll_view_in(&t, fixed(900.0, height)).horizontal());
    let mut tree = sample_tree(page(120.0));
    let strip = nodes(&tree)[1];
    assert_eq!(tree.size(strip), Size::new(SPACE.width, 120.0));
    // Its height follows the content, so it is no boundary for the layout.
    reconcile(&mut tree, page(200.0));
    tree.layout(BoxConstraints::tight(SPACE));
    assert_eq!(tree.size(strip), Size::new(SPACE.width, 200.0));
}
