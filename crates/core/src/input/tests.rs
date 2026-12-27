//! Cross-module tests for the input layer: hit-testing, routing, focus, IME.
//!
//! What is tested here is the **behaviour the documents promise**, not
//! implementation details: squircles clip their corners, viewports clip their
//! contents, capture survives until the button is released, Tab cycles inside
//! a scope, and the IME only lives while something has focus.

use std::time::Duration;

use silka_paint::{CornerStyle, Corners, Insets, Point, Size};

use crate::access::AccessRole;
use crate::input::{
    hit_test, CursorIcon, Event, EventCtx, FocusPolicy, HitBehavior, HitShape, ImeEvent,
    ImeRequest, InputRouter, KeyCode, KeyEvent, Modifiers, NamedKey, PointerButton, PointerEvent,
    PointerId, PointerPhase, ScrollDelta, ScrollEvent, ScrollPhase,
};
use crate::tree::{
    AccessActions, AccessNode, BoxConstraints, Interactive, LayoutCtx, NodeId, RenderNode,
    RenderTree, Viewport,
};
use crate::view::{column, fixed, interactive, pad, reconcile, viewport, View};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

fn sample_tree(view: impl Into<View>, size: Size) -> RenderTree {
    let mut tree = RenderTree::new();
    reconcile(&mut tree, view);
    tree.layout(BoxConstraints::loose(size));
    tree
}

fn child(tree: &RenderTree, path: &[usize]) -> NodeId {
    let mut id = tree.root();
    for i in path {
        id = tree.children(id)[*i];
    }
    id
}

fn press_down(pos: Point, time: Duration) -> Event {
    let mut e = PointerEvent::new(PointerPhase::Down, pos, time).button(PointerButton::Primary);
    e.buttons.insert(PointerButton::Primary);
    Event::Pointer(e)
}

fn release(pos: Point, time: Duration) -> Event {
    Event::Pointer(PointerEvent::new(PointerPhase::Up, pos, time).button(PointerButton::Primary))
}

fn motion(pos: Point, time: Duration) -> Event {
    Event::Pointer(PointerEvent::new(PointerPhase::Move, pos, time))
}

fn activation(tree: &RenderTree, node: NodeId) -> u32 {
    tree.node_ref::<Interactive>(node)
        .map(|n| n.activations)
        .unwrap_or(0)
}

/// A test node that records every event that reaches it.
#[derive(Debug, Default)]
struct Recorder {
    accept: Vec<String>,
    swallow: bool,
    behavior: HitBehavior,
}

impl RenderNode for Recorder {
    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        if ctx.child_count() == 0 {
            return constraints.constrain(Size::new(50.0, 50.0));
        }
        let child = ctx.child(0);
        let s = ctx.layout_child(child, constraints);
        ctx.place_child(child, Point::ZERO);
        s
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }

    fn hit_behavior(&self) -> HitBehavior {
        self.behavior
    }

    fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
        self.accept.push(format!("{event:?}"));
        if self.swallow {
            ctx.handled();
        }
    }
}

// ---------------------------------------------------------------------------
// Hit-testing
// ---------------------------------------------------------------------------

#[test]
fn hit_test_picks_the_deepest_node_first() {
    let tree = sample_tree(
        pad(Insets::all(10.0), interactive(fixed(80.0, 40.0))),
        Size::new(200.0, 200.0),
    );
    let padding = child(&tree, &[0]);
    let button = child(&tree, &[0, 0]);

    let result = hit_test(&tree, Point::new(20.0, 20.0));
    assert_eq!(result.target(), Some(button));
    // Ancestors join the path, ordered upwards — this is the bubbling route.
    assert!(result.contains(padding));
    assert_eq!(result.local_of(button), Some(Point::new(10.0, 10.0)));
    assert_eq!(result.path().last().map(|e| e.node), Some(tree.root()));
}

#[test]
fn outside_every_node_nothing_is_hit() {
    let tree = sample_tree(interactive(fixed(40.0, 40.0)), Size::new(200.0, 200.0));
    assert!(hit_test(&tree, Point::new(120.0, 120.0)).is_empty());
}

#[test]
fn structural_containers_do_not_steal_clicks() {
    // `pad` and `column` default to DeferToChild: a click in the gap between
    // children must not count as hitting anything.
    let tree = sample_tree(
        column([
            interactive(fixed(40.0, 20.0)),
            interactive(fixed(40.0, 20.0)),
        ])
        .spacing(20.0),
        Size::new(200.0, 200.0),
    );
    let result = hit_test(&tree, Point::new(10.0, 30.0));
    assert!(
        result.is_empty(),
        "the spacing gap is not a target: {result:?}"
    );
}

#[test]
fn squircle_corners_cut_the_touch_area() {
    let radius = 20.0;
    let arc = sample_tree(
        interactive(fixed(100.0, 100.0)).corners(Corners::uniform(radius, CornerStyle::Arc)),
        Size::new(200.0, 200.0),
    );
    let squircle = sample_tree(
        interactive(fixed(100.0, 100.0)).corners(Corners::uniform(radius, CornerStyle::squircle())),
        Size::new(200.0, 200.0),
    );

    // Right on the corner point: empty in both presets.
    assert!(hit_test(&arc, Point::new(0.5, 0.5)).is_empty());
    assert!(hit_test(&squircle, Point::new(0.5, 0.5)).is_empty());

    // A point that falls outside the circular arc but inside the superellipse:
    // this is the difference the eye can see, and the one hit-testing must
    // follow.
    let p = Point::new(4.0, 4.0);
    assert!(hit_test(&arc, p).is_empty(), "the arc must reject {p:?}");
    assert!(
        !hit_test(&squircle, p).is_empty(),
        "the squircle must accept {p:?}"
    );

    // The centre: both are hit.
    assert!(!hit_test(&arc, Point::new(50.0, 50.0)).is_empty());
}

#[test]
fn the_viewport_clips_content_scrolled_out() {
    let mut tree = RenderTree::new();
    reconcile(
        &mut tree,
        viewport(column([
            interactive(fixed(100.0, 50.0)),
            interactive(fixed(100.0, 50.0)),
        ])),
    );
    tree.layout(BoxConstraints::tight(Size::new(100.0, 60.0)));

    let second = child(&tree, &[0, 0, 1]);
    // The second child sits at y = 50..100, the viewport is only 60 tall.
    assert!(hit_test(&tree, Point::new(50.0, 55.0)).contains(second));
    assert!(
        hit_test(&tree, Point::new(50.0, 80.0)).is_empty(),
        "outside the viewport nothing may be hit even though the node still exists"
    );
}

#[test]
fn hit_behavior_ignore_skips_the_whole_subtree() {
    let mut tree = RenderTree::new();
    let root = tree.root();
    tree.insert_child(
        root,
        0,
        None,
        std::any::TypeId::of::<Recorder>(),
        Box::new(Recorder {
            behavior: HitBehavior::Ignore,
            ..Default::default()
        }),
    );
    tree.layout(BoxConstraints::tight(Size::new(100.0, 100.0)));
    assert!(hit_test(&tree, Point::new(50.0, 50.0)).is_empty());
}

#[test]
fn the_default_hit_shape_is_the_full_box() {
    let s = Size::new(10.0, 10.0);
    assert!(HitShape::Rect.contains(s, Point::new(0.0, 0.0)));
    assert!(!HitShape::Rect.contains(s, Point::new(10.0, 5.0)));
    assert!(!HitShape::Rounded(Corners::uniform(5.0, CornerStyle::Arc))
        .contains(s, Point::new(0.2, 0.2)));
}

// ---------------------------------------------------------------------------
// Pointer routing
// ---------------------------------------------------------------------------

#[test]
fn press_then_release_inside_activates() {
    let mut tree = sample_tree(interactive(fixed(100.0, 44.0)), Size::new(200.0, 200.0));
    let button = child(&tree, &[0]);
    let mut router = InputRouter::new();

    let result = router.dispatch(&mut tree, &press_down(Point::new(50.0, 22.0), ms(0)));
    assert!(result.handled);
    assert!(tree.node_ref::<Interactive>(button).unwrap().pressed);

    router.dispatch(&mut tree, &release(Point::new(50.0, 22.0), ms(80)));
    assert_eq!(activation(&tree, button), 1);
    assert!(!tree.node_ref::<Interactive>(button).unwrap().pressed);
}

#[test]
fn dragging_out_then_releasing_cancels_the_activation() {
    let mut tree = sample_tree(interactive(fixed(100.0, 44.0)), Size::new(200.0, 200.0));
    let button = child(&tree, &[0]);
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &press_down(Point::new(50.0, 22.0), ms(0)));
    // The pointer is captured: movement outside still reaches the button…
    router.dispatch(&mut tree, &motion(Point::new(180.0, 150.0), ms(30)));
    assert_eq!(
        router.capture_of(PointerId::MOUSE),
        Some(button),
        "capture must last as long as the button is held"
    );
    // …but releasing outside its shape is not a click.
    router.dispatch(&mut tree, &release(Point::new(180.0, 150.0), ms(60)));
    assert_eq!(activation(&tree, button), 0);
    assert_eq!(router.capture_of(PointerId::MOUSE), None);
}

#[test]
fn cancel_is_not_a_click() {
    let mut tree = sample_tree(interactive(fixed(100.0, 44.0)), Size::new(200.0, 200.0));
    let button = child(&tree, &[0]);
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &press_down(Point::new(50.0, 22.0), ms(0)));
    router.dispatch(
        &mut tree,
        &Event::Pointer(PointerEvent::new(
            PointerPhase::Cancel,
            Point::new(50.0, 22.0),
            ms(20),
        )),
    );
    assert_eq!(activation(&tree, button), 0);
    assert!(!tree.node_ref::<Interactive>(button).unwrap().pressed);
    assert_eq!(router.capture_of(PointerId::MOUSE), None);
}

#[test]
fn hover_enters_and_leaves_exactly_once() {
    let mut tree = sample_tree(interactive(fixed(100.0, 44.0)), Size::new(200.0, 200.0));
    let button = child(&tree, &[0]);
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &motion(Point::new(10.0, 10.0), ms(0)));
    assert!(tree.node_ref::<Interactive>(button).unwrap().hovered);
    assert!(router.hover_of(PointerId::MOUSE).contains(&button));

    // Moving within the same node does not produce another enter/leave.
    let result = router.dispatch(&mut tree, &motion(Point::new(20.0, 20.0), ms(16)));
    assert!(
        result.dirty.is_empty(),
        "unchanged hover = no redraw needed"
    );

    router.dispatch(&mut tree, &motion(Point::new(150.0, 150.0), ms(32)));
    assert!(!tree.node_ref::<Interactive>(button).unwrap().hovered);
    assert!(router.hover_of(PointerId::MOUSE).is_empty());
}

#[test]
fn the_cursor_is_taken_from_the_hovered_node() {
    let mut tree = sample_tree(
        interactive(fixed(100.0, 44.0)).cursor(CursorIcon::Pointer),
        Size::new(200.0, 200.0),
    );
    let mut router = InputRouter::new();

    let entering = router.dispatch(&mut tree, &motion(Point::new(10.0, 10.0), ms(0)));
    assert_eq!(entering.cursor, Some(CursorIcon::Pointer));
    assert_eq!(router.cursor(), CursorIcon::Pointer);

    let leaving = router.dispatch(&mut tree, &motion(Point::new(150.0, 150.0), ms(16)));
    assert_eq!(leaving.cursor, Some(CursorIcon::Default));
}

/// A node whose cursor shape depends on **where the pointer is inside it** —
/// exactly like the column resize handle in `table`, and later `split_view`.
#[derive(Debug, Default)]
struct Handle {
    /// The pointer is inside the 8 pt band on the right.
    at_handle: bool,
    width: f32,
}

impl RenderNode for Handle {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let size = constraints.biggest();
        self.width = size.width;
        size
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }

    fn hit_behavior(&self) -> HitBehavior {
        HitBehavior::Opaque
    }

    fn cursor(&self) -> Option<CursorIcon> {
        self.at_handle.then_some(CursorIcon::ResizeHorizontal)
    }

    fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
        if let Event::Pointer(p) = event {
            if matches!(p.phase, PointerPhase::Enter | PointerPhase::Move) {
                self.at_handle = ctx.local().x >= self.width - 8.0;
            }
        }
    }
}

#[test]
fn the_cursor_changes_while_moving_inside_one_node() {
    let mut tree = RenderTree::new();
    let root = tree.root();
    tree.insert_child(
        root,
        0,
        None,
        std::any::TypeId::of::<Handle>(),
        Box::new(Handle::default()),
    );
    tree.layout(BoxConstraints::tight(Size::new(200.0, 44.0)));

    let mut router = InputRouter::new();
    let entering = router.dispatch(&mut tree, &motion(Point::new(10.0, 10.0), ms(0)));
    assert_eq!(entering.cursor.unwrap_or_default(), CursorIcon::Default);

    // The hover chain is **the same** — only the point changed. Without
    // re-asking for the cursor after the event reaches the node, a resize
    // handle would never announce itself.
    let drag = router.dispatch(&mut tree, &motion(Point::new(196.0, 10.0), ms(16)));
    assert_eq!(drag.cursor, Some(CursorIcon::ResizeHorizontal));
    assert_eq!(router.cursor(), CursorIcon::ResizeHorizontal);

    // And back again as soon as the pointer moves away from the band.
    let back = router.dispatch(&mut tree, &motion(Point::new(100.0, 10.0), ms(32)));
    assert_eq!(back.cursor, Some(CursorIcon::Default));
}

#[test]
fn events_bubble_until_someone_handles_them() {
    let mut tree = RenderTree::new();
    let root = tree.root();
    let outer = tree.insert_child(
        root,
        0,
        None,
        std::any::TypeId::of::<Recorder>(),
        Box::new(Recorder {
            swallow: true,
            behavior: HitBehavior::Translucent,
            ..Default::default()
        }),
    );
    tree.insert_child(
        outer,
        0,
        None,
        std::any::TypeId::of::<Recorder>(),
        Box::new(Recorder {
            behavior: HitBehavior::Translucent,
            ..Default::default()
        }),
    );
    tree.layout(BoxConstraints::tight(Size::new(100.0, 100.0)));

    let mut router = InputRouter::new();
    let result = router.dispatch(&mut tree, &press_down(Point::new(50.0, 50.0), ms(0)));
    assert!(result.handled);
    let inner_accepts = tree
        .node_ref::<Recorder>(child(&tree, &[0, 0]))
        .unwrap()
        .accept
        .len();
    let outer_accepts = tree.node_ref::<Recorder>(outer).unwrap().accept.len();
    assert!(inner_accepts > 0, "the child must get it first");
    assert!(
        outer_accepts > 0,
        "then it goes up to the parent that swallows it"
    );
}

#[test]
fn consecutive_clicks_are_reported_to_the_node() {
    #[derive(Debug, Default)]
    struct Counter {
        last: u32,
    }
    impl RenderNode for Counter {
        fn layout(&mut self, _ctx: &mut LayoutCtx<'_>, c: BoxConstraints) -> Size {
            c.constrain(Size::new(50.0, 50.0))
        }
        fn access(&self, node: &mut AccessNode) {
            node.role = AccessRole::Container;
        }
        fn hit_behavior(&self) -> HitBehavior {
            HitBehavior::Opaque
        }
        fn event(&mut self, _ctx: &mut EventCtx<'_>, event: &Event) {
            if let Event::Pointer(p) = event {
                if p.phase == PointerPhase::Down {
                    self.last = p.click_count;
                }
            }
        }
    }

    let mut tree = RenderTree::new();
    let root = tree.root();
    let node = tree.insert_child(
        root,
        0,
        None,
        std::any::TypeId::of::<Counter>(),
        Box::new(Counter::default()),
    );
    tree.layout(BoxConstraints::tight(Size::new(100.0, 100.0)));
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &press_down(Point::new(50.0, 50.0), ms(0)));
    assert_eq!(tree.node_ref::<Counter>(node).unwrap().last, 1);
    router.dispatch(&mut tree, &release(Point::new(50.0, 50.0), ms(10)));
    router.dispatch(&mut tree, &press_down(Point::new(50.0, 50.0), ms(100)));
    assert_eq!(tree.node_ref::<Counter>(node).unwrap().last, 2);
    router.dispatch(&mut tree, &release(Point::new(50.0, 50.0), ms(110)));
    router.dispatch(&mut tree, &press_down(Point::new(50.0, 50.0), ms(200)));
    assert_eq!(tree.node_ref::<Counter>(node).unwrap().last, 3);

    // Far from the previous click (distance) → start again from one.
    router.dispatch(&mut tree, &release(Point::new(50.0, 50.0), ms(210)));
    router.dispatch(&mut tree, &press_down(Point::new(90.0, 90.0), ms(240)));
    assert_eq!(tree.node_ref::<Counter>(node).unwrap().last, 1);
}

// ---------------------------------------------------------------------------
// Scrolling
// ---------------------------------------------------------------------------

fn scrolls(pos: Point, dy: f32, phase: ScrollPhase) -> Event {
    Event::Scroll(ScrollEvent {
        id: PointerId::MOUSE,
        position: pos,
        delta: ScrollDelta::Points { x: 0.0, y: dy },
        phase,
        modifiers: Modifiers::NONE,
        time: ms(0),
    })
}

#[test]
fn the_wheel_scrolls_the_viewport_and_is_bounded_by_its_content() {
    let mut tree = RenderTree::new();
    reconcile(&mut tree, viewport(fixed(100.0, 300.0)));
    tree.layout(BoxConstraints::tight(Size::new(100.0, 100.0)));
    let vp = child(&tree, &[0]);
    let mut router = InputRouter::new();

    let result = router.dispatch(
        &mut tree,
        &scrolls(Point::new(50.0, 50.0), -40.0, ScrollPhase::Wheel),
    );
    assert!(result.handled);
    assert!(result.dirty.contains(crate::scheduler::Dirty::LAYOUT));
    assert_eq!(tree.node_ref::<Viewport>(vp).unwrap().scroll, 40.0);

    // Hitting the bottom: 300 − 100 = 200.
    for _ in 0..20 {
        router.dispatch(
            &mut tree,
            &scrolls(Point::new(50.0, 50.0), -100.0, ScrollPhase::Wheel),
        );
    }
    assert_eq!(tree.node_ref::<Viewport>(vp).unwrap().scroll, 200.0);

    // Already at the end → not handled, so an outer container can take over.
    let at_limit = router.dispatch(
        &mut tree,
        &scrolls(Point::new(50.0, 50.0), -100.0, ScrollPhase::Wheel),
    );
    assert!(!at_limit.handled);
}

#[test]
fn os_momentum_keeps_scrolling() {
    let mut tree = RenderTree::new();
    reconcile(&mut tree, viewport(fixed(100.0, 300.0)));
    tree.layout(BoxConstraints::tight(Size::new(100.0, 100.0)));
    let vp = child(&tree, &[0]);
    let mut router = InputRouter::new();

    router.dispatch(
        &mut tree,
        &scrolls(Point::new(50.0, 50.0), -30.0, ScrollPhase::Momentum),
    );
    assert_eq!(tree.node_ref::<Viewport>(vp).unwrap().scroll, 30.0);
}

// ---------------------------------------------------------------------------
// Focus & tab order
// ---------------------------------------------------------------------------

fn three_buttons() -> RenderTree {
    sample_tree(
        column([
            interactive(fixed(80.0, 30.0)).label("one"),
            interactive(fixed(80.0, 30.0)).label("two"),
            interactive(fixed(80.0, 30.0)).label("three"),
        ]),
        Size::new(200.0, 200.0),
    )
}

fn tab(shift: bool) -> Event {
    let m = if shift {
        Modifiers::SHIFT
    } else {
        Modifiers::NONE
    };
    Event::Key(KeyEvent::pressed(KeyCode::Named(NamedKey::Tab), ms(0)).modifiers(m))
}

#[test]
fn tab_follows_tree_order_and_wraps_around() {
    let mut tree = three_buttons();
    let ids: Vec<NodeId> = (0..3).map(|i| child(&tree, &[0, i])).collect();
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(ids[0]));
    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(ids[1]));
    router.dispatch(&mut tree, &tab(false));
    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(ids[0]), "must wrap around");

    router.dispatch(&mut tree, &tab(true));
    assert_eq!(router.focus().focused(), Some(ids[2]));
}

#[test]
fn explicit_order_comes_before_tree_order() {
    let mut tree = sample_tree(
        column([
            interactive(fixed(80.0, 30.0)).label("tree-1"),
            interactive(fixed(80.0, 30.0))
                .label("explicit")
                .tab_order(1),
        ]),
        Size::new(200.0, 200.0),
    );
    let first = child(&tree, &[0, 0]);
    let explicit = child(&tree, &[0, 1]);
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(explicit));
    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(first));
}

#[test]
fn disabled_nodes_are_skipped_by_traversal() {
    let mut tree = sample_tree(
        column([
            interactive(fixed(80.0, 30.0)),
            interactive(fixed(80.0, 30.0)).disabled(true),
            interactive(fixed(80.0, 30.0)),
        ]),
        Size::new(200.0, 200.0),
    );
    let one = child(&tree, &[0, 0]);
    let three = child(&tree, &[0, 2]);
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(one));
    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(three));
}

#[test]
fn focus_is_trapped_inside_the_scope() {
    let mut tree = sample_tree(
        column([
            interactive(fixed(80.0, 30.0)).label("outer"),
            interactive(column([
                interactive(fixed(80.0, 30.0)).label("dialog-1"),
                interactive(fixed(80.0, 30.0)).label("dialog-2"),
            ]))
            .focusable(false)
            .focus_scope(),
        ]),
        Size::new(200.0, 200.0),
    );
    let scope = child(&tree, &[0, 1]);
    let d1 = child(&tree, &[0, 1, 0, 0]);
    let d2 = child(&tree, &[0, 1, 0, 1]);
    let mut router = InputRouter::new();

    router.focus_node(&mut tree, Some(d1));
    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(d2));
    // It cycles inside the dialog, never escaping to the "outer" button.
    router.dispatch(&mut tree, &tab(false));
    assert_eq!(router.focus().focused(), Some(d1));
    assert_eq!(crate::input::enclosing_scope(&tree, d1), scope);
}

#[test]
fn pressing_moves_focus_and_sends_focus_events() {
    let mut tree = three_buttons();
    let second = child(&tree, &[0, 1]);
    let mut router = InputRouter::new();

    let result = router.dispatch(&mut tree, &press_down(Point::new(10.0, 40.0), ms(0)));
    assert_eq!(result.focus.gained, Some(second));
    assert!(tree.node_ref::<Interactive>(second).unwrap().focused);
    router.dispatch(&mut tree, &release(Point::new(10.0, 40.0), ms(20)));

    let first = child(&tree, &[0, 0]);
    let relocate = router.dispatch(&mut tree, &press_down(Point::new(10.0, 10.0), ms(600)));
    assert_eq!(relocate.focus.lost, Some(second));
    assert_eq!(relocate.focus.gained, Some(first));
    assert!(!tree.node_ref::<Interactive>(second).unwrap().focused);
}

#[test]
fn space_and_enter_activate_the_focused_node() {
    let mut tree = three_buttons();
    let first = child(&tree, &[0, 0]);
    let mut router = InputRouter::new();
    router.focus_node(&mut tree, Some(first));

    router.dispatch(
        &mut tree,
        &Event::Key(KeyEvent::pressed(KeyCode::Named(NamedKey::Space), ms(0))),
    );
    assert_eq!(activation(&tree, first), 1);

    router.dispatch(
        &mut tree,
        &Event::Key(KeyEvent::pressed(KeyCode::Named(NamedKey::Enter), ms(10))),
    );
    assert_eq!(activation(&tree, first), 2);
}

#[test]
fn tab_with_another_modifier_is_not_traversal() {
    let mut tree = three_buttons();
    let mut router = InputRouter::new();
    let result = router.dispatch(
        &mut tree,
        &Event::Key(
            KeyEvent::pressed(KeyCode::Named(NamedKey::Tab), ms(0)).modifiers(Modifiers::CONTROL),
        ),
    );
    assert!(!result.handled);
    assert_eq!(router.focus().focused(), None);
}

#[test]
fn focus_is_cleared_when_the_node_disappears() {
    let mut tree = RenderTree::new();
    reconcile(
        &mut tree,
        column([
            interactive(fixed(80.0, 30.0)).key("a"),
            interactive(fixed(80.0, 30.0)).key("b"),
        ]),
    );
    tree.layout(BoxConstraints::loose(Size::new(200.0, 200.0)));
    let b = child(&tree, &[0, 1]);
    let mut router = InputRouter::new();
    router.focus_node(&mut tree, Some(b));
    assert_eq!(router.focus().focused(), Some(b));

    // Rebuild without "b".
    reconcile(&mut tree, column([interactive(fixed(80.0, 30.0)).key("a")]));
    let result = router.sync(&mut tree);
    assert_eq!(router.focus().focused(), None);
    assert_eq!(result.focus.lost, Some(b));
}

#[test]
fn modals_take_focus_one_after_the_other_and_give_it_back() {
    let modal = |name: &'static str| -> View {
        interactive(interactive(fixed(80.0, 30.0)).label("inside"))
            .focus_scope()
            .key(name)
            .into()
    };
    let button = || -> View { interactive(fixed(80.0, 30.0)).key("button").into() };
    fn show<const N: usize>(
        tree: &mut RenderTree,
        router: &mut InputRouter,
        views: [View; N],
    ) -> Vec<NodeId> {
        reconcile(tree, column(views));
        tree.layout(BoxConstraints::loose(Size::new(400.0, 400.0)));
        router.sync(tree);
        tree.children(child(tree, &[0])).to_vec()
    }
    let (mut tree, mut router) = (RenderTree::new(), InputRouter::new());
    let (t, r) = (&mut tree, &mut router);
    let page = show(t, r, [button()]);

    // Nothing had focus, so nothing gets it back.
    let one = show(t, r, [button(), modal("one")]);
    assert_eq!(r.focus().focused(), Some(one[1]));
    show(t, r, [button()]);
    assert_eq!(r.focus().focused(), None);

    r.focus_node(t, Some(page[0]));
    let one = show(t, r, [button(), modal("one")]);
    assert_eq!(r.focus().focused(), Some(one[1]));
    let two = show(t, r, [button(), modal("one"), modal("two")]);
    assert_eq!(r.focus().focused(), Some(two[2]));
    show(t, r, [button(), modal("one")]);
    assert_eq!(r.focus().focused(), Some(one[1]));
    show(t, r, [button()]);
    assert_eq!(r.focus().focused(), Some(page[0]));
}

#[test]
fn an_interactive_a11y_node_announces_click_and_focus() {
    let tree = sample_tree(
        interactive(fixed(100.0, 44.0)).label("Save"),
        Size::new(200.0, 200.0),
    );
    let button = child(&tree, &[0]);
    let mut node = AccessNode::new();
    tree.render(button).unwrap().access(&mut node);
    assert_eq!(node.role, AccessRole::Button);
    assert_eq!(node.label.as_deref(), Some("Save"));
    assert!(node
        .actions
        .contains(AccessActions::CLICK | AccessActions::FOCUS));
}

// ---------------------------------------------------------------------------
// IME
// ---------------------------------------------------------------------------

/// A minimal text field: enough to prove the IME path reaches the widget.
#[derive(Debug, Default)]
struct TextColumn {
    content: String,
    preedit: String,
    caret: silka_paint::Rect,
}

impl RenderNode for TextColumn {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_>, c: BoxConstraints) -> Size {
        c.constrain(Size::new(120.0, 24.0))
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::TextInput;
        node.value = Some(self.content.clone());
        node.actions |= AccessActions::FOCUS;
    }

    fn hit_behavior(&self) -> HitBehavior {
        HitBehavior::Opaque
    }

    fn focus_policy(&self) -> FocusPolicy {
        FocusPolicy::FOCUSABLE
    }

    fn cursor(&self) -> Option<CursorIcon> {
        Some(CursorIcon::Text)
    }

    fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
        match event {
            // Focus arrives → the IME is switched on with a caret area; focus
            // leaves → it is switched off.
            Event::Focus(crate::input::FocusEvent::Gained) => {
                self.caret = silka_paint::Rect::new(
                    ctx.bounds().origin.x,
                    ctx.bounds().origin.y,
                    1.0,
                    ctx.size().height,
                );
                ctx.request_ime(self.caret);
                ctx.request_paint();
            }
            Event::Focus(crate::input::FocusEvent::Lost) => {
                self.preedit.clear();
                ctx.disable_ime();
                ctx.request_paint();
            }
            Event::Ime(ImeEvent::Preedit { text, .. }) => {
                self.preedit.clone_from(text);
                ctx.request_paint();
                ctx.handled();
            }
            Event::Ime(ImeEvent::Commit(text)) => {
                self.content.push_str(text);
                self.preedit.clear();
                ctx.request_paint();
                ctx.handled();
            }
            // While a composition is running, the normal key path is held back
            // (§3.8).
            Event::Key(k) if k.is_pressed() && !self.preedit.is_empty() => ctx.handled(),
            Event::Key(k) if k.is_pressed() => {
                if let Some(t) = &k.text {
                    self.content.push_str(t);
                    ctx.handled();
                }
            }
            _ => {}
        }
    }
}

fn text_tree() -> (RenderTree, NodeId) {
    let mut tree = RenderTree::new();
    let root = tree.root();
    let id = tree.insert_child(
        root,
        0,
        None,
        std::any::TypeId::of::<TextColumn>(),
        Box::new(TextColumn::default()),
    );
    tree.layout(BoxConstraints::tight(Size::new(120.0, 24.0)));
    (tree, id)
}

#[test]
fn focus_turns_the_ime_on_and_losing_it_turns_it_off() {
    let (mut tree, field) = text_tree();
    let mut router = InputRouter::new();

    let entering = router.focus_node(&mut tree, Some(field));
    match entering.ime {
        Some(ImeRequest::Enable { area }) => {
            assert_eq!(
                area.size.height, 24.0,
                "the caret area is as tall as the field"
            );
        }
        other => panic!("must turn the IME on, got {other:?}"),
    }

    let leaving = router.focus_node(&mut tree, None);
    assert_eq!(leaving.ime, Some(ImeRequest::Disable));
}

#[test]
fn preedit_and_commit_reach_the_focused_field() {
    let (mut tree, field) = text_tree();
    let mut router = InputRouter::new();
    router.focus_node(&mut tree, Some(field));

    router.dispatch(
        &mut tree,
        &Event::Ime(ImeEvent::Preedit {
            text: "にほ".into(),
            cursor: Some((6, 6)),
        }),
    );
    assert_eq!(tree.node_ref::<TextColumn>(field).unwrap().preedit, "にほ");

    // During composition an ordinary key must not insert text of its own.
    let mut k = KeyEvent::pressed(KeyCode::Character('a'), ms(0));
    k.text = Some("a".into());
    router.dispatch(&mut tree, &Event::Key(k));
    assert_eq!(tree.node_ref::<TextColumn>(field).unwrap().content, "");

    router.dispatch(&mut tree, &Event::Ime(ImeEvent::Commit("日本".into())));
    let n = tree.node_ref::<TextColumn>(field).unwrap();
    assert_eq!(n.content, "日本");
    assert!(n.preedit.is_empty());
}

#[test]
fn ime_without_focus_is_disabled_rather_than_forwarded() {
    let (mut tree, _) = text_tree();
    let mut router = InputRouter::new();
    let result = router.dispatch(
        &mut tree,
        &Event::Ime(ImeEvent::Preedit {
            text: "あ".into(),
            cursor: None,
        }),
    );
    assert!(!result.handled);
}

#[test]
fn ime_is_turned_off_when_the_field_leaves_the_tree() {
    let (mut tree, field) = text_tree();
    let mut router = InputRouter::new();
    router.focus_node(&mut tree, Some(field));

    tree.remove_subtree(field);
    let result = router.sync(&mut tree);
    assert_eq!(result.ime, Some(ImeRequest::Disable));
    assert_eq!(router.focus().focused(), None);
}

#[test]
fn the_ime_area_is_resent_only_when_it_changes() {
    let (mut tree, field) = text_tree();
    let mut router = InputRouter::new();
    assert!(matches!(
        router.focus_node(&mut tree, Some(field)).ime,
        Some(ImeRequest::Enable { .. })
    ));
    // Focusing the same node again: nothing changes at all.
    let once_more = router.focus_node(&mut tree, Some(field));
    assert_eq!(once_more.ime, None);
    assert!(!once_more.focus.changed());
}

// ---------------------------------------------------------------------------
// Velocity in the router
// ---------------------------------------------------------------------------

#[test]
fn the_router_records_velocity_for_the_spring_handoff() {
    let mut tree = sample_tree(interactive(fixed(200.0, 200.0)), Size::new(200.0, 200.0));
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &press_down(Point::new(10.0, 10.0), ms(0)));
    for i in 1..=5 {
        let t = ms(i * 10);
        router.dispatch(
            &mut tree,
            &motion(Point::new(10.0, 10.0 + 6.0 * i as f32), t),
        );
    }
    let v = router.velocity(PointerId::MOUSE);
    assert!(
        (v.y - 600.0).abs() < 20.0,
        "the handoff velocity is off: {v:?}"
    );
    assert!(v.x.abs() < 1.0);
}

#[test]
fn a_new_gesture_does_not_inherit_the_old_velocity() {
    let mut tree = sample_tree(interactive(fixed(200.0, 200.0)), Size::new(200.0, 200.0));
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &press_down(Point::new(10.0, 10.0), ms(0)));
    for i in 1..=5 {
        router.dispatch(
            &mut tree,
            &motion(Point::new(10.0, 10.0 + 20.0 * i as f32), ms(i * 10)),
        );
    }
    router.dispatch(&mut tree, &release(Point::new(10.0, 110.0), ms(60)));
    assert!(router.velocity(PointerId::MOUSE).magnitude() > 100.0);

    router.dispatch(&mut tree, &press_down(Point::new(10.0, 110.0), ms(2000)));
    assert_eq!(
        router.velocity(PointerId::MOUSE).magnitude(),
        0.0,
        "a new press clears the history"
    );
}

#[test]
fn a_fling_is_handed_to_the_spring_with_its_velocity() {
    use crate::animation::SpringValue;

    let mut tree = sample_tree(interactive(fixed(200.0, 400.0)), Size::new(200.0, 400.0));
    let mut router = InputRouter::new();

    // One upward fling, like throwing a list.
    router.dispatch(&mut tree, &press_down(Point::new(100.0, 300.0), ms(0)));
    for i in 1..=5 {
        router.dispatch(
            &mut tree,
            &motion(Point::new(100.0, 300.0 - 18.0 * i as f32), ms(i * 10)),
        );
    }
    router.dispatch(&mut tree, &release(Point::new(100.0, 210.0), ms(50)));

    let v = router.velocity(PointerId::MOUSE).clamp_magnitude(4000.0);
    assert!(v.y < -1000.0, "an upward throw: {v:?}");

    // This is the §3.5 handoff: the spring continues the finger's motion with
    // no seam.
    let mut offset = SpringValue::new(Point::new(0.0, 0.0));
    offset.set_target(Point::new(0.0, -320.0));
    offset.hand_off(v);
    assert_eq!(offset.velocity().y, v.y);
    assert!(offset.is_animating());
}

// ---------------------------------------------------------------------------
// on_press + per-state appearance (the `demo-end-to-end` milestone)
// ---------------------------------------------------------------------------

#[test]
fn on_press_is_called_once_per_click_or_keyboard_activation() {
    use std::cell::Cell;
    use std::rc::Rc;

    let n = Rc::new(Cell::new(0u32));
    let note_down = n.clone();
    let mut tree = sample_tree(
        interactive(fixed(100.0, 44.0))
            .label("Add")
            .on_press(move || note_down.set(note_down.get() + 1)),
        Size::new(200.0, 100.0),
    );
    let mut router = InputRouter::new();
    let button = child(&tree, &[0]);

    router.dispatch(&mut tree, &press_down(Point::new(50.0, 20.0), ms(0)));
    assert_eq!(n.get(), 0, "pressing alone does not activate yet");
    router.dispatch(&mut tree, &release(Point::new(50.0, 20.0), ms(40)));
    assert_eq!(n.get(), 1);

    // Space activates the focused node — the keyboard is not a second-class
    // citizen.
    router.dispatch(
        &mut tree,
        &Event::Key(KeyEvent::pressed(KeyCode::Named(NamedKey::Space), ms(80))),
    );
    assert_eq!(n.get(), 2);
    assert_eq!(
        activation(&tree, button),
        2,
        "the count and the callback agree"
    );
}

#[test]
fn pressing_then_dragging_out_does_not_call_on_press() {
    use std::cell::Cell;
    use std::rc::Rc;

    let n = Rc::new(Cell::new(0u32));
    let note_down = n.clone();
    let mut tree = sample_tree(
        interactive(fixed(100.0, 44.0)).on_press(move || note_down.set(note_down.get() + 1)),
        Size::new(400.0, 200.0),
    );
    let mut router = InputRouter::new();

    router.dispatch(&mut tree, &press_down(Point::new(50.0, 20.0), ms(0)));
    router.dispatch(&mut tree, &motion(Point::new(300.0, 150.0), ms(20)));
    router.dispatch(&mut tree, &release(Point::new(300.0, 150.0), ms(40)));
    assert_eq!(
        n.get(),
        0,
        "released outside the shape = cancelled, like AppKit"
    );
}

#[test]
fn a_disabled_button_never_calls_on_press() {
    use std::cell::Cell;
    use std::rc::Rc;

    let n = Rc::new(Cell::new(0u32));
    let note_down = n.clone();
    let mut tree = sample_tree(
        interactive(fixed(100.0, 44.0))
            .disabled(true)
            .on_press(move || note_down.set(note_down.get() + 1)),
        Size::new(200.0, 100.0),
    );
    let mut router = InputRouter::new();
    router.dispatch(&mut tree, &press_down(Point::new(50.0, 20.0), ms(0)));
    router.dispatch(&mut tree, &release(Point::new(50.0, 20.0), ms(40)));
    assert_eq!(n.get(), 0);
}

#[test]
fn the_background_follows_state_and_its_corners_match_the_hit_shape() {
    use silka_paint::Color;

    let idle = Color::hex(0x0A84FF);
    let hover = Color::hex(0x409CFF);
    let press_color = Color::hex(0x0060DF);
    let corner = Corners::uniform(10.0, CornerStyle::squircle());

    let mut tree = sample_tree(
        interactive(fixed(100.0, 44.0))
            .corners(corner)
            .background(idle)
            .hover_background(hover)
            .press_background(press_color),
        Size::new(200.0, 100.0),
    );
    let mut router = InputRouter::new();
    let button = child(&tree, &[0]);

    // The **target** the springs are aimed at: the state's colour, arrived at
    // over several frames rather than cut to (see the spring tests in
    // `tree::interactive_tests`).
    let destination = |tree: &RenderTree| {
        tree.node_ref::<Interactive>(button)
            .expect("button node")
            .target_decoration()
    };
    assert_eq!(destination(&tree).background, idle);
    // The shape that is drawn = the shape that is hit-tested (§3.6).
    assert_eq!(destination(&tree).corners, corner);

    router.dispatch(&mut tree, &motion(Point::new(50.0, 20.0), ms(0)));
    assert_eq!(destination(&tree).background, hover);

    router.dispatch(&mut tree, &press_down(Point::new(50.0, 20.0), ms(10)));
    assert_eq!(destination(&tree).background, press_color);

    router.dispatch(&mut tree, &release(Point::new(50.0, 20.0), ms(30)));
    assert_eq!(
        destination(&tree).background,
        hover,
        "still over the button"
    );

    // And once the springs have settled, what is drawn equals that target.
    tree.settle_motion();
    let drawn = tree
        .node_ref::<Interactive>(button)
        .expect("button node")
        .current_decoration();
    assert_eq!(drawn.background, hover);
    assert_eq!(drawn.corners, corner);
}

#[test]
fn the_focus_ring_is_drawn_only_while_the_node_holds_focus() {
    use silka_paint::{Color, Command, Scene};

    let mut tree = sample_tree(
        interactive(fixed(100.0, 44.0))
            .corners(Corners::uniform(8.0, CornerStyle::Arc))
            .background(Color::hex(0x0A84FF))
            .focus_ring(2.0, Color::hex(0xFFFFFF)),
        Size::new(200.0, 100.0),
    );

    let bordered_box = |tree: &mut RenderTree| {
        let mut scene = Scene::new(Color::BLACK);
        tree.paint_into(&mut scene);
        scene
            .commands()
            .iter()
            .filter(|c| matches!(c, Command::Quad(q) if q.border_width > 0.0))
            .count()
    };
    assert_eq!(bordered_box(&mut tree), 0);

    let mut router = InputRouter::new();
    router.dispatch(&mut tree, &press_down(Point::new(50.0, 20.0), ms(0)));
    router.dispatch(&mut tree, &release(Point::new(50.0, 20.0), ms(20)));
    assert!(
        tree.node_ref::<Interactive>(child(&tree, &[0]))
            .unwrap()
            .focused
    );
    // The ring grows in on a spring, so this test settles it first: what is
    // being asserted here is *that it is drawn*, not how it arrives (that is
    // `tree::interactive_tests`).
    tree.settle_motion();
    assert_eq!(bordered_box(&mut tree), 1, "the focus ring appears");
}

/// Scheduling a frame is not enough: the frame lays out and repaints only what
/// is marked, so a request has to reach the node that made it.
#[test]
fn a_layout_request_from_an_event_reaches_the_node() {
    #[derive(Debug, Default)]
    struct Grows {
        width: f32,
    }
    impl RenderNode for Grows {
        fn layout(&mut self, _ctx: &mut LayoutCtx<'_>, c: BoxConstraints) -> Size {
            c.constrain(Size::new(20.0 + self.width, 20.0))
        }
        fn access(&self, node: &mut AccessNode) {
            node.role = AccessRole::Container;
        }
        fn hit_behavior(&self) -> HitBehavior {
            HitBehavior::Opaque
        }
        fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
            if matches!(event, Event::Pointer(p) if p.phase == PointerPhase::Down) {
                self.width += 10.0;
                ctx.request_layout();
            }
        }
    }

    let mut tree = RenderTree::new();
    let root = tree.root();
    let node = tree.insert_child(
        root,
        0,
        None,
        std::any::TypeId::of::<Grows>(),
        Box::new(Grows::default()),
    );
    let window = BoxConstraints::loose(Size::new(100.0, 100.0));
    tree.perform_layout(window);
    assert_eq!(tree.size(node).width, 20.0);

    let press = InputRouter::new().dispatch(&mut tree, &press_down(Point::new(5.0, 5.0), ms(0)));
    assert_eq!(press.click_count, 1);
    tree.perform_layout(window);
    assert_eq!(tree.size(node).width, 30.0);
}
