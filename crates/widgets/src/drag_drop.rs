//! **Drag and drop inside a window**: pick something up in one place, let go of
//! it in another.
//!
//! Three parts share one [`DragState`]:
//!
//! - [`drag_source`] makes its content something that can be picked up. What it
//!   carries is a [`DragItem`]: any Rust value, plus what to show meanwhile.
//! - [`drop_target`] takes values of one type and is told when one comes over
//!   it, moves, leaves again or is dropped.
//! - [`drag_layer`], once around the whole window, draws the preview at the
//!   pointer, above everything and outside every scroll view.
//!
//! Escape calls a drag off. So does the source going away, for example when the
//! list it is in changes.
//!
//! ```
//! use silka_core::app::AppRuntime;
//! use silka_core::view::{column, fixed, View};
//! use silka_widgets::drag_drop::{
//!     drag_layer, drag_source, drop_target, use_drag_state, DragItem, DropPhase,
//! };
//!
//! #[derive(Debug, PartialEq)]
//! struct Fruit(&'static str);
//!
//! let ui = AppRuntime::new(|_| {
//!     let drag = use_drag_state();
//!     drag_layer(
//!         &drag,
//!         column([
//!             View::from(drag_source(
//!                 &drag,
//!                 DragItem::new(Fruit("apple")).label("Apple"),
//!                 fixed(80.0, 44.0),
//!             )),
//!             drop_target::<Fruit>(fixed(200.0, 100.0))
//!                 .on_drag(|e| {
//!                     if e.phase == DropPhase::Drop {
//!                         println!("{} dropped at {:?}", e.payload.0, e.local);
//!                     }
//!                 })
//!                 .into(),
//!         ]),
//!     )
//! });
//! # drop(ui);
//! ```
//!
//! ## Without a mouse
//!
//! A source takes keyboard focus. Space or Enter calls [`DragSource::on_activate`]
//! when the application gave one, which is the right thing when there is an
//! obvious place for the item to go. Otherwise it picks the item up: Tab and
//! Shift+Tab go from target to target, the arrow keys move within one, Space or
//! Enter drops, Escape calls it off.
//!
//! ## Limits
//!
//! - It works within one window. Files from outside arrive as window events.
//! - The content of a source must not take the press for itself: a button inside
//!   one stays a button.
//! - A target that is removed while something is over it hears nothing more, not
//!   even [`DropPhase::Leave`]. What it was showing belongs in its own component,
//!   or has to be cleared by whoever removes it.
//!
//! ## Scrolling
//!
//! The wheel and the trackpad keep scrolling during a drag. A pointer held near
//! the edge of a scroll view with a target in it, or around it, scrolls it too.
//! The target hears of what moved under a pointer that stood still.

use std::any::{type_name, Any, TypeId};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use silka_core::access::{AccessActions, AccessLive, AccessNode, AccessRole};
use silka_core::animation::{Spring, SpringValue, Tick};
use silka_core::app::component;
use silka_core::input::{
    hit_test, hit_test_scroll, CursorIcon, Event, EventCtx, FocusEvent, FocusPolicy, HitBehavior,
    KeyEvent, Modifiers, NamedKey, PointerButton, PointerPhase,
};
use silka_core::scheduler::Dirty;
use silka_core::signals::{use_signal, Key, Runtime, Signal};
use silka_core::tree::{
    Axis, BoxConstraints, FocusRing, LayoutCtx, NodeId, PaintCtx, RenderNode, RenderTree,
};
use silka_core::view::{div, Builder, View, ViewNode};
use silka_core::Callback;
use silka_paint::{Corners, Insets, Point, Quad, Rect, Size, Transform};
use silka_theme::{ColorToken, RadiusToken, ShadowToken, SpaceToken, Theme};

use crate::scroll_view::{self, ScrollView};

/// How far the pointer travels before a press becomes a drag, in points.
pub const DRAG_SLOP: f32 = 4.0;

/// How near to the edge of a scroll view the pointer makes it scroll.
const EDGE_ZONE: f32 = 32.0;

/// How long it has to stay there first.
const EDGE_DELAY: Duration = Duration::from_millis(250);

/// The fastest it scrolls, right at the edge, in points per second.
const EDGE_SPEED: f32 = 900.0;

/// How far one arrow key moves an item that was picked up by keyboard.
const KEY_STEP: f32 = 16.0;

/// Where the preview is shown relative to the pointer, so that the pointer does
/// not cover it.
const PREVIEW_OFFSET: Point = Point { x: 12.0, y: 10.0 };

// ---------------------------------------------------------------------------
// What is carried
// ---------------------------------------------------------------------------

/// What a drag carries and how it looks on the way.
#[derive(Clone)]
pub struct DragItem {
    payload: Rc<dyn Any>,
    label: String,
    preview: Option<Rc<dyn Fn() -> View>>,
}

impl DragItem {
    /// An item carrying `payload`. Only a [`drop_target`] of the same type takes
    /// it.
    pub fn new<T: 'static>(payload: T) -> Self {
        Self {
            payload: Rc::new(payload),
            label: String::new(),
            preview: None,
        }
    }

    /// What it is called: shown in the preview and read by a screen reader.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Draw this at the pointer instead of a small card with the label.
    ///
    /// Built again for every movement, so keep it small.
    pub fn preview<V: Into<View>>(mut self, preview: impl Fn() -> V + 'static) -> Self {
        self.preview = Some(Rc::new(move || preview().into()));
        self
    }

    /// The payload, when it is a `T`.
    pub fn get<T: 'static>(&self) -> Option<Rc<T>> {
        self.payload.clone().downcast().ok()
    }

    /// The name given by [`DragItem::label`].
    pub fn name(&self) -> &str {
        &self.label
    }
}

impl core::fmt::Debug for DragItem {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "DragItem({:?})", self.label)
    }
}

/// What happened over a [`drop_target`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropPhase {
    /// An item came over the target.
    Enter,
    /// It moved.
    Move,
    /// It went elsewhere, or the drag was called off.
    Leave,
    /// It was let go here. No [`DropPhase::Leave`] follows.
    Drop,
}

/// One report to a [`drop_target`].
#[derive(Debug, Clone)]
pub struct DropEvent<T> {
    /// What happened.
    pub phase: DropPhase,
    /// What is being carried.
    pub payload: Rc<T>,
    /// The pointer in window coordinates.
    pub position: Point,
    /// The pointer in the target's own coordinates.
    pub local: Point,
    /// The modifiers held, for example Alt to copy instead of move.
    pub modifiers: Modifiers,
}

struct RawDrop {
    phase: DropPhase,
    item: DragItem,
    position: Point,
    local: Point,
    modifiers: Modifiers,
}

type TargetCallback = Rc<dyn Fn(RawDrop)>;

/// Where a target keeps its callback. A drag holds on to this weakly, so it calls
/// the one of the latest build, and none when the target is gone: the signals an
/// old one writes to may be gone as well.
type TargetSlot = RefCell<TargetCallback>;

/// Something to tell a target. Made while the session is borrowed, sent after,
/// because the callback may ask or cancel the drag.
struct Report {
    to: Weak<TargetSlot>,
    drop: RawDrop,
}

impl Report {
    fn send(self) {
        let call = self.to.upgrade().map(|slot| slot.borrow().clone());
        if let Some(call) = call {
            call(self.drop);
        }
    }
}

// ---------------------------------------------------------------------------
// The drag in progress
// ---------------------------------------------------------------------------

struct Session {
    item: DragItem,
    position: Point,
    modifiers: Modifiers,
    over: Option<Over>,
    /// Carried by the pointer, not by keyboard.
    by_pointer: bool,
    /// Everything under the pointer when the target last heard of it.
    under: Vec<(NodeId, Point)>,
    /// The target has just heard something, and may be about to rearrange the
    /// page.
    fresh: bool,
    /// How long the pointer has been at an edge.
    at_edge: Duration,
}

struct Over {
    node: NodeId,
    call: Weak<TargetSlot>,
    local: Point,
}

impl Session {
    fn report(&self, phase: DropPhase) -> Option<Report> {
        self.over.as_ref().map(|over| Report {
            to: over.call.clone(),
            drop: RawDrop {
                phase,
                item: self.item.clone(),
                position: self.position,
                local: over.local,
                modifiers: self.modifiers,
            },
        })
    }
}

/// The drag shared by the sources, targets and layer of one window.
///
/// A cheap handle: clone it into callbacks, or provide it to the whole
/// application once and read it from the environment.
#[derive(Clone)]
pub struct DragState {
    item: Signal<Option<DragItem>>,
    position: Signal<Point>,
    session: Rc<RefCell<Option<Session>>>,
}

impl DragState {
    /// A state with nothing being dragged, for `App::provide`. Inside a
    /// component use [`use_drag_state`].
    pub fn new(rt: &Runtime) -> Self {
        Self {
            item: rt.signal(None),
            position: rt.signal(Point::ZERO),
            session: Rc::default(),
        }
    }

    /// The item being dragged. Reading it in a component rebuilds that component
    /// when a drag starts or ends, not on every movement.
    pub fn item(&self) -> Option<DragItem> {
        self.item.get()
    }

    /// True while something is being dragged; subscribes like
    /// [`DragState::item`].
    pub fn is_dragging(&self) -> bool {
        self.item.with(|i| i.is_some())
    }

    /// Call the drag off, as Escape does.
    pub fn cancel(&self) {
        self.finish(DropPhase::Leave);
    }

    pub(crate) fn start(&self, item: DragItem, position: Point, by_pointer: bool) {
        self.cancel();
        *self.session.borrow_mut() = Some(Session {
            item: item.clone(),
            position,
            modifiers: Modifiers::NONE,
            over: None,
            by_pointer,
            under: Vec::new(),
            fresh: false,
            at_edge: Duration::ZERO,
        });
        LIVE.set(LIVE.get() + 1);
        self.position.set(position);
        self.item.set(Some(item));
    }

    /// The pointer moved to `position`: tell the target there.
    pub(crate) fn move_to(&self, tree: &RenderTree, position: Point, modifiers: Modifiers) {
        let (leave, now) = {
            let mut session = self.session.borrow_mut();
            let Some(s) = session.as_mut() else { return };
            let found = target_at(tree, position, &s.item);
            let same = match (&s.over, &found) {
                (Some(old), Some(new)) => old.node == new.node,
                (None, None) => true,
                _ => false,
            };
            let leave = if same {
                None
            } else {
                s.report(DropPhase::Leave)
            };
            s.position = position;
            s.modifiers = modifiers;
            s.over = found;
            s.under = under(tree, position);
            s.fresh = true;
            let phase = if same {
                DropPhase::Move
            } else {
                DropPhase::Enter
            };
            (leave, s.report(phase))
        };
        self.position.set_if_changed(position);
        if let Some(leave) = leave {
            leave.send();
            // Called off by the one just left: the next one never hears of it.
            if self.session.borrow().is_none() {
                return;
            }
        }
        if let Some(now) = now {
            now.send();
        }
    }

    /// Let go. True when a target took it.
    pub(crate) fn drop_here(&self) -> bool {
        self.finish(DropPhase::Drop)
    }

    fn finish(&self, phase: DropPhase) -> bool {
        let Some(s) = self.end() else {
            return false;
        };
        self.item.set(None);
        match s.report(phase) {
            Some(report) => {
                report.send();
                true
            }
            None => false,
        }
    }

    /// The source went away while the tree was being changed.
    ///
    /// The target hears of it from [`sync`], when the frame is complete: its
    /// callback belongs to a component that may be going away in this same
    /// change, and so may the signals it would write.
    pub(crate) fn abandon(&self) {
        let Some(s) = self.end() else {
            return;
        };
        if let Some(leave) = s.report(DropPhase::Leave) {
            ABANDONED.with(|a| a.borrow_mut().push(leave));
        }
        // Not there any more when the window closes in the middle of a drag.
        if self.item.is_alive() {
            self.item.set(None);
        }
    }

    fn end(&self) -> Option<Session> {
        let session = self.session.borrow_mut().take()?;
        LIVE.set(LIVE.get().saturating_sub(1));
        Some(session)
    }

    fn position_now(&self) -> Option<Point> {
        self.session.borrow().as_ref().map(|s| s.position)
    }
}

thread_local! {
    /// What the targets of drags that lost their source have yet to hear.
    static ABANDONED: RefCell<Vec<Report>> = const { RefCell::new(Vec::new()) };
    /// How many drags are in progress; without one [`sync`] has nothing to do.
    static LIVE: Cell<usize> = const { Cell::new(0) };
}

/// Keep the drag in step with what is on screen: end it when its source went
/// away, scroll at an edge, and tell the target when something else came under a
/// pointer that stands still. Called once per frame by [`crate::advance`].
pub(crate) fn sync(tree: &mut RenderTree, tick: &Tick) -> Dirty {
    for leave in ABANDONED.take() {
        leave.send();
    }
    if LIVE.get() == 0 {
        return Dirty::NONE;
    }
    let states: Vec<DragState> = tree
        .node_ids()
        .into_iter()
        .filter_map(|id| Some(tree.node_ref::<DragLayerBox>(id)?.state.clone()))
        .collect();
    let mut dirty = Dirty::NONE;
    for state in states {
        let Some((position, modifiers)) = state
            .session
            .borrow()
            .as_ref()
            .map(|s| (s.position, s.modifiers))
        else {
            continue;
        };
        dirty |= state.scroll_at_edge(tree, position, tick);
        let (moved, fresh) = match state.session.borrow_mut().as_mut() {
            Some(s) => (
                s.under != under(tree, position),
                std::mem::take(&mut s.fresh),
            ),
            None => continue,
        };
        if moved {
            state.move_to(tree, position, modifiers);
        }
        if moved || fresh {
            // One more look: the answer of the application is not laid out yet.
            dirty |= Dirty::ANIMATION;
        }
    }
    dirty
}

impl DragState {
    /// Scroll what the pointer is at the edge of, faster the nearer it is.
    fn scroll_at_edge(&self, tree: &mut RenderTree, at: Point, tick: &Tick) -> Dirty {
        let mut session = self.session.borrow_mut();
        let Some(s) = session.as_mut().filter(|s| s.by_pointer) else {
            return Dirty::NONE;
        };
        let targets: Vec<NodeId> = tree
            .node_ids()
            .into_iter()
            .filter(|id| {
                tree.node_ref::<DropTargetBox>(*id)
                    .is_some_and(|t| t.takes(&s.item))
            })
            .collect();
        let mut moves = Vec::new();
        for entry in hit_test_scroll(tree, at).path() {
            let id = entry.node;
            let Some(view) = tree.node_ref::<ScrollView>(id) else {
                continue;
            };
            let axis = view.axis();
            // One of each direction, the innermost that can go on.
            if moves.iter().any(|(_, a, _)| *a == axis) {
                continue;
            }
            let size = tree.size(id);
            let (along, length) = match axis {
                Axis::Vertical => (entry.local.y, size.height),
                Axis::Horizontal => (entry.local.x, size.width),
            };
            let zone = EDGE_ZONE.min(length * 0.25);
            let pull = if along < zone {
                along / zone - 1.0
            } else if along > length - zone {
                1.0 - (length - along) / zone
            } else {
                continue;
            };
            let pull = if view.is_mirrored() { -pull } else { pull };
            let room = if pull < 0.0 {
                view.offset() > 0.5
            } else {
                view.offset() < view.max_scroll() - 0.5
            };
            // Not the list the item was taken from.
            let useful = targets
                .iter()
                .any(|t| is_inside(tree, *t, id) || is_inside(tree, id, *t));
            if room && useful {
                moves.push((id, axis, pull));
            }
        }
        if moves.is_empty() {
            s.at_edge = Duration::ZERO;
            return Dirty::NONE;
        }
        // A moment first: most drags only pass by.
        s.at_edge = s.at_edge.saturating_add(tick.dt());
        let mut dirty = Dirty::ANIMATION;
        if s.at_edge >= EDGE_DELAY {
            for (id, _, pull) in moves {
                let by = pull * EDGE_SPEED * tick.dt().as_secs_f32();
                if scroll_view::nudge(tree, id, by) {
                    dirty |= Dirty::LAYOUT | Dirty::PAINT;
                }
            }
        }
        dirty
    }
}

/// Every node drawn at `at`, and where it begins. Not a hit test: a label takes
/// no part in one, and it moves with the content all the same.
fn under(tree: &RenderTree, at: Point) -> Vec<(NodeId, Point)> {
    tree.node_ids()
        .into_iter()
        .map(|id| (id, tree.bounds(id)))
        .filter(|(_, r)| r.contains(at))
        .map(|(id, r)| (id, r.origin))
        .collect()
}

/// True when `node` is `around` or somewhere in it.
fn is_inside(tree: &RenderTree, node: NodeId, around: NodeId) -> bool {
    let mut cur = Some(node);
    while let Some(id) = cur {
        if id == around {
            return true;
        }
        cur = tree.parent(id);
    }
    false
}

impl PartialEq for DragState {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.session, &other.session)
    }
}

impl core::fmt::Debug for DragState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("DragState")
    }
}

/// A [`DragState`] owned by the component being built.
pub fn use_drag_state() -> DragState {
    DragState {
        item: use_signal(|| None),
        position: use_signal(|| Point::ZERO),
        session: use_signal(Rc::default).peek(),
    }
}

/// The innermost target at `position` that takes `item`.
fn target_at(tree: &RenderTree, position: Point, item: &DragItem) -> Option<Over> {
    hit_test(tree, position).path().iter().find_map(|entry| {
        let target = tree.node_ref::<DropTargetBox>(entry.node)?;
        target.takes(item).then(|| Over {
            node: entry.node,
            call: Rc::downgrade(&target.call),
            local: entry.local,
        })
    })
}

/// Every place `item` could be dropped by keyboard, in reading order.
fn all_targets(tree: &RenderTree, item: &DragItem) -> Vec<(NodeId, Rect)> {
    tree.node_ids()
        .into_iter()
        .filter(|id| {
            tree.node_ref::<DropTargetBox>(*id)
                .is_some_and(|t| t.takes(item))
        })
        .map(|id| (id, tree.bounds(id)))
        // Scrolled or folded away: it could not be hit there.
        .filter(|(id, r)| target_at(tree, r.center(), item).is_some_and(|o| o.node == *id))
        .collect()
}

// ---------------------------------------------------------------------------
// Target
// ---------------------------------------------------------------------------

/// The node behind [`drop_target`].
pub struct DropTargetBox {
    kind: TypeId,
    kind_name: &'static str,
    disabled: bool,
    call: Rc<TargetSlot>,
}

impl DropTargetBox {
    fn takes(&self, item: &DragItem) -> bool {
        !self.disabled && (*item.payload).type_id() == self.kind
    }
}

impl core::fmt::Debug for DropTargetBox {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "DropTargetBox({})", self.kind_name)
    }
}

impl RenderNode for DropTargetBox {
    fn type_name(&self) -> &'static str {
        "DropTarget"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        layout_only_child(ctx, constraints)
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }

    /// In the hit path wherever the pointer is over it, without keeping clicks
    /// from anything.
    fn hit_behavior(&self) -> HitBehavior {
        HitBehavior::Translucent
    }
}

fn layout_only_child(ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
    if ctx.child_count() == 0 {
        return constraints.smallest();
    }
    let child = ctx.child(0);
    let size = ctx.layout_child_measured(child, constraints);
    ctx.place_child(child, Point::ZERO);
    size
}

struct DropTargetProps {
    kind: TypeId,
    kind_name: &'static str,
    disabled: bool,
    call: TargetCallback,
}

impl ViewNode for DropTargetProps {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(DropTargetBox {
            kind: self.kind,
            kind_name: self.kind_name,
            disabled: self.disabled,
            call: Rc::new(RefCell::new(self.call.clone())),
        })
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<DropTargetBox>()
            .expect("the same view type means the same render node type");
        n.kind = self.kind;
        n.kind_name = self.kind_name;
        n.disabled = self.disabled;
        *n.call.borrow_mut() = self.call.clone();
        Dirty::NONE
    }
}

/// Take items of type `T` dropped on `child`. See the [module docs](self).
///
/// Changes nothing about how `child` looks or behaves; show that it is a target
/// from what [`DropTarget::on_drag`] reports. When targets are nested, the
/// innermost one that takes the type gets it.
pub fn drop_target<T: 'static>(child: impl Into<View>) -> DropTarget<T> {
    DropTarget {
        child: child.into(),
        key: None,
        disabled: false,
        on_drag: None,
    }
}

type DropCallback<T> = Rc<dyn Fn(DropEvent<T>)>;

/// Builder for a drop target. See [`drop_target`].
pub struct DropTarget<T> {
    child: View,
    key: Option<Key>,
    disabled: bool,
    on_drag: Option<DropCallback<T>>,
}

impl<T: 'static> DropTarget<T> {
    /// Identity among siblings.
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Called for everything that happens over the target.
    pub fn on_drag(mut self, f: impl Fn(DropEvent<T>) + 'static) -> Self {
        self.on_drag = Some(Rc::new(f));
        self
    }

    /// Take nothing for now.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl<T: 'static> From<DropTarget<T>> for View {
    fn from(t: DropTarget<T>) -> View {
        let on_drag = t.on_drag;
        let disabled = t.disabled || on_drag.is_none();
        let mut b = Builder::new(DropTargetProps {
            kind: TypeId::of::<T>(),
            kind_name: type_name::<T>(),
            disabled,
            call: Rc::new(move |raw| {
                if let (Some(f), Some(payload)) = (&on_drag, raw.item.get::<T>()) {
                    f(DropEvent {
                        phase: raw.phase,
                        payload,
                        position: raw.position,
                        local: raw.local,
                        modifiers: raw.modifiers,
                    });
                }
            }),
        })
        .child(t.child);
        if let Some(key) = t.key {
            b = b.key(key);
        }
        b.into()
    }
}

// ---------------------------------------------------------------------------
// Source
// ---------------------------------------------------------------------------

/// How the press on a source stands.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hold {
    None,
    /// Pressed at this window position, not moved far enough yet.
    Pressed(Point),
    Pointer,
    Keyboard,
}

/// The node behind [`drag_source`].
pub struct DragSourceBox {
    state: DragState,
    item: DragItem,
    disabled: bool,
    corners: Corners,
    ring_style: FocusRing,
    on_activate: Option<Callback>,
    hold: Hold,
    ring: SpringValue<f32>,
}

impl DragSourceBox {
    /// True while this source's item is being dragged.
    pub fn is_dragging(&self) -> bool {
        matches!(self.hold, Hold::Pointer | Hold::Keyboard)
    }

    fn stop(&mut self) {
        if self.is_dragging() {
            self.state.cancel();
        }
        self.hold = Hold::None;
    }

    fn abandon(&mut self) {
        if self.is_dragging() {
            self.state.abandon();
        }
        self.hold = Hold::None;
    }

    fn activate(&mut self, ctx: &mut EventCtx<'_>) {
        if let Some(f) = self.on_activate.clone() {
            f.call();
            return;
        }
        let Some((_, first)) = all_targets(ctx.tree(), &self.item).first().copied() else {
            return;
        };
        self.hold = Hold::Keyboard;
        self.state.start(self.item.clone(), first.center(), false);
        self.state
            .move_to(ctx.tree(), first.center(), Modifiers::NONE);
    }

    /// Keys while the item is held by keyboard. All of them stop here, or Tab
    /// would take the focus, and with it the item, somewhere else.
    fn carry(&mut self, ctx: &mut EventCtx<'_>, k: &KeyEvent) {
        ctx.handled();
        let Some(at) = self.state.position_now() else {
            self.hold = Hold::None;
            return;
        };
        let targets = all_targets(ctx.tree(), &self.item);
        let current = target_at(ctx.tree(), at, &self.item)
            .and_then(|o| targets.iter().position(|(id, _)| *id == o.node));
        let step = |x: f32, y: f32| {
            let area = current.map_or(Rect::from_origin_size(at, Size::ZERO), |i| targets[i].1);
            Point::new(
                (at.x + x * KEY_STEP).clamp(area.min_x(), (area.max_x() - 1.0).max(area.min_x())),
                (at.y + y * KEY_STEP).clamp(area.min_y(), (area.max_y() - 1.0).max(area.min_y())),
            )
        };
        let code = &k.code;
        let to = if code.is(NamedKey::Escape) {
            return self.stop();
        } else if code.is(NamedKey::Enter) || code.is(NamedKey::Space) {
            self.hold = Hold::None;
            // Once more: the page may have changed since the last key.
            self.state.move_to(ctx.tree(), at, k.modifiers);
            self.state.drop_here();
            return;
        } else if code.is(NamedKey::Tab) && !targets.is_empty() {
            let count = targets.len();
            let next = match (current, k.modifiers.contains(Modifiers::SHIFT)) {
                (Some(i), false) => (i + 1) % count,
                (Some(i), true) => (i + count - 1) % count,
                (None, _) => 0,
            };
            targets[next].1.center()
        } else if code.is(NamedKey::ArrowLeft) {
            step(-1.0, 0.0)
        } else if code.is(NamedKey::ArrowRight) {
            step(1.0, 0.0)
        } else if code.is(NamedKey::ArrowUp) {
            step(0.0, -1.0)
        } else if code.is(NamedKey::ArrowDown) {
            step(0.0, 1.0)
        } else {
            return;
        };
        self.state.move_to(ctx.tree(), to, k.modifiers);
    }
}

/// A source that disappears takes its drag along: nobody would be left to end
/// it.
impl Drop for DragSourceBox {
    fn drop(&mut self) {
        self.abandon();
    }
}

impl core::fmt::Debug for DragSourceBox {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DragSourceBox")
            .field("item", &self.item)
            .field("hold", &self.hold)
            .finish()
    }
}

impl RenderNode for DragSourceBox {
    fn type_name(&self) -> &'static str {
        "DragSource"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        layout_only_child(ctx, constraints)
    }

    fn paint(&self, ctx: &mut PaintCtx<'_>) {
        ctx.paint_children();
        let width = self.ring.position().clamp(0.0, 1.0) * self.ring_style.width;
        if width > 0.01 {
            // Inside the edge: palettes sit in scroll views, which would cut off
            // a ring drawn around it.
            ctx.quad(
                Quad::new(ctx.local_bounds())
                    .corners(self.corners.clamp_to(ctx.size()))
                    .border(width, self.ring_style.color),
            );
        }
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Button;
        if !self.item.label.is_empty() {
            node.label = Some(self.item.label.clone());
        }
        node.disabled = self.disabled;
        if !self.disabled {
            node.actions |= AccessActions::CLICK | AccessActions::FOCUS;
        }
    }

    fn hit_behavior(&self) -> HitBehavior {
        HitBehavior::Opaque
    }

    fn focus_policy(&self) -> FocusPolicy {
        if self.disabled {
            FocusPolicy::NONE
        } else {
            FocusPolicy::FOCUSABLE
        }
    }

    fn cursor(&self) -> Option<CursorIcon> {
        (!self.disabled).then_some(if self.hold == Hold::Pointer {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        })
    }

    fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
        if self.disabled {
            return;
        }
        match event {
            Event::Pointer(p) => match p.phase {
                PointerPhase::Down if p.button == Some(PointerButton::Primary) => {
                    self.stop();
                    self.hold = Hold::Pressed(p.position);
                    ctx.capture_pointer();
                    ctx.request_focus();
                    ctx.handled();
                    if p.click_count == 2 {
                        if let Some(f) = self.on_activate.clone() {
                            self.hold = Hold::None;
                            f.call();
                        }
                    }
                }
                PointerPhase::Move => match self.hold {
                    Hold::Pressed(from) => {
                        let (x, y) = (p.position.x - from.x, p.position.y - from.y);
                        if x.hypot(y) >= DRAG_SLOP {
                            self.hold = Hold::Pointer;
                            self.state.start(self.item.clone(), p.position, true);
                            self.state.move_to(ctx.tree(), p.position, p.modifiers);
                        }
                        ctx.handled();
                    }
                    Hold::Pointer => {
                        self.state.move_to(ctx.tree(), p.position, p.modifiers);
                        ctx.handled();
                    }
                    _ => {}
                },
                PointerPhase::Up if p.button == Some(PointerButton::Primary) => {
                    if self.hold == Hold::Pointer {
                        // Once more: the content may have scrolled under a
                        // pointer that stood still.
                        self.state.move_to(ctx.tree(), p.position, p.modifiers);
                        self.hold = Hold::None;
                        self.state.drop_here();
                    }
                    if self.hold != Hold::Keyboard {
                        self.hold = Hold::None;
                    }
                    ctx.release_pointer();
                    ctx.handled();
                }
                PointerPhase::Cancel => self.stop(),
                _ => {}
            },
            Event::Key(k) if k.is_pressed() => {
                let code = &k.code;
                // A key held down says it again and again; what it picked up must
                // not be let go by that, nor a component be added twenty times.
                if k.repeat && (code.is(NamedKey::Enter) || code.is(NamedKey::Space)) {
                    return ctx.handled();
                }
                match self.hold {
                    Hold::Keyboard => self.carry(ctx, k),
                    Hold::Pointer | Hold::Pressed(_) if code.is(NamedKey::Escape) => {
                        self.stop();
                        ctx.release_pointer();
                        ctx.handled();
                    }
                    Hold::None
                        if k.modifiers.is_empty()
                            && (code.is(NamedKey::Enter) || code.is(NamedKey::Space)) =>
                    {
                        ctx.handled();
                        self.activate(ctx);
                    }
                    _ => {}
                }
            }
            Event::Focus(f) => {
                let gained = *f == FocusEvent::Gained;
                if !gained && self.hold == Hold::Keyboard {
                    self.stop();
                }
                self.ring.set_target(if gained { 1.0 } else { 0.0 });
                ctx.request_animation();
            }
            _ => {}
        }
    }

    fn advance(&mut self, tick: &Tick) -> Dirty {
        if !self.ring.is_animating() {
            return Dirty::NONE;
        }
        tick.advance(&mut self.ring);
        if self.ring.is_animating() {
            Dirty::PAINT | Dirty::ANIMATION
        } else {
            Dirty::PAINT
        }
    }

    fn is_animating(&self) -> bool {
        self.ring.is_animating()
    }

    fn settle_motion(&mut self) {
        self.ring.settle();
    }
}

struct DragSourceProps {
    state: DragState,
    item: DragItem,
    disabled: bool,
    corners: Corners,
    ring: FocusRing,
    on_activate: Option<Callback>,
}

impl ViewNode for DragSourceProps {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(DragSourceBox {
            state: self.state.clone(),
            item: self.item.clone(),
            disabled: self.disabled,
            corners: self.corners,
            ring_style: self.ring,
            on_activate: self.on_activate.clone(),
            hold: Hold::None,
            ring: SpringValue::new(0.0)
                .with_spring(Spring::smooth())
                .decorative(),
        })
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<DragSourceBox>()
            .expect("the same view type means the same render node type");
        if n.state != self.state || self.disabled {
            n.abandon();
        }
        let mut dirty = Dirty::NONE;
        if n.corners != self.corners
            || n.ring_style != self.ring
            || n.disabled != self.disabled
            || n.item.label != self.item.label
        {
            dirty |= Dirty::PAINT;
        }
        n.state = self.state.clone();
        n.item = self.item.clone();
        n.disabled = self.disabled;
        n.corners = self.corners;
        n.ring_style = self.ring;
        n.on_activate.clone_from(&self.on_activate);
        dirty
    }
}

/// Let `child` be picked up as `item`. See the [module docs](self).
///
/// The child keeps its look; give it at least 44 points of height, because it is
/// a control.
pub fn drag_source(state: &DragState, item: DragItem, child: impl Into<View>) -> DragSource {
    drag_source_in(&crate::active_theme(), state, item, child)
}

/// [`drag_source`] with an explicit theme.
pub fn drag_source_in(
    theme: &Theme,
    state: &DragState,
    item: DragItem,
    child: impl Into<View>,
) -> DragSource {
    DragSource {
        child: child.into(),
        key: None,
        props: DragSourceProps {
            state: state.clone(),
            item,
            disabled: false,
            corners: theme.corners_of(RadiusToken::Md),
            ring: FocusRing::new(theme.space(0.5), theme.color_of(ColorToken::FocusRing)),
            on_activate: None,
        },
    }
}

/// Builder for a drag source. See [`drag_source`].
pub struct DragSource {
    child: View,
    key: Option<Key>,
    props: DragSourceProps,
}

impl DragSource {
    /// Identity among siblings.
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// What Enter, Space and a double click do instead of picking the item up,
    /// for example insert it at the selection.
    pub fn on_activate(mut self, f: impl Fn() + 'static) -> Self {
        self.props.on_activate = Some(Callback::new(f));
        self
    }

    /// Cannot be picked up for now.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.props.disabled = disabled;
        self
    }
}

impl From<DragSource> for View {
    fn from(s: DragSource) -> View {
        let mut b = Builder::new(s.props).child(s.child);
        if let Some(key) = s.key {
            b = b.key(key);
        }
        b.into()
    }
}

// ---------------------------------------------------------------------------
// Layer and preview
// ---------------------------------------------------------------------------

/// The node behind [`drag_layer`]: the content, and the preview over it.
#[derive(Debug)]
struct DragLayerBox {
    state: DragState,
}

impl RenderNode for DragLayerBox {
    fn type_name(&self) -> &'static str {
        "DragLayer"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let content = ctx.child(0);
        let size = ctx.layout_child(content, constraints);
        ctx.place_child(content, Point::ZERO);
        let preview = ctx.child(1);
        ctx.layout_child(preview, BoxConstraints::tight(size));
        ctx.place_child(preview, Point::ZERO);
        size
    }

    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }
}

struct DragLayerProps {
    state: DragState,
}

impl ViewNode for DragLayerProps {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(DragLayerBox {
            state: self.state.clone(),
        })
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        if let Some(n) = node.downcast_mut::<DragLayerBox>() {
            n.state = self.state.clone();
        }
        Dirty::NONE
    }
}

/// Fills the layer and draws its child at a window position. Moving it is a
/// repaint, not a layout.
#[derive(Debug, Clone, PartialEq)]
struct PreviewBox {
    at: Point,
    label: Option<String>,
}

impl RenderNode for PreviewBox {
    fn type_name(&self) -> &'static str {
        "DragPreview"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let size = constraints.biggest();
        if ctx.child_count() > 0 {
            let child = ctx.child(0);
            ctx.layout_child(child, BoxConstraints::loose(size));
            ctx.place_child(child, Point::ZERO);
        }
        size
    }

    fn paint(&self, ctx: &mut PaintCtx<'_>) {
        let at = ctx.tree().to_local(ctx.node(), self.at);
        let to = Transform::translate(at.x + PREVIEW_OFFSET.x, at.y + PREVIEW_OFFSET.y);
        ctx.with_transform(to, |ctx| ctx.paint_children());
    }

    /// The picture is for the eyes; what is being carried is said once.
    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Label;
        node.live = AccessLive::Polite;
        node.label.clone_from(&self.label);
        node.hidden = self.label.is_none();
    }

    fn hit_behavior(&self) -> HitBehavior {
        HitBehavior::Ignore
    }

    fn focus_policy(&self) -> FocusPolicy {
        FocusPolicy::NONE.skip_subtree()
    }
}

impl ViewNode for PreviewBox {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(self.clone())
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<PreviewBox>()
            .expect("the same view type means the same render node type");
        if n == self {
            return Dirty::NONE;
        }
        n.clone_from(self);
        Dirty::PAINT
    }
}

/// Draw the preview of a drag above `content`. Put it around everything, once.
///
/// Must be called while a component is being built, which the view of an
/// application always is.
pub fn drag_layer(state: &DragState, content: impl Into<View>) -> View {
    let state = state.clone();
    Builder::new(DragLayerProps {
        state: state.clone(),
    })
    .child(content)
    .child(component("drag-preview", move |_| {
        let item = state.item();
        let mut preview = Builder::new(PreviewBox {
            // Subscribed only during a drag, so nothing runs in between.
            at: item.as_ref().map_or(Point::ZERO, |_| state.position.get()),
            label: item
                .as_ref()
                .map(|i| i.label.clone())
                .filter(|l| !l.is_empty()),
        });
        if let Some(item) = &item {
            preview = preview.child(match &item.preview {
                Some(build) => build(),
                None => default_preview(&item.label),
            });
        }
        preview.into()
    }))
    .into()
}

fn default_preview(label: &str) -> View {
    let theme = crate::active_theme();
    div()
        .child(crate::text(label).color(theme.color_of(ColorToken::Label)))
        .padding(Insets::symmetric(
            theme.space_of(SpaceToken::S3),
            theme.space_of(SpaceToken::S2),
        ))
        .bg(ColorToken::SurfaceElevated)
        // The shadow alone does not show on a white page.
        .border_1()
        .border_color(ColorToken::Border)
        .rounded(RadiusToken::Md)
        .shadow(theme.shadow_of(ShadowToken::Md))
        .into()
}
