//! Tags, scaled children and nodes that take the input of their subtree.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use silka_paint::{Color, Command, Point, Rect, Size, Transform};

use super::*;
use crate::input::{
    hit_test, Event, EventCtx, FocusDirection, FocusPolicy, HitBehavior, InputRouter, KeyCode,
    KeyEvent, NamedKey, PointerButton, PointerEvent, PointerPhase, ScrollDelta, ScrollEvent,
    ScrollPhase,
};
use crate::scheduler::Dirty;
use crate::view::{
    column, expanded, fixed, interactive, reconcile, row, tagged, viewport, Builder, View, ViewNode,
};

/// Everything the wrapper was handed.
type Log = Rc<RefCell<Vec<Event>>>;

/// A wrapper that can scale its child and take its input.
#[derive(Clone)]
struct Wrap {
    scale: f32,
    takes: bool,
    log: Log,
}

impl RenderNode for Wrap {
    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let child = ctx.child(0);
        let size = ctx.layout_child(child, constraints.loosen());
        ctx.place_child(child, Point::ZERO);
        constraints.constrain(Size::new(size.width * self.scale, size.height * self.scale))
    }
    fn paint(&self, ctx: &mut PaintCtx<'_>) {
        ctx.with_transform(Transform::uniform_scale(self.scale), |ctx| {
            ctx.paint_children()
        });
    }
    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Group;
        node.label = Some("wrap".into());
    }
    fn child_scale(&self) -> f32 {
        self.scale
    }
    fn intercepts_input(&self) -> bool {
        self.takes
    }
    fn hit_behavior(&self) -> HitBehavior {
        HitBehavior::Opaque
    }
    fn focus_policy(&self) -> FocusPolicy {
        if self.takes {
            FocusPolicy::FOCUSABLE
        } else {
            FocusPolicy::NONE
        }
    }
    fn event(&mut self, _ctx: &mut EventCtx<'_>, event: &Event) {
        self.log.borrow_mut().push(event.clone());
    }
}

impl ViewNode for Wrap {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(self.clone())
    }
    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        *node.downcast_mut::<Wrap>().unwrap() = self.clone();
        Dirty::LAYOUT
    }
}

fn wrap(scale: f32, takes: bool, log: &Log, child: impl Into<View>) -> View {
    Builder::new(Wrap {
        scale,
        takes,
        log: log.clone(),
    })
    .child(child)
    .into()
}

fn window(tree: &mut RenderTree, view: impl Into<View>) {
    reconcile(tree, view);
    tree.layout(BoxConstraints::tight(Size::new(400.0, 300.0)));
}

fn tag_rect(tree: &RenderTree, tag: &str) -> Rect {
    tree.bounds(tree.find_tag(&tag.into()).expect(tag))
}

fn pointer(phase: PointerPhase, x: f32, y: f32) -> Event {
    Event::Pointer(
        PointerEvent::new(phase, Point::new(x, y), Duration::ZERO).button(PointerButton::Primary),
    )
}

#[test]
fn a_tag_changes_no_layout_not_even_of_a_growing_child() {
    let build = |tag: bool| {
        let child = |name: &str, v: View| if tag { tagged(name, v) } else { v };
        row([
            child("a", fixed(50.0, 20.0).into()),
            child("b", expanded(fixed(10.0, 20.0)).into()),
        ])
    };
    let (mut plain, mut named) = (RenderTree::new(), RenderTree::new());
    window(&mut plain, build(false));
    window(&mut named, build(true));
    assert_eq!(plain.len(), named.len(), "a tag is not a node");
    assert_eq!(tag_rect(&named, "b"), Rect::new(50.0, 0.0, 350.0, 20.0));
    let grown = |t: &RenderTree| t.bounds(t.children(t.children(t.root())[0])[1]);
    assert_eq!(grown(&plain), grown(&named));
}

#[test]
fn tags_follow_the_diff() {
    let mut tree = RenderTree::new();
    window(&mut tree, tagged("outer", tagged("inner", fixed(9.0, 9.0))));
    let id = tree.find_tag(&"inner".into()).unwrap();
    assert_eq!(
        tree.tags(id),
        &[ViewTag::new("inner"), ViewTag::new("outer")]
    );
    window(&mut tree, tagged("other", fixed(9.0, 9.0)));
    assert_eq!(tree.find_tag(&"other".into()), Some(id));
    assert_eq!(tree.find_tag(&"inner".into()), None);
}

#[test]
fn scaled_children_are_hit_and_measured_where_they_are_drawn() {
    let log = Log::default();
    let mut tree = RenderTree::new();
    window(
        &mut tree,
        column([
            View::from(fixed(10.0, 30.0)),
            wrap(
                2.0,
                false,
                &log,
                column([
                    tagged("a", interactive(fixed(40.0, 20.0))),
                    tagged("b", interactive(fixed(40.0, 20.0))),
                ]),
            ),
        ])
        .cross(CrossAlign::Start),
    );
    assert_eq!(tag_rect(&tree, "b"), Rect::new(0.0, 70.0, 80.0, 40.0));
    let b = tree.find_tag(&"b".into()).unwrap();
    let hit = hit_test(&tree, Point::new(60.0, 80.0));
    assert_eq!(hit.local_of(b), Some(Point::new(30.0, 5.0)));
    assert_eq!(
        tree.to_local(b, Point::new(60.0, 80.0)),
        Point::new(30.0, 5.0)
    );
    let space = tree.parent(tree.parent(b).unwrap()).unwrap();
    assert_eq!(tree.rect_in(b, space), Rect::new(0.0, 40.0, 80.0, 40.0));
}

#[test]
fn shrunken_content_is_not_culled_by_the_clip_of_its_full_size() {
    let log = Log::default();
    let mut tree = RenderTree::new();
    // 600 points tall at half size: all of it fits into the 300 point viewport.
    let content = column(
        (0..6).map(|i| View::from(fixed(100.0, 100.0).background(Color::hex(0x101010 * (i + 1))))),
    );
    window(&mut tree, viewport(wrap(0.5, false, &log, content)));
    let quads = tree
        .paint()
        .commands()
        .iter()
        .filter(|c| matches!(c, Command::Quad(_)))
        .count();
    assert_eq!(quads, 6);
}

#[test]
fn a_node_that_takes_input_comes_before_its_content() {
    let log = Log::default();
    let presses = Rc::new(RefCell::new(0));
    let view = |takes: bool| {
        let count = presses.clone();
        wrap(
            1.0,
            takes,
            &log,
            interactive(fixed(100.0, 50.0))
                .label("Save")
                .on_press(move || *count.borrow_mut() += 1),
        )
    };
    let mut tree = RenderTree::new();
    let mut router = InputRouter::new();
    window(&mut tree, view(false));
    let button = tree.children(tree.children(tree.root())[0])[0];

    router.dispatch(&mut tree, &pointer(PointerPhase::Down, 10.0, 10.0));
    router.dispatch(&mut tree, &pointer(PointerPhase::Up, 10.0, 10.0));
    assert_eq!(*presses.borrow(), 1);
    assert_eq!(router.focus().focused(), Some(button));

    // Switched on: the focus the button still has must go.
    window(&mut tree, view(true));
    router.sync(&mut tree);
    assert_eq!(router.focus().focused(), None);
    log.borrow_mut().clear();
    router.dispatch(&mut tree, &pointer(PointerPhase::Move, 12.0, 10.0));
    router.dispatch(&mut tree, &pointer(PointerPhase::Down, 12.0, 10.0));
    router.dispatch(&mut tree, &pointer(PointerPhase::Up, 12.0, 10.0));
    assert_eq!(*presses.borrow(), 1, "the button was not pressed");
    assert!(!router
        .hover_of(crate::input::PointerId::MOUSE)
        .contains(&button));
    assert!(log.borrow().len() >= 3);

    // Tab reaches the wrapper and never the button; keys go to the wrapper.
    router.move_focus(&mut tree, FocusDirection::Next);
    let wrapper = tree.parent(button);
    assert_eq!(router.focus().focused(), wrapper);
    router.move_focus(&mut tree, FocusDirection::Next);
    assert_eq!(router.focus().focused(), wrapper);
    let space = KeyEvent::pressed(KeyCode::Named(NamedKey::Space), Duration::ZERO);
    router.dispatch(&mut tree, &Event::Key(space));
    assert_eq!(*presses.borrow(), 1);
    assert!(tree.access_tree(None).find_label("Save").is_none());
    assert!(tree.access_tree(None).find_label("wrap").is_some());
}

#[test]
fn content_whose_input_is_taken_still_scrolls() {
    let log = Log::default();
    let mut tree = RenderTree::new();
    window(
        &mut tree,
        wrap(
            1.0,
            true,
            &log,
            viewport(tagged("tall", fixed(50.0, 900.0))),
        ),
    );
    let mut router = InputRouter::new();
    let scroll = Event::Scroll(ScrollEvent {
        id: crate::input::PointerId::MOUSE,
        position: Point::new(10.0, 10.0),
        delta: ScrollDelta::Points { x: 0.0, y: -40.0 },
        phase: ScrollPhase::Changed,
        modifiers: Default::default(),
        time: Duration::ZERO,
    });
    assert!(router.dispatch(&mut tree, &scroll).handled);
    tree.flush_layout();
    assert_eq!(tag_rect(&tree, "tall").origin.y, -40.0);
}
