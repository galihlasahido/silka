//! `component()` — the one place where a signals scope meets a render node.
//!
//! A component is a pair: a **scope** in [`crate::signals`] (owner of its
//! `use_signal` state and its subscriptions) and **one anchor node** in
//! [`crate::tree`] (where its build result is diffed). The anchor node is
//! transparent — it merely forwards constraints to its single child — so adding
//! a component does not change layout results at all.
//!
//! Why the anchor has to exist: `drain_dirty()` hands back a `ScopeId`, and a
//! per-component rebuild needs to know **under which node** its new view is
//! diffed. Without that node the only option left is diffing the whole tree
//! from the root on every signal change — precisely what §2.5 set out to avoid.

use std::rc::Rc;

use silka_paint::{Point, Size};
use silka_theme::Theme;

use crate::access::{AccessNode, AccessRole};
use crate::scheduler::Dirty;
use crate::signals::{current_scope, scope as enter_scope, Key, Runtime, ScopeId};
use crate::tree::{BoxConstraints, LayoutCtx, RenderNode};
use crate::view::{pinned_theme, with_theme, View, ViewNode};

use super::host::{current_host, BuildCtx, ComponentBuilder, HostShared};

// ---------------------------------------------------------------------------
// Render node
// ---------------------------------------------------------------------------

/// A component's anchor node: transparent to layout, a marker for rebuilds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentBox {
    /// The signals scope that builds this node's contents.
    pub scope: ScopeId,
}

impl RenderNode for ComponentBox {
    fn type_name(&self) -> &'static str {
        "Component"
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, constraints: BoxConstraints) -> Size {
        if ctx.child_count() == 0 {
            return constraints.smallest();
        }
        let child = ctx.child(0);
        // `layout_child_measured`, not `layout_child`: this node is
        // transparent, so the tightness of the constraints passing through here
        // is **not** its own. If it made its child a relayout boundary, changes
        // inside the component would never reach the flex/grid container above
        // it (see `LayoutCtx::layout_child_measured`).
        let size = ctx.layout_child_measured(child, constraints);
        ctx.place_child(child, Point::ZERO);
        size
    }

    /// Purely structural: assistive technology filters it out and its child
    /// takes its place (§3.8). Component boundaries are a framework concern,
    /// not something a screen reader should announce.
    fn access(&self, node: &mut AccessNode) {
        node.role = AccessRole::Container;
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// Props for a component's anchor node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentProps {
    scope: ScopeId,
}

impl ComponentProps {
    /// The scope these props anchor.
    pub fn scope(&self) -> ScopeId {
        self.scope
    }
}

impl ViewNode for ComponentProps {
    fn build(&self) -> Box<dyn RenderNode> {
        Box::new(ComponentBox { scope: self.scope })
    }

    fn update(&self, node: &mut dyn RenderNode) -> Dirty {
        let n = node
            .downcast_mut::<ComponentBox>()
            .expect("same view type means same render node type");
        if n.scope == self.scope {
            return Dirty::NONE;
        }
        // The same key with a different scope means the old scope died and a
        // new tenant took its place — the contents must be treated as entirely
        // new.
        n.scope = self.scope;
        Dirty::LAYOUT | Dirty::PAINT
    }
}

/// Build one `key`-identified component and turn the result into a [`View`].
///
/// This is the Dart-style shape for "a piece of UI that owns its state and
/// rebuilds on its own" (§2.5):
///
/// ```
/// use silka_core::app::{app, component};
/// use silka_core::signals::use_signal;
/// use silka_core::view::{column, fixed};
///
/// let mut ui = app(|_cx| {
///     column([
///         component("left", |_| fixed(40.0, 20.0).into()),
///         component("right", |_| {
///             let n = use_signal(|| 1i32);
///             fixed(40.0, 20.0 * n.get() as f32).into()
///         }),
///     ])
///     .into()
/// })
/// .sized(200.0, 200.0);
/// ui.frame();
/// ```
///
/// Three things happen at once, and all three are required:
///
/// 1. **Enter the scope** ([`crate::signals::scope`]) — the same `key` on the
///    next build = the same scope = the same state, even if its position moved.
/// 2. **Build the body right now.** This is what honors the
///    [`crate::signals::Runtime::drain_dirty`] contract: rebuilding a scope
///    **re-enters every retained child**, which keeps pruning descendants from
///    the dirty list sound.
/// 3. **Store the closure** in the host registry, so the next frame can rebuild
///    **only** this component.
///
/// Panics when called outside the build of a [`crate::app::AppRuntime`].
pub fn component<F>(key: impl Into<Key>, body: F) -> View
where
    F: Fn(&BuildCtx) -> View + 'static,
{
    let host = current_host().expect(
        "component() may only be called while a component is being built (inside AppRuntime::frame)",
    );
    build(&host, key.into(), body).1
}

/// [`component`] that is built again only when it has to be: when `inputs` are
/// others than last time, or a signal changed that it or something in it reads.
///
/// An ordinary component is also built whenever the one around it is, which is
/// what keeps values passed into its closure up to date. For a large part of a
/// window that hangs on few values this is a waste; name those values here.
///
/// **Everything the closure takes from outside has to be in `inputs`**, except
/// signals and what never changes. The rest would go on showing what it was
/// when the component was last built.
///
/// ```
/// use silka_core::app::{app, component_with};
/// use silka_core::signals::use_signal;
/// use silka_core::view::{column, fixed, View};
///
/// let mut ui = app(|_cx| {
///     let scrolled = use_signal(|| 0.0);
///     let page = 7;
///     let content = component_with("page", page, move |_cx| {
///         // Built once per page, however often `scrolled` changes.
///         fixed(40.0, 20.0 * page as f32).into()
///     });
///     column([View::from(fixed(40.0, scrolled.get())), content]).into()
/// });
/// ui.frame();
/// ```
pub fn component_with<I, F>(key: impl Into<Key>, inputs: I, body: F) -> View
where
    I: PartialEq + 'static,
    F: Fn(&BuildCtx) -> View + 'static,
{
    let host = current_host().expect(
        "component_with() may only be called while a component is being built (inside AppRuntime::frame)",
    );
    let key: Key = key.into();
    let theme = pinned_theme();
    let runtime = Runtime::current().expect("a component is being built");
    let around = current_scope().expect("a component is being built");
    let known = runtime.known_child(around, &key).filter(|scope| {
        host.with_inputs(*scope, |old: &(I, Option<Theme>)| {
            old.0 == inputs && old.1 == theme
        })
    });
    if let Some(scope) = known.filter(|_| runtime.keep_child(around, &key)) {
        let same = crate::view::Builder::new(ComponentProps { scope }).key(key);
        return View::from(same).kept();
    }
    let (scope, view) = build(&host, key, body);
    host.remember_inputs(scope, (inputs, theme));
    view
}

fn build<F>(host: &Rc<HostShared>, key: Key, body: F) -> (ScopeId, View)
where
    F: Fn(&BuildCtx) -> View + 'static,
{
    // A part of the window with a theme of its own keeps it when only this
    // component is rebuilt, far from the `with_theme` around it.
    let builder: ComponentBuilder = match pinned_theme() {
        Some(theme) => Rc::new(move |cx| with_theme(theme, || body(cx))),
        None => Rc::new(body),
    };

    let cx = BuildCtx::new(host.clone());
    let for_scope = builder.clone();
    let (scope, content) = enter_scope(key.clone(), move || {
        let id = current_scope().expect("scope() has just entered the child scope");
        (id, for_scope(&cx))
    });

    host.register(scope, builder);

    let view = crate::view::Builder::new(ComponentProps { scope })
        .key(key)
        .child(content);
    (scope, view.into())
}
