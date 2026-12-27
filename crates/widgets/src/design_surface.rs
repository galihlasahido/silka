//! **A design surface**: show an interface to be edited instead of used.
//!
//! The surface goes around ordinary views. While it is
//! [active](DesignSurface::active) it takes every pointer and key before them: a
//! button inside is not pressed, a field gets no focus. The application hears
//! instead which of the views it named with [`design_node`] are under the
//! pointer, and gives back what to draw on top: a selection with its name and
//! resize handles, the outline under the pointer, a highlighted container, the
//! line where a dropped component will land. None of it touches the layout.
//!
//! ```
//! use silka_core::app::AppRuntime;
//! use silka_core::signals::use_signal;
//! use silka_core::view::column;
//! use silka_widgets::design_surface::{
//!     design_node, design_surface, selected, SurfacePhase, use_surface_handle,
//! };
//! use silka_widgets::{button, text};
//!
//! let ui = AppRuntime::new(|_| {
//!     let handle = use_surface_handle();
//!     let selection = use_signal(|| None);
//!     let page = design_node(
//!         "page",
//!         column([
//!             design_node("title", text("Customers")),
//!             design_node("add", button("Add")),
//!         ]),
//!     );
//!     design_surface(page)
//!         .active(true)
//!         .handle(&handle)
//!         .selection(selection.get().map(|tag| selected(tag).name("Button").resizable(true)))
//!         .on_pointer(move |e| {
//!             if e.phase == SurfacePhase::Down {
//!                 selection.set(e.innermost().cloned());
//!             }
//!         })
//!         .into()
//! });
//! # drop(ui);
//! ```
//!
//! ## Where things are
//!
//! A [`SurfaceHandle`] answers for the frame on screen: the rectangle of a tag,
//! what is at a point, and where something dropped at a point belongs
//! ([`SurfaceHandle::place`]). That is what a [`drop_target`](crate::drop_target) around the
//! surface needs; the local position it reports is a surface position.
//!
//! | Coordinates | Start at | Unit |
//! |---|---|---|
//! | window | the window's top-left corner | points |
//! | surface | the surface's top-left corner | points, as seen |
//! | content | the same corner | points before zoom, the unit of layout |
//!
//! ## Zoom
//!
//! [`DesignSurface::zoom`] shows the content larger or smaller. The surface then
//! takes up that much more or less room, so inside a scroll view everything can
//! be reached. Outlines, names and handles keep their size. Text is rasterised
//! for the size it is shown at.
//!
//! ## Keyboard
//!
//! The surface is one Tab stop. [`DesignSurface::on_key`] gets the keys; the
//! ones it does not take go on to the shortcuts around it. The resize handles
//! are 8 points large and answer within 16, below the usual 44, because eight of
//! them have to fit around one button. Offer the same change through keys or
//! number fields as well.

use std::cell::RefCell;
use std::rc::Rc;

use silka_core::access::{AccessActions, AccessNode, AccessRole};
use silka_core::animation::{Spring, SpringValue, Tick};
use silka_core::input::{
    CursorIcon, DragPhase, Event, EventCtx, FocusEvent, FocusPolicy, HitBehavior, KeyEvent,
    Modifiers, NamedKey, PointerButton, PointerEvent, PointerPhase,
};
use silka_core::scheduler::Dirty;
use silka_core::signals::{use_signal, Key};
use silka_core::tree::{
    Axis, BoxConstraints, FocusRing, LayoutCtx, LayoutMode, NodeId, PaintCtx, RenderNode,
    RenderTree, TaffyBox, ViewTag,
};
use silka_core::view::{Builder, View, ViewNode};
use silka_paint::{Color, CornerStyle, Corners, Insets, Point, Quad, Rect, Size, Transform};
use silka_text::{FontWeight, TextConstraints, TextStyle};
use silka_theme::{ColorToken, RadiusToken, Theme};

use crate::drag_drop::{DragItem, DragState, DRAG_SLOP};
use crate::fonts::Fonts;
use crate::overlay::OverlayEntry;

/// Name `view` for the surface around it; [`tagged`](silka_core::view::tagged)
/// under the name this module's users look for.
pub use silka_core::view::tagged as design_node;

/// The side of a resize handle.
const HANDLE: f32 = 8.0;

/// How far around the centre of a handle a press still takes it.
const HANDLE_REACH: f32 = 8.0;

/// Below this length an edge has no handle in its middle: it would cover the
/// ones at the corners.
const MIDDLE_HANDLE_MIN: f32 = 32.0;

/// How far inside its edge a container leaves a drop to the one around it.
const EDGE: f32 = 6.0;

/// The thickness of the insertion line.
const LINE: f32 = 3.0;

// ---------------------------------------------------------------------------
// The frame on screen
// ---------------------------------------------------------------------------

/// One tagged view as it was last drawn, in surface coordinates.
#[derive(Debug, Clone)]
struct Placed {
    tag: ViewTag,
    parent: Option<usize>,
    rect: Rect,
    /// The part that is not cut off by a scroll view.
    shown: Rect,
    /// What the scroll view it is in shows; `None` outside any.
    clip: Option<Rect>,
    /// The direction of the container this view is an item of.
    flow: Option<Axis>,
    /// The direction in which this view arranges its own content.
    axis: Option<Axis>,
}

#[derive(Debug, Default)]
struct Snapshot {
    placed: Vec<Placed>,
    origin: Point,
    /// How much an outer surface magnifies this one; nearly always 1.
    outer: f32,
    zoom: f32,
    rtl: bool,
}

impl Snapshot {
    fn take(tree: &RenderTree, surface: NodeId, zoom: f32, rtl: bool) -> Self {
        let mut s = Self {
            placed: Vec::new(),
            origin: tree.global_offset(surface),
            outer: tree.scale_of(surface),
            zoom,
            rtl,
        };
        for child in tree.children(surface) {
            s.collect(tree, surface, *child, None, None, None);
        }
        s
    }

    fn collect(
        &mut self,
        tree: &RenderTree,
        surface: NodeId,
        id: NodeId,
        parent: Option<usize>,
        flow: Option<Axis>,
        clip: Option<Rect>,
    ) {
        if tree
            .node_ref::<OverlayEntry>(id)
            .is_some_and(|o| !o.is_visible())
        {
            return;
        }
        let rect = tree.rect_in(id, surface);
        let shown = clip.map_or(rect, |c| rect.intersect(c).unwrap_or_default());
        let (mut parent, mut flow) = (parent, flow);
        for tag in tree.tags(id).iter().rev() {
            self.placed.push(Placed {
                tag: tag.clone(),
                parent,
                rect,
                shown,
                clip,
                flow,
                axis: None,
            });
            parent = Some(self.placed.len() - 1);
            // What is inside a named view is arranged by that view, not by the
            // container around it.
            flow = None;
        }
        if let Some(container) = tree.node_ref::<TaffyBox>(id) {
            let axis = match container.style.mode {
                LayoutMode::Flex => container.style.axis,
                LayoutMode::Grid => Axis::Horizontal,
            };
            flow = Some(axis);
            if let Some(p) = parent {
                self.placed[p].axis.get_or_insert(axis);
            }
        }
        let clips = tree.render(id).is_some_and(|r| r.clips_children());
        for child in tree.children(id) {
            let clip = if clips { Some(shown) } else { clip };
            self.collect(tree, surface, *child, parent, flow, clip);
        }
    }

    fn find(&self, tag: &ViewTag) -> Option<usize> {
        self.placed.iter().position(|p| p.tag == *tag)
    }

    fn hits(&self, point: Point) -> Vec<SurfaceHit> {
        // The list is in drawing order, so the last one is on top.
        let mut next = self.placed.iter().rposition(|p| p.shown.contains(point));
        let mut hits = Vec::new();
        while let Some(i) = next {
            let p = &self.placed[i];
            hits.push(SurfaceHit {
                tag: p.tag.clone(),
                local: Point::new(
                    (point.x - p.rect.min_x()) / self.zoom,
                    (point.y - p.rect.min_y()) / self.zoom,
                ),
                rect: p.rect,
            });
            next = p.parent;
        }
        hits
    }

    fn children(&self, container: usize) -> Vec<&Placed> {
        self.placed
            .iter()
            .filter(|p| p.parent == Some(container))
            .collect()
    }

    fn axis(&self, container: usize, children: &[&Placed]) -> Axis {
        children
            .iter()
            .find_map(|c| c.flow)
            .or(self.placed[container].axis)
            .unwrap_or(Axis::Vertical)
    }

    fn insertion(&self, container: &ViewTag, point: Point) -> Option<Insertion> {
        let at = self.find(container)?;
        let children = self.children(at);
        let axis = self.axis(at, &children);
        let mirrored = self.rtl && axis == Axis::Horizontal;
        // A rectangle as (start, end) along the reading direction and (from, to)
        // across it.
        let spans = |r: Rect| {
            let from = turn(axis, r.origin);
            let to = turn(axis, Point::new(r.max_x(), r.max_y()));
            let along = if mirrored {
                (-to.0, -from.0)
            } else {
                (from.0, to.0)
            };
            (along, (from.1, to.1))
        };
        let (along, across) = turn(axis, point);
        let along = if mirrored { -along } else { along };

        // A grid and a wrapping row have lines. Find the one the pointer is at,
        // and only then the place in it: how wide or tall a single view is says
        // nothing about where the pointer is.
        struct Line {
            first: usize,
            last_start: f32,
            from: f32,
            to: f32,
            before: usize,
        }
        let mut lines: Vec<Line> = Vec::new();
        for (i, child) in children.iter().enumerate() {
            let ((start, end), (from, to)) = spans(child.rect);
            let before = usize::from((start + end) * 0.5 < along);
            match lines.last_mut() {
                Some(l) if start > l.last_start + 0.5 || from < l.to - 0.5 => {
                    l.last_start = start;
                    l.from = l.from.min(from);
                    l.to = l.to.max(to);
                    l.before += before;
                }
                _ => lines.push(Line {
                    first: i,
                    last_start: start,
                    from,
                    to,
                    before,
                }),
            }
        }
        let away = |l: &Line| (l.from - across).max(across - l.to).max(0.0);
        let index = lines
            .iter()
            .min_by(|a, b| away(a).total_cmp(&away(b)))
            .map_or(0, |l| l.first + l.before);
        Some(Insertion {
            parent: container.clone(),
            index,
        })
    }

    /// Where to draw the line for `at`, and what it must stay inside.
    fn insertion_line(&self, at: &Insertion) -> Option<(Rect, Option<Rect>)> {
        let container = self.find(&at.parent)?;
        let children = self.children(container);
        let axis = self.axis(container, &children);
        let mirrored = self.rtl && axis == Axis::Horizontal;
        // The place after a view and before the next one, along the axis.
        let end = |r: Rect| match (axis, mirrored) {
            (Axis::Horizontal, false) => r.max_x(),
            (Axis::Horizontal, true) => r.min_x(),
            (Axis::Vertical, _) => r.max_y(),
        };
        let start = |r: Rect| match (axis, mirrored) {
            (Axis::Horizontal, false) => r.min_x(),
            (Axis::Horizontal, true) => r.max_x(),
            (Axis::Vertical, _) => r.min_y(),
        };
        let toward = if mirrored { -1.0 } else { 1.0 };
        let before = at.index.checked_sub(1).and_then(|i| children.get(i));
        let after = children.get(at.index);
        let (along, beside) = match (before, after) {
            (Some(b), Some(a)) if (start(a.rect) - end(b.rect)) * toward >= 0.0 => (
                (end(b.rect) + start(a.rect)) * 0.5,
                if a.rect.size.height * a.rect.size.width > b.rect.size.height * b.rect.size.width {
                    a.rect
                } else {
                    b.rect
                },
            ),
            // The next one starts a new line, or there is none before.
            (_, Some(a)) => (start(a.rect) - toward * LINE, a.rect),
            (Some(b), None) => (end(b.rect) + toward * LINE, b.rect),
            (None, None) => {
                let inside = self.placed[container].rect.deflate(Insets::all(LINE * 2.0));
                (start(inside), inside)
            }
        };
        let clip = children
            .first()
            .map_or(self.placed[container].clip, |c| c.clip);
        let line = match axis {
            Axis::Horizontal => Rect::new(
                along - LINE * 0.5,
                beside.min_y(),
                LINE,
                beside.size.height.max(LINE * 4.0),
            ),
            Axis::Vertical => Rect::new(
                beside.min_x(),
                along - LINE * 0.5,
                beside.size.width.max(LINE * 4.0),
                LINE,
            ),
        };
        Some((line, clip))
    }
}

/// Draw inside `clip`, when there is one.
fn clipped(ctx: &mut PaintCtx<'_>, clip: Option<Rect>, f: impl FnOnce(&mut PaintCtx<'_>)) {
    match clip {
        Some(clip) => {
            ctx.with_clip_rect(clip, f);
        }
        None => f(ctx),
    }
}

/// True unless `clip` cuts off this point; its very edge can be seen.
fn in_view(clip: Option<Rect>, p: Point) -> bool {
    clip.map_or(true, |c| {
        p.x >= c.min_x() && p.x <= c.max_x() && p.y >= c.min_y() && p.y <= c.max_y()
    })
}

/// A point as (along the axis, across it).
fn turn(axis: Axis, p: Point) -> (f32, f32) {
    match axis {
        Axis::Horizontal => (p.x, p.y),
        Axis::Vertical => (p.y, p.x),
    }
}

/// Where in a container something new belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Insertion {
    /// The container.
    pub parent: ViewTag,
    /// The place among the container's children, as
    /// [`SurfaceHandle::children`] lists them: 0 is before the first.
    pub index: usize,
}

/// A tagged view under a point.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceHit {
    /// Its name.
    pub tag: ViewTag,
    /// The point in the view's own coordinates, before zoom.
    pub local: Point,
    /// The view's rectangle in surface coordinates.
    pub rect: Rect,
}

/// Answers where the tagged views of a [`design_surface`] are.
///
/// Give the same handle to the surface and to whoever asks, for example the
/// callback of a drop target. The answers are about the last frame drawn;
/// before the first one, and for tags that are not on the surface, there are
/// none.
#[derive(Clone, Default)]
pub struct SurfaceHandle(Rc<RefCell<Snapshot>>);

impl SurfaceHandle {
    /// A handle not yet connected to a surface.
    pub fn new() -> Self {
        Self::default()
    }

    /// The rectangle of `tag` in surface coordinates. When several views carry
    /// the tag, as in the rows of a list, that of the first.
    pub fn rect(&self, tag: impl Into<ViewTag>) -> Option<Rect> {
        let s = self.0.borrow();
        s.find(&tag.into()).map(|i| s.placed[i].rect)
    }

    /// The rectangle of `tag` in window coordinates.
    pub fn window_rect(&self, tag: impl Into<ViewTag>) -> Option<Rect> {
        let r = self.rect(tag)?;
        let s = self.0.borrow();
        Some(Rect::new(
            s.origin.x + r.min_x() * s.outer,
            s.origin.y + r.min_y() * s.outer,
            r.size.width * s.outer,
            r.size.height * s.outer,
        ))
    }

    /// The tagged views at a surface position, innermost first. Parts scrolled
    /// out of view do not count.
    pub fn hits(&self, position: Point) -> Vec<SurfaceHit> {
        self.0.borrow().hits(position)
    }

    /// The tagged views directly inside `tag`, in order.
    pub fn children(&self, tag: impl Into<ViewTag>) -> Vec<ViewTag> {
        let s = self.0.borrow();
        let Some(i) = s.find(&tag.into()) else {
            return Vec::new();
        };
        s.children(i).iter().map(|c| c.tag.clone()).collect()
    }

    /// The direction in which `tag` arranges its children; a grid counts as
    /// horizontal. `None` for an unknown tag.
    pub fn axis(&self, tag: impl Into<ViewTag>) -> Option<Axis> {
        let s = self.0.borrow();
        let i = s.find(&tag.into())?;
        Some(s.axis(i, &s.children(i)))
    }

    /// Where in `container` something dropped at this surface position belongs.
    pub fn insertion(&self, container: impl Into<ViewTag>, position: Point) -> Option<Insertion> {
        self.0.borrow().insertion(&container.into(), position)
    }

    /// Where something dropped at this surface position belongs: in the innermost
    /// view there that `accepts` children.
    ///
    /// `moving` is the view being dragged, when it comes from this surface; it is
    /// never put into itself. Its own place still counts in
    /// [`Insertion::index`], because it is still there.
    ///
    /// The outermost points of a container belong to the one around it. A row
    /// that fills its page would otherwise leave no way to put anything between
    /// it and the next one.
    pub fn place(
        &self,
        position: Point,
        moving: Option<&ViewTag>,
        accepts: impl Fn(&ViewTag) -> bool,
    ) -> Option<Insertion> {
        let mut hits = self.hits(position);
        if let Some(own) = moving.and_then(|m| hits.iter().rposition(|h| h.tag == *m)) {
            hits.drain(..=own);
        }
        let mut containers = hits.into_iter().filter(|h| accepts(&h.tag));
        let mut into = containers.next()?;
        for around in containers {
            let axis = self.axis(&around.tag)?;
            let (from, to) = (into.rect.origin, into.rect.size);
            let (at, start, length) = match axis {
                Axis::Horizontal => (position.x, from.x, to.width),
                Axis::Vertical => (position.y, from.y, to.height),
            };
            let edge = EDGE.min(length * 0.25);
            if at >= start + edge && at <= start + length - edge {
                break;
            }
            into = around;
        }
        self.insertion(into.tag, position)
    }

    /// A window position in surface coordinates.
    pub fn to_surface(&self, window: Point) -> Point {
        let s = self.0.borrow();
        let outer = if s.outer > 0.0 { s.outer } else { 1.0 };
        Point::new(
            (window.x - s.origin.x) / outer,
            (window.y - s.origin.y) / outer,
        )
    }
}

impl PartialEq for SurfaceHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl core::fmt::Debug for SurfaceHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "SurfaceHandle({} tags)", self.0.borrow().placed.len())
    }
}

/// A [`SurfaceHandle`] kept by the component being built.
pub fn use_surface_handle() -> SurfaceHandle {
    use_signal(SurfaceHandle::new).peek()
}

// ---------------------------------------------------------------------------
// Reports
// ---------------------------------------------------------------------------

/// What the pointer did on an active surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfacePhase {
    /// The primary button went down.
    Down,
    /// The pointer moved, with or without the button held
    /// ([`SurfacePointer::pressed`]).
    Move,
    /// The primary button came up.
    Up,
    /// The second press of a double click; it follows its own
    /// [`SurfacePhase::Down`].
    DoubleClick,
    /// The secondary button went down: open a context menu.
    ContextMenu,
    /// The pointer left the surface.
    Leave,
    /// The press was called off, by Escape or by the system.
    Cancel,
}

/// One pointer report of a [`design_surface`].
#[derive(Debug, Clone, PartialEq)]
pub struct SurfacePointer {
    /// What happened.
    pub phase: SurfacePhase,
    /// The tagged views under the pointer, innermost first.
    pub hits: Vec<SurfaceHit>,
    /// The pointer in surface coordinates.
    pub position: Point,
    /// The pointer in content coordinates.
    pub content: Point,
    /// The pointer in window coordinates, for placing a menu.
    pub window: Point,
    /// True while the primary button is held.
    pub pressed: bool,
    /// The modifiers held.
    pub modifiers: Modifiers,
}

impl SurfacePointer {
    /// The innermost tagged view under the pointer.
    pub fn innermost(&self) -> Option<&ViewTag> {
        self.hits.first().map(|h| &h.tag)
    }

    /// True when `tag` is under the pointer, at any depth.
    pub fn is_over(&self, tag: &ViewTag) -> bool {
        self.hits.iter().any(|h| h.tag == *tag)
    }
}

/// One of the eight resize handles, named by its place on a screen (not
/// mirrored for right-to-left text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl ResizeHandle {
    /// All eight, clockwise from the top-left corner.
    pub const ALL: [ResizeHandle; 8] = [
        ResizeHandle::TopLeft,
        ResizeHandle::Top,
        ResizeHandle::TopRight,
        ResizeHandle::Right,
        ResizeHandle::BottomRight,
        ResizeHandle::Bottom,
        ResizeHandle::BottomLeft,
        ResizeHandle::Left,
    ];

    /// Which edges it moves, as (horizontal, vertical): -1 the left or top one,
    /// 1 the right or bottom one, 0 neither.
    pub fn edges(self) -> (i8, i8) {
        match self {
            ResizeHandle::TopLeft => (-1, -1),
            ResizeHandle::Top => (0, -1),
            ResizeHandle::TopRight => (1, -1),
            ResizeHandle::Right => (1, 0),
            ResizeHandle::BottomRight => (1, 1),
            ResizeHandle::Bottom => (0, 1),
            ResizeHandle::BottomLeft => (-1, 1),
            ResizeHandle::Left => (-1, 0),
        }
    }

    fn cursor(self) -> CursorIcon {
        match self.edges() {
            (0, _) => CursorIcon::ResizeVertical,
            (_, 0) => CursorIcon::ResizeHorizontal,
            (x, y) if x == y => CursorIcon::ResizeNwSe,
            _ => CursorIcon::ResizeNeSw,
        }
    }

    /// Its centre on the rectangle `r`; `None` where the edge is too short.
    fn place(self, r: Rect) -> Option<Point> {
        let (x, y) = self.edges();
        if (x == 0 && r.size.width < MIDDLE_HANDLE_MIN)
            || (y == 0 && r.size.height < MIDDLE_HANDLE_MIN)
        {
            return None;
        }
        let c = r.center();
        Some(Point::new(
            c.x + f32::from(x) * r.size.width * 0.5,
            c.y + f32::from(y) * r.size.height * 0.5,
        ))
    }

    /// `r` with this handle moved by `delta`; an edge stops at the opposite one.
    fn resize(self, r: Rect, delta: Point) -> Rect {
        let along = |edge: i8, from: f32, length: f32, by: f32| match edge {
            -1 => {
                let by = by.min(length);
                (from + by, length - by)
            }
            1 => (from, (length + by).max(0.0)),
            _ => (from, length),
        };
        let (x, y) = self.edges();
        let (left, width) = along(x, r.min_x(), r.size.width, delta.x);
        let (top, height) = along(y, r.min_y(), r.size.height, delta.y);
        Rect::new(left, top, width, height)
    }
}

/// A drag on a resize handle. Everything is in content coordinates, the unit a
/// width or height property has, whatever the zoom.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceResize {
    /// The selected view.
    pub tag: ViewTag,
    /// The handle being dragged.
    pub handle: ResizeHandle,
    /// [`DragPhase::Start`] with the first movement, then
    /// [`DragPhase::Update`], and at last [`DragPhase::End`] or
    /// [`DragPhase::Cancel`]. A click on a handle reports nothing.
    pub phase: DragPhase,
    /// How far the pointer is from where it went down.
    pub delta: Point,
    /// The view's rectangle when the drag began.
    pub from: Rect,
    /// The rectangle asked for now; after a cancel, [`SurfaceResize::from`]
    /// again.
    pub to: Rect,
    /// The modifiers held, for example Shift to keep the proportions.
    pub modifiers: Modifiers,
}

// ---------------------------------------------------------------------------
// Decorations
// ---------------------------------------------------------------------------

/// A selected view: an outline, optionally with a name and resize handles.
#[derive(Debug, Clone, PartialEq)]
pub struct Selected {
    tag: ViewTag,
    name: Option<String>,
    resizable: bool,
}

/// Outline `tag` as selected. See [`DesignSurface::selection`].
pub fn selected(tag: impl Into<ViewTag>) -> Selected {
    Selected {
        tag: tag.into(),
        name: None,
        resizable: false,
    }
}

impl Selected {
    /// Show this name in a small tag at the outline.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Show resize handles; they report to [`DesignSurface::on_resize`].
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }
}

/// The colours and sizes of the decorations, resolved from a theme.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceStyle {
    /// Outlines, name tags, the insertion line.
    pub accent: Color,
    /// Text on [`SurfaceStyle::accent`].
    pub on_accent: Color,
    /// The inside of a resize handle.
    pub handle: Color,
    /// The wash over a highlighted container.
    pub highlight: Color,
    /// The thickness of the selection outline.
    pub outline: f32,
    /// The corners of a name tag.
    pub name_corners: Corners,
    /// The text style of a name tag.
    pub name_text: TextStyle,
    /// The ring shown while the surface has keyboard focus.
    pub focus_ring: FocusRing,
}

impl SurfaceStyle {
    /// The style that follows `theme`.
    pub fn from_theme(theme: &Theme) -> Self {
        let accent = theme.color_of(ColorToken::Accent);
        let caption = theme.typography.caption1;
        Self {
            accent,
            on_accent: theme.color_of(ColorToken::OnAccent),
            handle: theme.color_of(ColorToken::Surface),
            highlight: accent.with_alpha(accent.a * 0.12),
            outline: 1.5,
            name_corners: theme.corners_of(RadiusToken::Sm),
            name_text: TextStyle::new()
                .size(caption.size)
                .line_height(caption.line_height)
                .weight(FontWeight::MEDIUM),
            focus_ring: FocusRing::new(theme.space(0.5), theme.color_of(ColorToken::FocusRing)),
        }
    }
}

/// A decoration that fades with its tag: the old one stays while it goes.
#[derive(Debug)]
struct Fading {
    tag: Option<ViewTag>,
    shown: SpringValue<f32>,
}

impl Fading {
    fn new(tag: Option<ViewTag>) -> Self {
        let there = if tag.is_some() { 1.0 } else { 0.0 };
        Self {
            tag,
            shown: SpringValue::new(there)
                .with_spring(Spring::smooth().with_duration(0.15))
                .decorative(),
        }
    }

    fn set(&mut self, tag: &Option<ViewTag>) {
        match tag {
            Some(t) if self.tag.as_ref() != Some(t) => {
                self.tag = Some(t.clone());
                self.shown.jump_to(0.0);
                self.shown.set_target(1.0);
            }
            Some(_) => self.shown.set_target(1.0),
            None => self.shown.set_target(0.0),
        }
    }

    /// The tag and how visible it is, from 0 to 1.
    fn now(&self) -> Option<(&ViewTag, f32)> {
        let shown = self.shown.position().clamp(0.0, 1.0);
        self.tag
            .as_ref()
            .filter(|_| shown > 0.01)
            .map(|t| (t, shown))
    }
}

// ---------------------------------------------------------------------------
// Node
// ---------------------------------------------------------------------------

type PointerCallback = Rc<dyn Fn(&SurfacePointer)>;
type KeyCallback = Rc<dyn Fn(&KeyEvent) -> bool>;
type ResizeCallback = Rc<dyn Fn(&SurfaceResize)>;
type DragFrom = Rc<dyn Fn(&SurfacePointer) -> Option<DragItem>>;

#[derive(Clone)]
struct SurfaceProps {
    fonts: Fonts,
    style: SurfaceStyle,
    active: bool,
    label: String,
    zoom: f32,
    constraints: Option<BoxConstraints>,
    handle: SurfaceHandle,
    selection: Vec<Selected>,
    hovered: Option<ViewTag>,
    highlighted: Option<ViewTag>,
    insertion: Option<Insertion>,
    on_pointer: Option<PointerCallback>,
    on_key: Option<KeyCallback>,
    on_resize: Option<ResizeCallback>,
    drag_from: Option<(DragState, DragFrom)>,
}

/// What the primary button is doing.
enum Press {
    None,
    /// Held down. The report of the press, until it is clear whether a drag
    /// begins there.
    Held(Option<SurfacePointer>),
    Drag,
    Resize {
        resize: SurfaceResize,
        start: Point,
        started: bool,
    },
}

/// The node behind [`design_surface`].
pub struct DesignSurfaceBox {
    p: SurfaceProps,
    press: Press,
    over_handle: Option<ResizeHandle>,
    /// The magnification the content was last laid out for.
    laid_out_at: f32,
    hover: Fading,
    highlight: Fading,
    ring: SpringValue<f32>,
}

impl DesignSurfaceBox {
    /// True while the surface takes the input of its content.
    pub fn is_active(&self) -> bool {
        self.p.active
    }

    fn report(&self, phase: SurfacePhase, p: &PointerEvent, position: Point) -> SurfacePointer {
        SurfacePointer {
            phase,
            hits: if phase == SurfacePhase::Leave {
                Vec::new()
            } else {
                self.p.handle.hits(position)
            },
            position,
            content: Point::new(position.x / self.p.zoom, position.y / self.p.zoom),
            window: p.position,
            pressed: matches!(self.press, Press::Held(_)),
            modifiers: p.modifiers,
        }
    }

    fn send(&self, report: &SurfacePointer) {
        if let Some(f) = self.p.on_pointer.clone() {
            f(report);
        }
    }

    /// The handle at `at`, with the view it resizes.
    fn handle_at(&self, at: Point) -> Option<(ResizeHandle, &Selected, Rect)> {
        self.p.on_resize.as_ref()?;
        self.p
            .selection
            .iter()
            .filter(|s| s.resizable)
            .find_map(|s| {
                let snapshot = self.p.handle.0.borrow();
                let placed = &snapshot.placed[snapshot.find(&s.tag)?];
                let r = placed.rect;
                let handle = ResizeHandle::ALL.into_iter().find(|h| {
                    h.place(r)
                        .filter(|c| in_view(placed.clip, *c))
                        .is_some_and(|c| {
                            (c.x - at.x).abs() <= HANDLE_REACH && (c.y - at.y).abs() <= HANDLE_REACH
                        })
                })?;
                Some((handle, s, r))
            })
    }

    fn pointer(&mut self, ctx: &mut EventCtx<'_>, p: &PointerEvent) {
        let at = ctx.local();
        match p.phase {
            PointerPhase::Down if p.button == Some(PointerButton::Primary) => {
                ctx.capture_pointer();
                ctx.request_focus();
                ctx.handled();
                if let Some((handle, selected, r)) = self.handle_at(at) {
                    let z = self.p.zoom;
                    let from = Rect::new(
                        r.min_x() / z,
                        r.min_y() / z,
                        r.size.width / z,
                        r.size.height / z,
                    );
                    self.press = Press::Resize {
                        resize: SurfaceResize {
                            tag: selected.tag.clone(),
                            handle,
                            phase: DragPhase::Start,
                            delta: Point::ZERO,
                            from,
                            to: from,
                            modifiers: p.modifiers,
                        },
                        start: at,
                        started: false,
                    };
                    return;
                }
                self.press = Press::Held(None);
                let mut report = self.report(SurfacePhase::Down, p, at);
                self.press = Press::Held(Some(report.clone()));
                self.send(&report);
                if p.click_count == 2 {
                    report.phase = SurfacePhase::DoubleClick;
                    self.send(&report);
                }
            }
            PointerPhase::Down if p.button == Some(PointerButton::Secondary) => {
                ctx.request_focus();
                ctx.handled();
                self.send(&self.report(SurfacePhase::ContextMenu, p, at));
            }
            PointerPhase::Move => {
                ctx.handled();
                self.moved(ctx, p, at);
            }
            PointerPhase::Up if p.button == Some(PointerButton::Primary) => {
                ctx.release_pointer();
                ctx.handled();
                match std::mem::replace(&mut self.press, Press::None) {
                    Press::Held(_) => self.send(&self.report(SurfacePhase::Up, p, at)),
                    Press::Drag => {
                        if let Some((state, _)) = &self.p.drag_from {
                            state.move_to(ctx.tree(), p.position, p.modifiers);
                            state.drop_here();
                        }
                    }
                    Press::Resize {
                        mut resize,
                        started: true,
                        ..
                    } => {
                        resize.phase = DragPhase::End;
                        self.send_resize(&resize);
                    }
                    _ => {}
                }
            }
            PointerPhase::Leave => {
                self.over_handle = None;
                self.send(&self.report(SurfacePhase::Leave, p, at));
            }
            PointerPhase::Cancel => {
                if matches!(self.press, Press::Held(_)) {
                    self.send(&self.report(SurfacePhase::Cancel, p, at));
                }
                self.call_off();
            }
            _ => {}
        }
    }

    fn moved(&mut self, ctx: &mut EventCtx<'_>, p: &PointerEvent, at: Point) {
        match &mut self.press {
            Press::None => {
                self.over_handle = self.handle_at(at).map(|h| h.0);
                self.send(&self.report(SurfacePhase::Move, p, at));
            }
            Press::Held(down) => {
                let far = down
                    .as_ref()
                    .is_some_and(|d| (at.x - d.position.x).hypot(at.y - d.position.y) >= DRAG_SLOP);
                // Asked once per press: a refusal is a refusal.
                if let Some(down) = far.then(|| down.take()).flatten() {
                    if let Some((state, from)) = self.p.drag_from.clone() {
                        if let Some(item) = from(&down) {
                            self.press = Press::Drag;
                            state.start(item, p.position, true);
                            state.move_to(ctx.tree(), p.position, p.modifiers);
                            return;
                        }
                    }
                }
                self.send(&self.report(SurfacePhase::Move, p, at));
            }
            Press::Drag => {
                if let Some((state, _)) = &self.p.drag_from {
                    state.move_to(ctx.tree(), p.position, p.modifiers);
                }
            }
            Press::Resize {
                resize,
                start,
                started,
            } => {
                let (x, y) = (at.x - start.x, at.y - start.y);
                if !*started && x.hypot(y) < DRAG_SLOP * 0.5 {
                    return;
                }
                resize.phase = if *started {
                    DragPhase::Update
                } else {
                    DragPhase::Start
                };
                *started = true;
                resize.delta = Point::new(x / self.p.zoom, y / self.p.zoom);
                resize.to = resize.handle.resize(resize.from, resize.delta);
                resize.modifiers = p.modifiers;
                let resize = resize.clone();
                self.send_resize(&resize);
            }
        }
    }

    fn send_resize(&self, resize: &SurfaceResize) {
        if let Some(f) = self.p.on_resize.clone() {
            f(resize);
        }
    }

    /// End whatever the button was doing without it having happened.
    fn call_off(&mut self) {
        match std::mem::replace(&mut self.press, Press::None) {
            Press::Drag => {
                if let Some((state, _)) = &self.p.drag_from {
                    state.cancel();
                }
            }
            Press::Resize {
                mut resize,
                started: true,
                ..
            } => {
                resize.phase = DragPhase::Cancel;
                resize.delta = Point::ZERO;
                resize.to = resize.from;
                self.send_resize(&resize);
            }
            _ => {}
        }
    }

    /// End it in the middle of a change to the tree, when the application cannot
    /// be called: a resize stays where it is, a drag is called off with the next
    /// frame.
    fn abandon(&mut self) {
        if let (Press::Drag, Some((state, _))) = (&self.press, &self.p.drag_from) {
            state.abandon();
        }
        self.press = Press::None;
    }

    fn key(&mut self, ctx: &mut EventCtx<'_>, k: &KeyEvent) {
        if k.code.is(NamedKey::Escape) && !matches!(self.press, Press::None) {
            if matches!(self.press, Press::Held(_)) {
                self.send(&SurfacePointer {
                    phase: SurfacePhase::Cancel,
                    hits: Vec::new(),
                    position: Point::ZERO,
                    content: Point::ZERO,
                    window: Point::ZERO,
                    pressed: false,
                    modifiers: k.modifiers,
                });
            }
            self.call_off();
            ctx.release_pointer();
            ctx.handled();
            return;
        }
        if self.p.on_key.clone().is_some_and(|f| f(k)) {
            ctx.handled();
        }
    }

    // -- painting -----------------------------------------------------------

    fn outline(&self, ctx: &mut PaintCtx<'_>, tag: &ViewTag, width: f32, color: Color) {
        let s = self.p.handle.0.borrow();
        // Every view with the tag: the rows of a list are one component.
        for placed in s.placed.iter().filter(|p| p.tag == *tag) {
            clipped(ctx, placed.clip, |ctx| {
                ctx.quad(Quad::new(placed.rect).border(width, color));
            });
        }
    }

    fn paint_selected(&self, ctx: &mut PaintCtx<'_>, selected: &Selected) {
        let style = &self.p.style;
        let (r, shown, clip) = {
            let s = self.p.handle.0.borrow();
            let Some(placed) = s.find(&selected.tag).map(|i| &s.placed[i]) else {
                return;
            };
            (placed.rect, placed.shown, placed.clip)
        };
        self.outline(ctx, &selected.tag, style.outline, style.accent);
        if selected.resizable {
            let places = ResizeHandle::ALL.iter().filter_map(|h| h.place(r));
            for c in places.filter(|c| in_view(clip, *c)) {
                let square = Rect::new(c.x - HANDLE * 0.5, c.y - HANDLE * 0.5, HANDLE, HANDLE);
                ctx.quad(
                    Quad::new(square)
                        .background(style.handle)
                        .corners(Corners::uniform(2.0, CornerStyle::Arc))
                        .border(style.outline, style.accent),
                );
            }
        }
        // The name stands at the part that can be seen, or nowhere.
        let Some(name) = selected.name.as_ref().filter(|_| !shown.size.is_empty()) else {
            return;
        };
        let r = shown;
        let (pad_x, pad_y) = (6.0, 2.0);
        let gap = if selected.resizable { HANDLE } else { 2.0 };
        self.p.fonts.with(|engine| {
            let layout = engine.layout(name, &style.name_text, TextConstraints::UNBOUNDED);
            let text = layout.measure().content_size;
            let size = Size::new(text.width + pad_x * 2.0, text.height + pad_y * 2.0);
            // Above the outline; under it when there is no room, and inside
            // when there is none there either.
            let y = if r.min_y() - gap >= size.height {
                r.min_y() - gap - size.height
            } else if r.max_y() + gap + size.height <= ctx.size().height {
                r.max_y() + gap
            } else {
                r.min_y() + gap
            };
            let x = if ctx.is_rtl() {
                r.max_x() - size.width
            } else {
                r.min_x()
            };
            let x = x.min(ctx.size().width - size.width).max(0.0);
            let plate = Rect::from_origin_size(Point::new(x, y), size);
            ctx.quad(
                Quad::new(plate)
                    .background(style.accent)
                    .corners(style.name_corners.clamp_to(size)),
            );
            let at = Point::new(x + pad_x, y + pad_y);
            ctx.glyph_run(engine.rasterize(&layout, at, style.on_accent));
        });
    }

    fn paint_decorations(&self, ctx: &mut PaintCtx<'_>) {
        let style = &self.p.style;
        if let Some((tag, shown)) = self.highlight.now() {
            let s = self.p.handle.0.borrow();
            if let Some(placed) = s.find(tag).map(|i| &s.placed[i]) {
                let wash = style.highlight;
                let quad = Quad::new(placed.rect)
                    .background(wash.with_alpha(wash.a * shown))
                    .border(
                        style.outline,
                        style.accent.with_alpha(style.accent.a * shown),
                    );
                clipped(ctx, placed.clip, |ctx| {
                    ctx.quad(quad);
                });
            }
        }
        if let Some((tag, shown)) = self.hover.now() {
            if !self.p.selection.iter().any(|s| s.tag == *tag) {
                let color = style.accent.with_alpha(style.accent.a * 0.6 * shown);
                self.outline(ctx, tag, 1.0, color);
            }
        }
        for selected in &self.p.selection {
            self.paint_selected(ctx, selected);
        }
        let line = self
            .p
            .insertion
            .as_ref()
            .and_then(|i| self.p.handle.0.borrow().insertion_line(i));
        if let Some((line, clip)) = line {
            clipped(ctx, clip, |ctx| {
                ctx.quad(
                    Quad::new(line)
                        .background(style.accent)
                        .corners(Corners::uniform(LINE * 0.5, CornerStyle::Arc)),
                );
            });
        }
        let ring = self.ring.position().clamp(0.0, 1.0) * style.focus_ring.width;
        if ring > 0.01 {
            // Inside the edge, where the scroll view around it cannot cut it
            // off.
            ctx.quad(Quad::new(ctx.local_bounds()).border(ring, style.focus_ring.color));
        }
    }
}

/// See the same on a drag source: nobody else would end the drag.
impl Drop for DesignSurfaceBox {
    fn drop(&mut self) {
        self.abandon();
    }
}

impl core::fmt::Debug for DesignSurfaceBox {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DesignSurfaceBox")
            .field("active", &self.p.active)
            .field("zoom", &self.p.zoom)
            .field("selection", &self.p.selection)
            .finish()
    }
}

impl RenderNode for DesignSurfaceBox {
    fn type_name(&self) -> &'static str {
        "DesignSurface"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        let zoom = self.p.zoom;
        let inner = self.p.constraints.unwrap_or(BoxConstraints::new(
            constraints.min_width / zoom,
            constraints.max_width / zoom,
            constraints.min_height / zoom,
            constraints.max_height / zoom,
        ));
        let child = ctx.child(0);
        let magnified = ctx.scale() * zoom;
        if magnified != self.laid_out_at {
            self.laid_out_at = magnified;
            ctx.invalidate_child(child);
        }
        let size = ctx.layout_child(child, inner);
        ctx.place_child(child, Point::ZERO);
        constraints.constrain(Size::new(size.width * zoom, size.height * zoom))
    }

    fn paint(&self, ctx: &mut PaintCtx<'_>) {
        *self.p.handle.0.borrow_mut() =
            Snapshot::take(ctx.tree(), ctx.node(), self.p.zoom, ctx.is_rtl());
        if self.p.zoom == 1.0 {
            ctx.paint_children();
        } else {
            ctx.with_transform(Transform::uniform_scale(self.p.zoom), |ctx| {
                ctx.paint_children()
            });
        }
        if self.p.active {
            self.paint_decorations(ctx);
        }
    }

    fn child_scale(&self) -> f32 {
        self.p.zoom
    }

    fn intercepts_input(&self) -> bool {
        self.p.active
    }

    fn access(&self, node: &mut AccessNode) {
        if self.p.active {
            node.role = AccessRole::Group;
            node.label = Some(self.p.label.clone());
            node.actions |= AccessActions::FOCUS;
            // The selection is all there is to say about the picture inside.
            let names: Vec<&str> = self
                .p
                .selection
                .iter()
                .filter_map(|s| s.name.as_deref())
                .collect();
            if !names.is_empty() {
                node.value = Some(names.join(", "));
            }
        } else {
            node.role = AccessRole::Container;
        }
    }

    fn hit_behavior(&self) -> HitBehavior {
        if self.p.active {
            HitBehavior::Opaque
        } else {
            HitBehavior::DeferToChild
        }
    }

    fn focus_policy(&self) -> FocusPolicy {
        if self.p.active {
            FocusPolicy::FOCUSABLE
        } else {
            FocusPolicy::NONE
        }
    }

    fn cursor(&self) -> Option<CursorIcon> {
        self.p.active.then_some(match &self.press {
            Press::Drag => CursorIcon::Grabbing,
            Press::Resize { resize, .. } => resize.handle.cursor(),
            _ => self
                .over_handle
                .map_or(CursorIcon::Default, ResizeHandle::cursor),
        })
    }

    fn event(&mut self, ctx: &mut EventCtx<'_>, event: &Event) {
        if let Event::Focus(f) = event {
            self.ring.set_target(match f {
                FocusEvent::Gained if self.p.active => 1.0,
                _ => 0.0,
            });
            ctx.request_animation();
            return;
        }
        if !self.p.active {
            return;
        }
        match event {
            Event::Pointer(p) => self.pointer(ctx, p),
            Event::Key(k) if k.is_pressed() => self.key(ctx, k),
            _ => {}
        }
    }

    fn advance(&mut self, tick: &Tick) -> Dirty {
        let mut dirty = Dirty::NONE;
        for value in [
            &mut self.hover.shown,
            &mut self.highlight.shown,
            &mut self.ring,
        ] {
            if value.is_animating() {
                tick.advance(value);
                dirty |= Dirty::PAINT;
            }
            if value.is_animating() {
                dirty |= Dirty::ANIMATION;
            }
        }
        dirty
    }

    fn is_animating(&self) -> bool {
        self.hover.shown.is_animating()
            || self.highlight.shown.is_animating()
            || self.ring.is_animating()
    }

    fn settle_motion(&mut self) {
        self.hover.shown.settle();
        self.highlight.shown.settle();
        self.ring.settle();
    }
}

impl ViewNode for SurfaceProps {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(DesignSurfaceBox {
            hover: Fading::new(self.hovered.clone()),
            highlight: Fading::new(self.highlighted.clone()),
            p: self.clone(),
            press: Press::None,
            over_handle: None,
            laid_out_at: 1.0,
            ring: SpringValue::new(0.0)
                .with_spring(Spring::smooth())
                .decorative(),
        })
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<DesignSurfaceBox>()
            .expect("the same view type means the same render node type");
        let mut dirty = Dirty::NONE;
        if n.p.zoom != self.zoom || n.p.constraints != self.constraints {
            dirty |= Dirty::LAYOUT | Dirty::PAINT;
        }
        if n.p.hovered != self.hovered || n.p.highlighted != self.highlighted {
            n.hover.set(&self.hovered);
            n.highlight.set(&self.highlighted);
            dirty |= Dirty::PAINT | Dirty::ANIMATION;
        }
        if n.p.active != self.active
            || n.p.selection != self.selection
            || n.p.insertion != self.insertion
            || n.p.style != self.style
            || n.p.label != self.label
            || n.p.handle != self.handle
            || !n.p.fonts.ptr_eq(&self.fonts)
        {
            dirty |= Dirty::PAINT;
        }
        if !self.active {
            n.abandon();
            n.over_handle = None;
        }
        n.p = self.clone();
        dirty
    }
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

/// Edit `content` instead of using it. See the [module docs](self).
pub fn design_surface(content: impl Into<View>) -> DesignSurface {
    design_surface_in(&crate::active_fonts(), &crate::active_theme(), content)
}

/// [`design_surface`] with explicit fonts and theme.
pub fn design_surface_in(fonts: &Fonts, theme: &Theme, content: impl Into<View>) -> DesignSurface {
    DesignSurface {
        content: content.into(),
        key: None,
        props: SurfaceProps {
            fonts: fonts.clone(),
            style: SurfaceStyle::from_theme(theme),
            active: true,
            label: "Design surface".into(),
            zoom: 1.0,
            constraints: None,
            handle: SurfaceHandle::new(),
            selection: Vec::new(),
            hovered: None,
            highlighted: None,
            insertion: None,
            on_pointer: None,
            on_key: None,
            on_resize: None,
            drag_from: None,
        },
    }
}

/// Builder for a design surface. See [`design_surface`].
pub struct DesignSurface {
    content: View,
    key: Option<Key>,
    props: SurfaceProps,
}

impl DesignSurface {
    /// Identity among siblings.
    pub fn key(mut self, key: impl Into<Key>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Take the input of the content and draw the decorations (the default).
    /// Off, the content works as if there were no surface, which makes a
    /// preview; zoom and [`SurfaceHandle`] go on working.
    pub fn active(mut self, active: bool) -> Self {
        self.props.active = active;
        self
    }

    /// The name for screen readers; "Design surface" when not given.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.props.label = label.into();
        self
    }

    /// Tell `handle` where everything is after each frame.
    pub fn handle(mut self, handle: &SurfaceHandle) -> Self {
        self.props.handle = handle.clone();
        self
    }

    /// Show the content larger (above 1) or smaller, from a tenth to eight
    /// times its size.
    pub fn zoom(mut self, zoom: f32) -> Self {
        self.props.zoom = if zoom.is_finite() {
            zoom.clamp(0.1, 8.0)
        } else {
            1.0
        };
        self
    }

    /// Lay the content out for this much room instead of the room there is,
    /// before zoom: `BoxConstraints::tight(size)` for one screen size, or a
    /// fixed width with an open height for a page that may grow.
    pub fn content_constraints(mut self, constraints: BoxConstraints) -> Self {
        self.props.constraints = Some(constraints);
        self
    }

    /// Outline these views as selected.
    pub fn selection(mut self, selection: impl IntoIterator<Item = Selected>) -> Self {
        self.props.selection = selection.into_iter().collect();
        self
    }

    /// Outline this view as being under the pointer. The surface does not do it
    /// by itself, because only the application knows which of the views in
    /// [`SurfacePointer::hits`] a click would take.
    pub fn hovered(mut self, tag: Option<ViewTag>) -> Self {
        self.props.hovered = tag;
        self
    }

    /// Highlight this container, for example the one a drop would go into.
    pub fn highlighted(mut self, tag: Option<ViewTag>) -> Self {
        self.props.highlighted = tag;
        self
    }

    /// Draw a line where something new would go.
    pub fn insertion(mut self, at: Option<Insertion>) -> Self {
        self.props.insertion = at;
        self
    }

    /// Called for everything the pointer does on the active surface, except on a
    /// resize handle or during a drag.
    pub fn on_pointer(mut self, f: impl Fn(&SurfacePointer) + 'static) -> Self {
        self.props.on_pointer = Some(Rc::new(f));
        self
    }

    /// Called for every key pressed while the active surface has focus. Return
    /// true for the ones taken; the rest goes on, so Tab still leaves and
    /// shortcuts still work.
    pub fn on_key(mut self, f: impl Fn(&KeyEvent) -> bool + 'static) -> Self {
        self.props.on_key = Some(Rc::new(f));
        self
    }

    /// Called while a resize handle is dragged. Without it there is nothing to
    /// take hold of, although the handles are drawn.
    pub fn on_resize(mut self, f: impl Fn(&SurfaceResize) + 'static) -> Self {
        self.props.on_resize = Some(Rc::new(f));
        self
    }

    /// Let views be dragged off the surface. Called once per press, with the
    /// report of that press, when the pointer has moved far enough; what it
    /// returns goes to the drop targets sharing `state`, which can be the one
    /// around this very surface. `None` leaves the press an ordinary one.
    pub fn drag_from(
        mut self,
        state: &DragState,
        f: impl Fn(&SurfacePointer) -> Option<DragItem> + 'static,
    ) -> Self {
        self.props.drag_from = Some((state.clone(), Rc::new(f)));
        self
    }
}

impl From<DesignSurface> for View {
    fn from(s: DesignSurface) -> View {
        let mut b = Builder::new(s.props).child(s.content);
        if let Some(key) = s.key {
            b = b.key(key);
        }
        b.into()
    }
}
