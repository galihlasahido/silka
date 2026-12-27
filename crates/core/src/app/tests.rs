//! Lifecycle verification **without a GPU**: this whole file runs headless.
//!
//! What is proven here is exactly the five things that make this seam
//! trustworthy: the first frame produces a scene, a signal change schedules a
//! frame, only the relevant subtree is rebuilt, the scene changes with it, and
//! without a signal change there is no frame at all.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use silka_paint::{Color, Command, Point, Quad, Scene, Size};

use crate::input::{
    Event, FocusDirection, KeyCode, KeyEvent, NamedKey, PointerButton, PointerEvent, PointerPhase,
};
use crate::scheduler::{Dirty, Wake};
use crate::signals::{list, use_signal, Key, Signal};
use crate::tree::TextDirection;
use crate::view::{column, fixed, interactive, row, View};

use super::*;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Every quad in the scene, in draw order.
fn quads(scene: &Scene) -> Vec<Quad> {
    scene
        .commands()
        .iter()
        .filter_map(|c| match c {
            Command::Quad(q) => Some(q.clone()),
            _ => None,
        })
        .collect()
}

/// The height of every quad — a scene fingerprint that is easy to read.
fn height(scene: &Scene) -> Vec<f32> {
    quads(scene).iter().map(|q| q.rect.size.height).collect()
}

/// Sample application: one counter in the root scope, two child components.
/// Only the `"number"` component **reads** the counter.
fn app_counter() -> (AppRuntime, Rc<Cell<Option<Signal<i32>>>>) {
    let handle: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let save = handle.clone();
    let ui = app(move |_cx| {
        let count = use_signal(|| 0i32);
        save.set(Some(count));
        column([
            component("title", |_| {
                fixed(80.0, 20.0).background(Color::WHITE).into()
            }),
            component("number", move |_| {
                fixed(40.0, 20.0 + count.get() as f32 * 10.0)
                    .background(Color::WHITE)
                    .into()
            }),
        ])
        .into()
    })
    .sized(320.0, 240.0);
    (ui, handle)
}

/// The `i`-th component anchor under the root column.
fn anchor(ui: &AppRuntime, i: usize) -> crate::tree::NodeId {
    let root = ui.tree().root();
    let column_view = ui.tree().children(root)[0];
    ui.tree().children(column_view)[i]
}

// ---------------------------------------------------------------------------
// (a)+(b) the first frame
// ---------------------------------------------------------------------------

#[test]
fn the_first_frame_builds_the_tree_and_the_scene() {
    let (mut ui, handle) = app_counter();

    // Before the first frame: the tree is still empty, but a frame is already
    // scheduled.
    assert!(
        !ui.is_idle(),
        "the first frame must be scheduled from construction"
    );
    assert_eq!(ui.tree().len(), 1, "only the root node so far");

    let report = ui.frame();

    assert_eq!(report.rebuilt, 1, "only the root scope is built");
    // column + 2 component anchors + 2 leaves.
    assert_eq!(report.diff.created, 5);
    assert_eq!(report.diff.removed, 0);
    assert_eq!(report.size, Size::new(320.0, 240.0));

    assert_eq!(height(ui.scene()), vec![20.0, 20.0]);
    assert!(handle.get().is_some(), "use_signal runs in the root scope");
    assert_eq!(ui.runtime().live_scopes(), 3, "root + two components");
}

#[test]
fn the_scene_uses_the_background_color_from_the_token() {
    let (mut ui, _) = app_counter();
    ui.set_clear_color(Color::hex(0x1C1C1E));
    ui.frame();
    assert_eq!(ui.scene().clear_color(), Color::hex(0x1C1C1E));
}

// ---------------------------------------------------------------------------
// (c)+(d) a signal change → rebuild the subtree only
// ---------------------------------------------------------------------------

#[test]
fn a_signal_change_rebuilds_only_the_subtree_that_reads_it() {
    let (mut ui, handle) = app_counter();
    ui.frame();

    let count = handle.get().unwrap();
    let title_anchor = anchor(&ui, 0);
    let number_anchor = anchor(&ui, 1);
    let title_leaf = ui.tree().children(title_anchor)[0];

    count.set(3);

    let report = ui.frame();

    // (d) — one scope rebuilt, and not a single new node.
    assert_eq!(report.rebuilt, 1, "only the 'number' component");
    assert_eq!(report.diff.created, 0);
    assert_eq!(report.diff.replaced, 0);
    assert_eq!(report.diff.removed, 0);
    assert_eq!(report.diff.moved, 0);
    assert_eq!(report.diff.reused, 1, "only the 'number' leaf is diffed");
    assert_eq!(report.diff.updated, 1);

    // The neighbour node keeps its identity: it never entered the diff path.
    assert_eq!(anchor(&ui, 0), title_anchor);
    assert_eq!(anchor(&ui, 1), number_anchor);
    assert_eq!(ui.tree().children(title_anchor)[0], title_leaf);

    // The scene changes exactly in line with the new value.
    assert_eq!(height(ui.scene()), vec![20.0, 50.0]);
}

#[test]
fn the_root_scope_is_not_dirtied_when_only_its_child_reads() {
    let (mut ui, handle) = app_counter();
    ui.frame();
    let count = handle.get().unwrap();

    count.set(1);
    assert_eq!(
        ui.runtime().dirty_len(),
        1,
        "only one scope subscribes to the counter"
    );
    assert!(!ui.runtime().is_dirty(ui.root_scope()));
}

#[test]
fn a_component_that_reads_nothing_is_never_rebuilt() {
    let build_title = Rc::new(Cell::new(0u32));
    let count_up = build_title.clone();
    let handle: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let save = handle.clone();

    let mut ui = app(move |_cx| {
        let count = use_signal(|| 0i32);
        save.set(Some(count));
        let count_up = count_up.clone();
        column([
            component("title", move |_| {
                count_up.set(count_up.get() + 1);
                fixed(80.0, 20.0).background(Color::WHITE).into()
            }),
            component("number", move |_| {
                fixed(40.0, 20.0 + count.get() as f32 * 10.0)
                    .background(Color::WHITE)
                    .into()
            }),
        ])
        .into()
    })
    .sized(320.0, 240.0);

    ui.frame();
    assert_eq!(build_title.get(), 1);

    for n in 1..=3 {
        handle.get().unwrap().set(n);
        ui.frame();
    }
    assert_eq!(
        build_title.get(),
        1,
        "the neighbouring component must not be rebuilt at all"
    );
    assert_eq!(height(ui.scene()), vec![20.0, 50.0]);
}

#[test]
fn a_root_rebuild_reenters_every_retained_child() {
    // The `drain_dirty` contract: pruning descendants is sound only if
    // rebuilding an ancestor really does re-enter each of its children.
    let entering = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let note_down = entering.clone();
    let handle: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let save = handle.clone();

    let mut ui = app(move |_cx| {
        let root = use_signal(|| 0i32);
        save.set(Some(root));
        let _ = root.get(); // the root itself subscribes
        let note_down = note_down.clone();
        column([
            component("a", {
                let note_down = note_down.clone();
                move |_| {
                    note_down.borrow_mut().push("a");
                    fixed(10.0, 10.0).into()
                }
            }),
            component("b", move |_| {
                note_down.borrow_mut().push("b");
                fixed(10.0, 10.0).into()
            }),
        ])
        .into()
    })
    .sized(200.0, 200.0);

    ui.frame();
    assert_eq!(*entering.borrow(), vec!["a", "b"]);

    handle.get().unwrap().set(1);
    ui.frame();
    assert_eq!(
        *entering.borrow(),
        vec!["a", "b", "a", "b"],
        "a retained child must be entered again"
    );
    assert_eq!(ui.runtime().live_scopes(), 3, "no scope is born");
}

// ---------------------------------------------------------------------------
// (e) idle = zero
// ---------------------------------------------------------------------------

#[test]
fn without_a_signal_change_no_frame_is_scheduled() {
    let (mut ui, handle) = app_counter();
    ui.frame();

    // (e) — after the first frame, genuinely idle.
    assert!(ui.is_idle());
    assert_eq!(ui.pending(), Dirty::NONE);

    // Reading a signal wakes nothing.
    let count = handle.get().unwrap();
    assert_eq!(count.peek(), 0);
    assert!(ui.is_idle());

    // Neither does writing the same value.
    assert!(!count.set_if_changed(0));
    assert!(ui.is_idle(), "an unchanged value does not schedule a frame");

    // Only a real change schedules anything.
    count.set(1);
    assert!(!ui.is_idle());
    assert_eq!(ui.pending(), Dirty::LAYOUT | Dirty::PAINT);

    ui.frame();
    assert!(ui.is_idle(), "a served frame returns to idle");
}

#[test]
fn a_signal_nobody_reads_does_not_wake_the_renderer() {
    let (mut ui, _) = app_counter();
    ui.frame();

    let orphan = ui.runtime().signal(0i32);
    orphan.set(99);
    assert!(ui.is_idle(), "no component subscribes → zero work");
}

#[test]
fn a_repeated_frame_without_changes_does_no_work() {
    let (mut ui, _) = app_counter();
    ui.frame();
    let before = height(ui.scene());

    // A frame the OS asks for (expose) may happen even with nothing dirty.
    let report = ui.frame();
    assert!(report.is_noop());
    assert_eq!(report.reason, Dirty::NONE);
    assert_eq!(height(ui.scene()), before);
    assert!(ui.is_idle());
}

// ---------------------------------------------------------------------------
// The wiring into the scheduler
// ---------------------------------------------------------------------------

#[test]
fn on_wake_forwards_the_schedule_to_the_shell() {
    let (mut ui, handle) = app_counter();
    ui.frame();

    let trace = Rc::new(RefCell::new(Vec::<Wake>::new()));
    let record = trace.clone();
    ui.on_wake(move |w| record.borrow_mut().push(w));

    let count = handle.get().unwrap();
    count.set(1);
    assert_eq!(*trace.borrow(), vec![Wake::Schedule]);

    // A second write to the same signal marks no new scope, so it never
    // reaches the scheduler at all — the platform is not poked twice for one
    // and the same frame.
    count.set(2);
    assert_eq!(*trace.borrow(), vec![Wake::Schedule]);

    // Even a genuinely different source only finds the frame already
    // scheduled.
    assert_eq!(ui.request(Dirty::EXTERNAL), Wake::AlreadyScheduled);
    assert_eq!(
        *trace.borrow(),
        vec![Wake::Schedule, Wake::AlreadyScheduled]
    );
}

#[test]
fn batch_merges_many_writes_into_one_build() {
    let (mut ui, handle) = app_counter();
    ui.frame();

    let trace = Rc::new(RefCell::new(Vec::<Wake>::new()));
    let record = trace.clone();
    ui.on_wake(move |w| record.borrow_mut().push(w));

    let count = handle.get().unwrap();
    let rt = ui.runtime().clone();
    rt.batch(|| {
        count.set(1);
        count.set(2);
        count.set(3);
    });
    assert_eq!(*trace.borrow(), vec![Wake::Schedule], "one wake per batch");

    let report = ui.frame();
    assert_eq!(report.rebuilt, 1);
    assert_eq!(height(ui.scene()), vec![20.0, 50.0]);
}

#[test]
fn resize_schedules_layout_without_rebuilding_components() {
    let (mut ui, _) = app_counter();
    ui.frame();
    assert!(ui.is_idle());

    assert!(ui.resize(Size::new(400.0, 300.0)));
    assert_eq!(ui.pending(), Dirty::SURFACE | Dirty::LAYOUT);

    let report = ui.frame();
    assert_eq!(report.rebuilt, 0, "a resize does not rebuild components");
    assert_eq!(report.size, Size::new(400.0, 300.0));

    assert!(!ui.resize(Size::new(400.0, 300.0)), "same size = zero work");
    assert!(ui.is_idle());
}

// ---------------------------------------------------------------------------
// Identity & dynamic lists
// ---------------------------------------------------------------------------

#[test]
fn a_keyed_list_keeps_state_when_its_order_changes() {
    let mut ui = app(|cx| {
        let order: Signal<Vec<i64>> = cx.expect_env();
        row(list(
            order.get(),
            |id| Key::num(*id),
            |id| {
                let id = *id;
                component(Key::num(id), move |_| {
                    // Per-row local state: created once, tied to its key.
                    let height = use_signal(|| 10.0 + id as f32);
                    fixed(20.0, height.get()).background(Color::WHITE).into()
                })
            },
        ))
        .into()
    })
    .with_env(|rt| rt.signal(vec![1i64, 2, 3]))
    .sized(320.0, 240.0);

    ui.frame();
    assert_eq!(height(ui.scene()), vec![11.0, 12.0, 13.0]);
    let alive = ui.runtime().live_scopes();

    let order: Signal<Vec<i64>> = ui.env().unwrap();
    order.set(vec![3, 2, 1]);
    let report = ui.frame();

    assert_eq!(report.rebuilt, 1, "the root is what reads the list");
    assert_eq!(report.diff.created, 0, "no row is born");
    assert_eq!(report.diff.removed, 0, "no row dies");
    assert_eq!(ui.runtime().live_scopes(), alive);
    // State follows its key, not its position.
    assert_eq!(height(ui.scene()), vec![13.0, 12.0, 11.0]);
}

#[test]
fn a_shrinking_list_drops_scopes_and_nodes() {
    // `component()` already creates its own scope, so `list()` is not used
    // here — using both together would give every row two scopes.
    let mut ui = app(|cx| {
        let order: Signal<Vec<i64>> = cx.expect_env();
        row(order
            .get()
            .into_iter()
            .map(|id| {
                component(Key::num(id), move |_| {
                    fixed(20.0, 10.0 + id as f32)
                        .background(Color::WHITE)
                        .into()
                })
            })
            .collect::<Vec<_>>())
        .into()
    })
    .with_env(|rt| rt.signal(vec![1i64, 2, 3]))
    .sized(320.0, 240.0);

    ui.frame();
    assert_eq!(ui.runtime().live_scopes(), 4);

    let order: Signal<Vec<i64>> = ui.env().unwrap();
    order.set(vec![1, 3]);
    let report = ui.frame();

    assert_eq!(report.rebuilt, 1);
    assert_eq!(report.diff.removed, 2, "anchor + leaf belonging to key 2");
    assert_eq!(height(ui.scene()), vec![11.0, 13.0]);
    assert_eq!(
        ui.runtime().live_scopes(),
        3,
        "the scope of key 2 is dropped too"
    );
}

// ---------------------------------------------------------------------------
// Other contracts that travel through this cycle
// ---------------------------------------------------------------------------

#[test]
fn component_anchors_are_transparent_to_layout() {
    let mut plain =
        app(|_| column([fixed(40.0, 20.0), fixed(60.0, 30.0)]).into()).sized(200.0, 200.0);
    let mut with_components = app(|_| {
        column([
            component("a", |_| fixed(40.0, 20.0).into()),
            component("b", |_| fixed(60.0, 30.0).into()),
        ])
        .into()
    })
    .sized(200.0, 200.0);

    let a = plain.frame();
    let b = with_components.frame();
    assert_eq!(a.size, b.size);

    // Leaf sizes & positions must be identical to the component-free version.
    let geometry = |ui: &AppRuntime| -> Vec<(Size, Point)> {
        let root = ui.tree().root();
        let column_view = ui.tree().children(root)[0];
        ui.tree()
            .children(column_view)
            .iter()
            .map(|c| {
                // Descend past the component anchor when there is one.
                let leaf = match ui.tree().render(*c) {
                    Some(n) if n.downcast_ref::<ComponentBox>().is_some() => {
                        ui.tree().children(*c)[0]
                    }
                    _ => *c,
                };
                (ui.tree().size(leaf), ui.tree().global_offset(leaf))
            })
            .collect()
    };
    assert_eq!(geometry(&plain), geometry(&with_components));
}

#[test]
fn the_a11y_tree_comes_from_the_same_frame_geometry() {
    let mut ui = app(|_| {
        column([component("content", |_| {
            fixed(80.0, 20.0).label("Save").into()
        })])
        .into()
    })
    .sized(200.0, 200.0);
    ui.frame();

    let tree = ui.access_tree();
    let entry = tree
        .find_label("Save")
        .expect("the label reaches the a11y tree");
    assert_eq!(entry.bounds.size, Size::new(80.0, 20.0));
    assert_eq!(tree.focus(), tree.root(), "nothing is focused yet");
}

#[test]
fn input_flows_into_the_tree_produced_by_this_cycle() {
    let mut ui = app(|_| {
        component("button", |_| {
            interactive(fixed(120.0, 44.0).background(Color::WHITE))
                .label("Save")
                .into()
        })
    })
    .sized(320.0, 240.0);
    ui.frame();
    assert!(ui.is_idle());

    let press = PointerEvent::new(PointerPhase::Down, Point::new(20.0, 20.0), Duration::ZERO)
        .button(PointerButton::Primary);
    let result = ui.dispatch(&Event::Pointer(press));

    assert!(result.handled);
    assert!(!result.dirty.is_empty());
    assert!(!ui.is_idle(), "input that has an effect schedules a frame");

    ui.frame();
    assert!(ui.is_idle());
    assert!(ui.router().focus().focused().is_some(), "focus moves too");
}

#[test]
fn rtl_direction_is_forwarded_to_the_tree() {
    let mut ui = app(|_| column([fixed(10.0, 10.0)]).into()).sized(100.0, 100.0);
    ui.frame();
    assert!(ui.set_direction(TextDirection::Rtl));
    assert_eq!(ui.tree().direction(), TextDirection::Rtl);
    assert!(!ui.is_idle());
    ui.frame();
    assert!(ui.is_idle());
}

#[test]
fn two_applications_on_one_thread_do_not_disturb_each_other() {
    let (mut one, p1) = app_counter();
    let (mut two, p2) = app_counter();
    one.frame();
    two.frame();

    p1.get().unwrap().set(5);
    assert!(!one.is_idle());
    assert!(
        two.is_idle(),
        "another application's signal does not wake this one"
    );

    one.frame();
    assert_eq!(height(one.scene()), vec![20.0, 70.0]);
    assert_eq!(height(two.scene()), vec![20.0, 20.0]);
    assert!(p2.get().is_some());
}

#[test]
fn a_component_outside_a_build_is_a_clear_error() {
    let result = std::panic::catch_unwind(|| {
        let _ = component("liar", |_| fixed(1.0, 1.0).into());
    });
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Animation: who schedules the next frame
// ---------------------------------------------------------------------------

/// A node with one spring that can be retargeted through props — the same
/// shape as an overlay panel or a button entering its loading state.
#[derive(Debug)]
struct Moving {
    value: crate::animation::SpringValue<f32>,
}

impl crate::tree::RenderNode for Moving {
    fn layout(
        &mut self,
        _ctx: &mut crate::tree::LayoutCtx<'_>,
        constraints: crate::tree::BoxConstraints,
    ) -> Size {
        constraints.constrain(Size::new(10.0, 10.0 + self.value.position()))
    }

    fn access(&self, node: &mut crate::access::AccessNode) {
        node.role = crate::access::AccessRole::Container;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MovingProps {
    target: f32,
}

impl crate::view::ViewNode for MovingProps {
    fn build(&self) -> Box<dyn crate::tree::RenderNode> {
        Box::new(Moving {
            value: crate::animation::SpringValue::new(0.0),
        })
    }

    fn update(&self, node: &mut dyn crate::tree::RenderNode) -> Dirty {
        let n = node.downcast_mut::<Moving>().expect("same type");
        if n.value.target() == self.target {
            return Dirty::NONE;
        }
        n.value.set_target(self.target);
        // Exactly what `OverlayProps::update` reports when a dialog opens:
        // something is **going to move**, but has not moved this frame.
        Dirty::LAYOUT | Dirty::PAINT | Dirty::ANIMATION
    }
}

/// Advance every `Moving` in the tree — the `silka_widgets::advance` shape.
fn forward(tree: &mut crate::tree::RenderTree, tick: &crate::animation::Tick) -> Dirty {
    let mut dirty = Dirty::NONE;
    let mut stacked = vec![tree.root()];
    while let Some(id) = stacked.pop() {
        stacked.extend_from_slice(tree.children(id));
        let result = tree.node_mut_ref::<Moving>(id).map(|n| {
            let before = n.value.position();
            tick.advance(&mut n.value);
            (n.value.position() != before, n.value.is_animating())
        });
        if let Some((relocate, moving)) = result {
            if relocate {
                tree.mark_needs_layout(id);
                dirty |= Dirty::LAYOUT | Dirty::PAINT;
            }
            if moving {
                dirty |= Dirty::ANIMATION;
            }
        }
    }
    dirty
}

fn moving_app() -> (AppRuntime, Rc<Cell<Option<Signal<f32>>>>) {
    let handle: Rc<Cell<Option<Signal<f32>>>> = Rc::default();
    let save = handle.clone();
    let ui = app(move |_cx| {
        let target = use_signal(|| 0.0f32);
        save.set(Some(target));
        crate::view::Builder::new(MovingProps {
            target: target.get(),
        })
        .into()
    })
    .sized(100.0, 100.0);
    (ui, handle)
}

#[test]
fn an_animation_started_by_a_view_diff_schedules_the_next_frame() {
    // Regression: `Dirty::ANIMATION` from `ViewNode::update` used to be lost
    // twice — in `apply_dirty` (it never reached the tree) and at the end of
    // `frame` (dropped along with the other flags). A dialog opened through a
    // signal therefore froze on its first frame until the next input event.
    let (mut ui, handle) = moving_app();
    ui.frame();
    assert!(ui.is_idle());

    handle.get().unwrap().set(50.0);
    ui.frame();
    assert!(
        ui.pending().contains(Dirty::ANIMATION),
        "a newly retargeted spring must request the next frame"
    );
    assert!(!ui.is_idle());
}

#[test]
fn an_unsettled_spring_keeps_requesting_frames_until_done() {
    use std::time::Instant;

    let (mut ui, handle) = moving_app();
    ui.frame();
    handle.get().unwrap().set(50.0);
    ui.frame();

    // The shell cycle: animate → frame. `begin_frame` clears the reasons that
    // scheduled this frame, so what keeps the animation alive is `frame`
    // itself — not a request that has already been served.
    let mut clock = Instant::now();
    let mut n = 0;
    while !ui.is_idle() {
        clock += Duration::from_millis(16);
        ui.animate_at(clock, forward);
        ui.frame();
        n += 1;
        assert!(n < 600, "the animation never finishes");
    }
    assert!(n > 1, "the transition must take more than one frame");
    assert!(!ui.is_animating());
    // The value really does reach its target rather than stopping halfway.
    let node = ui.tree().children(ui.tree().root())[0];
    let position = ui.tree().node_ref::<Moving>(node).unwrap().value.position();
    assert_eq!(position, 50.0);
}

// ---------------------------------------------------------------------------
// Ambient theme (§2.6): the utility vocabulary resolves against `Env`
// ---------------------------------------------------------------------------

/// The whole rebuild pass runs under the injected `Signal<Theme>`, so a page
/// written in the utility vocabulary never has to name a theme.
#[test]
fn the_utility_vocabulary_uses_the_theme_from_env() {
    use crate::view::div;
    use silka_theme::{Appearance, ColorToken, Theme};

    let theme = Theme::tailwind(Appearance::Dark);
    let mut ui = app(|_cx| div().bg(ColorToken::Surface).into())
        .with_env(move |rt| rt.signal(theme))
        .sized(200.0, 120.0);
    ui.frame();
    assert_eq!(quads(ui.scene())[0].background, theme.color.surface);
}

/// A theme change repaints in the new palette **without** the page mentioning
/// it: the value is resolved during the rebuild the signal triggers.
#[test]
fn changing_the_theme_changes_the_colors_utilities_resolve() {
    use crate::view::div;
    use silka_theme::{Appearance, ColorToken, Theme};

    let light = Theme::cupertino(Appearance::Light);
    let dark = Theme::cupertino(Appearance::Dark);
    let mut ui = app(|cx| {
        // Read: this is what marks the root dirty when the theme changes.
        let _t: Theme = cx.expect_env::<Signal<Theme>>().get();
        div().bg(ColorToken::Surface).into()
    })
    .with_env(move |rt| rt.signal(light))
    .sized(200.0, 120.0);
    ui.frame();
    assert_eq!(quads(ui.scene())[0].background, light.color.surface);

    ui.env::<Signal<Theme>>().unwrap().set(dark);
    ui.frame();
    assert_eq!(quads(ui.scene())[0].background, dark.color.surface);
    assert_ne!(light.color.surface, dark.color.surface);
}

/// A component deeper in the tree is rebuilt on its own, outside the root
/// closure — the ambient theme has to reach it too, or a hover would resolve
/// its colors against `Theme::default` the moment a signal fires.
#[test]
fn a_component_rebuilt_on_its_own_still_gets_the_theme() {
    use crate::view::div;
    use silka_theme::{Appearance, ColorToken, Theme};

    let theme = Theme::tailwind(Appearance::Light);
    let handle: Rc<RefCell<Option<Signal<bool>>>> = Rc::new(RefCell::new(None));
    let save = handle.clone();

    let mut ui = app(move |_cx| {
        let save = save.clone();
        column([component("card", move |_cx| {
            let press = use_signal(|| false);
            *save.borrow_mut() = Some(press);
            let color = if press.get() {
                ColorToken::SurfacePressed
            } else {
                ColorToken::Surface
            };
            div().bg(color).child(fixed(60.0, 24.0)).into()
        })])
        .into()
    })
    .with_env(move |rt| rt.signal(theme))
    .sized(200.0, 120.0);
    ui.frame();
    assert_eq!(quads(ui.scene())[0].background, theme.color.surface);

    // Only the component's own scope is dirty here: the root closure — and with
    // it any `with_theme` a shell might have wrapped around it — does not run.
    handle.borrow().unwrap().set(true);
    let report = ui.frame();
    assert_eq!(report.rebuilt, 1);
    assert_eq!(quads(ui.scene())[0].background, theme.color.surface_pressed);
}

// ---------------------------------------------------------------------------
// Focus across the frame cycle
// ---------------------------------------------------------------------------
//
// The two halves of the same promise: the frame **prunes** input state that
// points at nodes its own diff has just buried, and the application can move
// focus on purpose through a public door instead of not at all.

/// An app whose single focusable child can be taken away by flipping a signal.
///
/// Deliberately built out of the root closure alone: the removal then happens
/// in exactly the pass this test is about, the view diff.
fn app_with_a_removable_button() -> (AppRuntime, Rc<Cell<Option<Signal<bool>>>>) {
    let handle: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
    let save = handle.clone();
    let ui = app(move |_cx| {
        let shown = use_signal(|| true);
        save.set(Some(shown));
        let child: Vec<View> = if shown.get() {
            vec![interactive(fixed(120.0, 40.0))
                .focusable(true)
                .label("Close")
                .into()]
        } else {
            Vec::new()
        };
        column(child).into()
    })
    .sized(320.0, 240.0);
    (ui, handle)
}

/// The first focusable child of the root column.
fn button(ui: &AppRuntime) -> crate::tree::NodeId {
    let column_view = ui.tree().children(ui.tree().root())[0];
    ui.tree().children(column_view)[0]
}

#[test]
fn focus_is_pruned_when_the_node_holding_it_dies_in_a_rebuild() {
    let (mut ui, handle) = app_with_a_removable_button();
    ui.frame();

    let off = button(&ui);
    ui.focus_node(Some(off));
    assert_eq!(ui.focused(), Some(off), "focus is set first");

    // Closing the panel takes the focused button with it.
    handle.get().unwrap().set(false);
    let report = ui.frame();
    assert!(report.diff.removed > 0, "the button is really removed");
    assert!(!ui.tree().contains(off), "its node is gone");

    // The whole point: the router no longer points at the grave, and it said so
    // in the frame report rather than silently.
    assert_eq!(ui.focused(), None, "focus must not point at a dead node");
    assert_eq!(report.focus.lost, Some(off));
    assert_eq!(report.focus.gained, None);
    // Pruning happens before this frame's layout and paint, so it does not cost
    // an extra frame — "idle = zero work" still holds.
    assert!(
        ui.is_idle(),
        "pruning focus does not schedule another frame"
    );

    // And the next event finds a consistent router: routed to the root, no
    // panic, nothing handled.
    let result = ui.dispatch(&Event::Key(KeyEvent::pressed(
        KeyCode::Named(NamedKey::Enter),
        Duration::from_millis(10),
    )));
    assert!(!result.handled);
    assert_eq!(ui.focused(), None);

    let click = PointerEvent::new(PointerPhase::Down, Point::new(10.0, 10.0), Duration::ZERO)
        .button(PointerButton::Primary);
    let result = ui.dispatch(&Event::Pointer(click));
    assert!(!result.handled, "nothing is left to receive that click");
}

#[test]
fn the_application_can_move_focus_and_it_survives_a_rebuild() {
    let handle: Rc<Cell<Option<Signal<i32>>>> = Rc::default();
    let save = handle.clone();
    let mut ui = app(move |_cx| {
        let number_value = use_signal(|| 0i32);
        save.set(Some(number_value));
        column([
            View::from(
                interactive(fixed(120.0, 40.0 + number_value.get() as f32))
                    .focusable(true)
                    .label("First"),
            ),
            View::from(
                interactive(fixed(120.0, 40.0))
                    .focusable(true)
                    .label("Second"),
            ),
        ])
        .into()
    })
    .sized(320.0, 240.0);
    ui.frame();

    let column_view = ui.tree().children(ui.tree().root())[0];
    let first = ui.tree().children(column_view)[0];
    let second = ui.tree().children(column_view)[1];

    // Tab, spoken by the application rather than by a key.
    let result = ui.move_focus(FocusDirection::Next);
    assert_eq!(result.focus.gained, Some(first));
    assert_eq!(ui.focused(), Some(first));

    // "Put the keyboard on this one" — the panel-activation move.
    let result = ui.focus_node(Some(second));
    assert_eq!(result.focus.lost, Some(first));
    assert_eq!(ui.focused(), Some(second));
    assert!(
        !result.dirty.is_empty(),
        "the focus ring moves, so something must be redrawn"
    );

    // A rebuild that keeps the node keeps the focus with it — this is the case
    // the prune must NOT touch.
    handle.get().unwrap().set(3);
    let report = ui.frame();
    assert_eq!(report.rebuilt, 1);
    assert!(!report.focus.changed(), "there is nothing to prune");
    assert_eq!(ui.focused(), Some(second), "focus survives a rebuild");

    // The keyboard really does arrive there: the focused node handles Space.
    let result = ui.dispatch(&Event::Key(KeyEvent::pressed(
        KeyCode::Named(NamedKey::Space),
        Duration::from_millis(20),
    )));
    assert!(
        result.handled,
        "the keyboard follows the focus set by the application"
    );

    // Wrapping around the end lands back on the first element.
    ui.focus_node(None);
    assert_eq!(ui.focused(), None);
    ui.move_focus(FocusDirection::Previous);
    assert_eq!(
        ui.focused(),
        Some(second),
        "Shift+Tab from nothing = the last element"
    );
}

#[test]
fn focus_first_puts_the_keyboard_inside_the_newly_active_panel() {
    let mut ui = app(|_cx| {
        column([component("panel", |_| {
            column([
                View::from(fixed(120.0, 20.0).label("Title")),
                View::from(
                    interactive(fixed(120.0, 40.0))
                        .focusable(true)
                        .label("Cancel"),
                ),
                View::from(interactive(fixed(120.0, 40.0)).focusable(true).label("Ya")),
            ])
            .into()
        })])
        .into()
    })
    .sized(320.0, 240.0);
    ui.frame();

    // The application names the container it just opened; the tab order picks
    // the element. Nothing here needs a NodeId of a widget.
    // The anchor node of the component that was just opened.
    let panel = ui.anchor(ui.root_scope()).expect("root anchor");
    let panel = ui.tree().children(ui.tree().children(panel)[0])[0];
    let result = ui.focus_first(panel);

    let content = ui.tree().children(panel)[0];
    let cancel = ui.tree().children(content)[1];
    assert_eq!(
        result.focus.gained,
        Some(cancel),
        "the first focusable element"
    );
    assert_eq!(ui.focused(), Some(cancel));

    // A container with nothing focusable in it leaves focus where it was — it
    // does not silently drop the keyboard on the floor.
    let title = ui.tree().children(content)[0];
    let result = ui.focus_first(title);
    assert!(!result.focus.changed());
    assert_eq!(ui.focused(), Some(cancel));
}

// ---------------------------------------------------------------------------
// The IME session of a node that died
// ---------------------------------------------------------------------------

use crate::access::{AccessNode, AccessRole};
use crate::input::{EventCtx, FocusEvent, FocusPolicy, ImeRequest};
use crate::tree::{BoxConstraints, LayoutCtx, RenderNode};
use crate::view::ViewNode;

/// A minimal text field: it owns an IME session for exactly as long as it has
/// focus.
///
/// The real one lives in `silka-widgets`, which this crate cannot depend on —
/// and the rule being proven here belongs to the frame cycle, not to the
/// widget.
#[derive(Debug, Default)]
struct TestTextColumn;

impl RenderNode for TestTextColumn {
    fn layout(&mut self, _ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        constraints.constrain(Size::new(160.0, 24.0))
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::TextInput;
    }

    fn focus_policy(&self) -> FocusPolicy {
        FocusPolicy::FOCUSABLE
    }

    fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
        match event {
            Event::Focus(FocusEvent::Gained) => {
                let b = ctx.bounds();
                ctx.request_ime(silka_paint::Rect::new(b.origin.x, b.origin.y, 1.0, 18.0));
            }
            Event::Focus(FocusEvent::Lost) => ctx.disable_ime(),
            _ => {}
        }
    }
}

struct TextColumnProp;

impl ViewNode for TextColumnProp {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(TestTextColumn)
    }

    fn update(&self, _node: &mut dyn RenderNode) -> Dirty {
        Dirty::NONE
    }
}

#[test]
fn the_ime_session_is_closed_by_the_frame_that_drops_its_field() {
    let handle: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
    let save = handle.clone();
    let mut ui = app(move |_cx| {
        let shown = use_signal(|| true);
        save.set(Some(shown));
        let child: Vec<View> = if shown.get() {
            vec![View::new(TextColumnProp)]
        } else {
            Vec::new()
        };
        column(child).into()
    })
    .sized(320.0, 240.0);
    ui.frame();

    let column_view = ui.tree().children(ui.tree().root())[0];
    let field = ui.tree().children(column_view)[0];
    let result = ui.focus_node(Some(field));
    assert!(
        matches!(result.ime, Some(ImeRequest::Enable { .. })),
        "focus turns the IME on"
    );

    // The field is removed while it still owns the IME session: there is no
    // event left to carry the "turn it off" back to the shell, so the frame
    // itself has to.
    handle.get().unwrap().set(false);
    let report = ui.frame();
    assert_eq!(report.ime, Some(ImeRequest::Disable));
    assert_eq!(ui.focused(), None);
}

/// The other half of the prune: the node is still **alive**, it merely stopped
/// being focusable (a button that just got disabled). It has to be told, and
/// the frame it asks for on the way out has to be scheduled — otherwise its
/// focus ring freezes half-drawn until the next click.
#[test]
fn a_button_that_stops_being_focusable_loses_focus_and_its_ring() {
    let handle: Rc<Cell<Option<Signal<bool>>>> = Rc::default();
    let save = handle.clone();
    let mut ui = app(move |_cx| {
        let active = use_signal(|| true);
        save.set(Some(active));
        column([interactive(fixed(120.0, 40.0))
            .focusable(active.get())
            .label("Save")])
        .into()
    })
    .sized(320.0, 240.0);
    ui.frame();

    let node = button(&ui);
    ui.focus_node(Some(node));
    ui.frame();
    while !ui.is_idle() {
        ui.advance_animations();
        ui.frame();
    }

    handle.get().unwrap().set(false);
    let report = ui.frame();
    assert!(ui.tree().contains(node), "its node is still alive");
    assert_eq!(
        report.focus.lost,
        Some(node),
        "but it is no longer focusable"
    );
    assert_eq!(ui.focused(), None);
    assert!(
        !ui.is_idle(),
        "the focus ring leaves on a spring, so the next frame must be scheduled"
    );
}

#[test]
fn a_theme_change_rebuilds_the_components_that_only_named_a_token() {
    use silka_theme::{Appearance, ColorToken, Theme};

    let built = Rc::new(Cell::new((0, 0)));
    let count = built.clone();
    let mut ui = app(move |_cx| {
        let (with_token, without) = (count.clone(), count.clone());
        column([
            component("token", move |_cx| {
                let (a, b) = with_token.get();
                with_token.set((a + 1, b));
                // Never mentions the theme, only a token.
                crate::view::div()
                    .bg(ColorToken::Surface)
                    .child(fixed(40.0, 20.0))
                    .into()
            }),
            component("plain", move |_cx| {
                let (a, b) = without.get();
                without.set((a, b + 1));
                fixed(40.0, 20.0).into()
            }),
        ])
        .into()
    })
    .with_env(|rt| rt.signal(Theme::cupertino(Appearance::Light)))
    .sized(320.0, 240.0);
    ui.frame();
    assert_eq!(built.get(), (1, 1));

    let dark = Theme::cupertino(Appearance::Dark);
    ui.env::<Signal<Theme>>().unwrap().set(dark);
    ui.frame();
    assert_eq!(built.get(), (2, 1), "only the reader is rebuilt");
    let surface = dark.color_of(ColorToken::Surface);
    assert!(quads(ui.scene()).iter().any(|q| q.background == surface));
}

/// Two parts in a column, the second one built only when it has to be.
#[test]
fn a_component_with_inputs_is_built_only_when_something_in_it_changed() {
    use crate::app::component_with;

    let built = Rc::new(RefCell::new(Vec::new()));
    let signals: Rc<RefCell<Vec<Signal<i32>>>> = Rc::default();
    let (log, give) = (built.clone(), signals.clone());
    let mut ui = app(move |_cx| {
        let around = use_signal(|| 0);
        let input = use_signal(|| 0);
        let nested = use_signal(|| 0);
        *give.borrow_mut() = vec![around, input, nested];
        let log = log.clone();
        let kept = component_with("kept", input.get(), move |_| {
            log.borrow_mut().push("kept");
            let log = log.clone();
            column([component("inner", move |_| {
                log.borrow_mut().push("inner");
                fixed(10.0 + nested.get() as f32, 10.0).into()
            })])
            .into()
        });
        // The second value moves it to another place in the tree.
        if around.get() == 2 {
            column([View::from(fixed(5.0, 5.0)), column([kept]).into()]).into()
        } else {
            column([View::from(fixed(5.0, around.get() as f32)), kept]).into()
        }
    })
    .sized(200.0, 200.0);
    ui.frame();
    let take = || std::mem::take(&mut *built.borrow_mut());
    let set = |i: usize, to: i32| signals.borrow()[i].set(to);
    let nodes = ui.tree().len();
    assert_eq!(take(), ["kept", "inner"]);

    set(0, 1);
    assert_eq!(ui.frame().rebuilt, 1);
    assert!(take().is_empty(), "nothing in it changed");
    assert_eq!(ui.tree().len(), nodes, "and it is still there");

    set(2, 1);
    ui.frame();
    assert_eq!(take(), ["inner"], "alone, as ever");

    // Together with the one around it: the change inside must not be lost.
    set(0, 0);
    set(2, 2);
    ui.frame();
    assert_eq!(take(), ["kept", "inner"]);

    set(1, 1);
    ui.frame();
    assert_eq!(take(), ["kept", "inner"]);

    set(0, 2);
    ui.frame();
    assert_eq!(take(), ["kept", "inner"], "a new place has to be filled");
    assert_eq!(ui.tree().len(), nodes + 1);
    assert!(ui.is_idle());
}
