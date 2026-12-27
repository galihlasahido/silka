//! The signals runtime engine: scope arena, signal arena, dependency tracking,
//! dirty marking, and batching.
//!
//! This module is an **implementation detail**. All a widget author ever sees
//! is [`super::use_signal`], [`super::scope`], and [`super::Signal`].
//!
//! Two arenas, both using generational IDs (`index` + `generation`) exactly
//! like the render tree and AccessKit (REKOMENDASI §2): a dead ID is never
//! confused with the new occupant of the same slot.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::{Rc, Weak};

use super::Key;
use crate::scheduler::Dirty;

/// The dirty reason sent to the scheduler when a signal changes.
///
/// A signal change means a component is rebuilt → view diff → sizes may change
/// and the visuals certainly do. Hence both flags, not just `PAINT`.
pub const SIGNAL_DIRTY: Dirty = Dirty::LAYOUT.union(Dirty::PAINT);

// ---------------------------------------------------------------------------
// Thread-local: runtime registry + build stack
// ---------------------------------------------------------------------------

thread_local! {
    static TLS: RefCell<Tls> = RefCell::new(Tls::default());
}

#[derive(Default)]
struct Tls {
    /// Runtimes alive on this thread. Held as `Weak` so a runtime really dies
    /// when its last handle is dropped (no leaks).
    runtimes: Vec<(RuntimeId, Weak<RuntimeInner>)>,
    /// The stack of scopes currently building. `None` marks an
    /// [`super::untracked`] barrier: reads above it subscribe to nothing.
    building: Vec<Option<(RuntimeId, ScopeId)>>,
    next_runtime: u32,
}

fn alloc_runtime_id() -> RuntimeId {
    TLS.with(|t| {
        let mut t = t.borrow_mut();
        let id = RuntimeId(t.next_runtime);
        t.next_runtime += 1;
        id
    })
}

/// The scope currently being built on this thread, if any.
pub(crate) fn current_build() -> Option<(RuntimeId, ScopeId)> {
    TLS.with(|t| t.borrow().building.last().copied().flatten())
}

fn runtime_by_id(id: RuntimeId) -> Option<Runtime> {
    let inner = TLS.with(|t| {
        t.borrow()
            .runtimes
            .iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, w)| w.upgrade())
    })?;
    Some(Runtime { inner })
}

/// False when the signal or its whole runtime is gone.
pub(crate) fn signal_is_alive(id: SignalId) -> bool {
    runtime_by_id(id.rt).is_some_and(|rt| rt.is_signal_alive(id))
}

/// The runtime that owns `id`; panics if that runtime is already dead.
pub(crate) fn runtime_of(id: SignalId) -> Runtime {
    runtime_by_id(id.rt).unwrap_or_else(|| {
        panic!("signal {id:?} used after its runtime died (or from another thread)")
    })
}

/// Build-stack guard — keeps the stack correct even if the body panics.
struct BuildGuard;

impl BuildGuard {
    fn push(entry: Option<(RuntimeId, ScopeId)>) -> Self {
        TLS.with(|t| t.borrow_mut().building.push(entry));
        BuildGuard
    }
}

impl Drop for BuildGuard {
    fn drop(&mut self) {
        let _ = TLS.try_with(|t| {
            t.borrow_mut().building.pop();
        });
    }
}

/// Run `f` without subscribing to anything (the untracked barrier).
pub(crate) fn run_untracked<R>(f: impl FnOnce() -> R) -> R {
    let _g = BuildGuard::push(None);
    f()
}

// ---------------------------------------------------------------------------
// IDs
// ---------------------------------------------------------------------------

/// The identity of one runtime within its thread.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RuntimeId(u32);

/// The identity of one component scope in the runtime arena.
///
/// Generational: once a scope dies, its old ID never matches a new scope that
/// takes over the same slot. That is what makes a stale id safe to hold — it
/// resolves to nothing rather than to whoever moved into the free slot.
///
/// ```
/// use silka_core::signals::{scope, Key, Runtime};
///
/// let rt = Runtime::new();
/// let root = rt.root();
///
/// // A scope is created by building a keyed child.
/// rt.build_root(|| scope(Key::from("panel"), || {}));
/// let child = rt.children(root)[0];
/// assert_ne!(child, root);
///
/// // The key disappears, so the scope and everything it owned is dropped…
/// rt.build_root(|| {});
/// assert!(rt.children(root).is_empty());
///
/// // …and the old id can still be held safely: it names a generation that is
/// // gone, so it can never be confused with a later occupant of the slot.
/// rt.build_root(|| scope(Key::from("other"), || {}));
/// let reused = rt.children(root)[0];
/// assert_eq!(reused.index(), child.index());
/// assert_ne!(reused.generation(), child.generation());
/// assert_ne!(reused, child);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId {
    rt: RuntimeId,
    index: u32,
    generation: u32,
}

impl ScopeId {
    /// The arena slot number (stable only while the scope is alive).
    pub fn index(self) -> u32 {
        self.index
    }

    /// The slot generation — what tells the old occupant from the new one.
    pub fn generation(self) -> u32 {
        self.generation
    }
}

impl fmt::Debug for ScopeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Scope(#{}v{})", self.index, self.generation)
    }
}

/// The identity of one signal in the runtime arena (generational, like
/// [`ScopeId`]).
///
/// A [`Signal`](crate::signals::Signal) is a typed handle around one of these,
/// which is why signals are `Copy` and can be moved into as many callbacks as
/// a view needs without any lifetime plumbing.
///
/// ```
/// use silka_core::signals::Runtime;
///
/// let rt = Runtime::new();
/// let count = rt.signal(0i32);
///
/// // The handle is a plain id, so copying it costs nothing and every copy
/// // refers to the same cell.
/// let alias = count;
/// alias.set(7);
/// assert_eq!(count.get(), 7);
/// assert_eq!(count.id(), alias.id());
///
/// // Two signals are two distinct slots, even at the same value.
/// let other = rt.signal(7i32);
/// assert_ne!(count.id(), other.id());
///
/// // A signal created straight off the runtime belongs to no scope, so
/// // nothing can drop it out from under a callback that captured it.
/// assert_eq!(rt.signal_owner(count.id()), None);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SignalId {
    rt: RuntimeId,
    index: u32,
    generation: u32,
}

impl SignalId {
    /// The arena slot number.
    pub fn index(self) -> u32 {
        self.index
    }

    /// The slot generation.
    pub fn generation(self) -> u32 {
        self.generation
    }
}

impl fmt::Debug for SignalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signal(#{}v{})", self.index, self.generation)
    }
}

// ---------------------------------------------------------------------------
// Arena slots
// ---------------------------------------------------------------------------

struct Hook {
    signal: SignalId,
    type_id: TypeId,
}

struct ScopeSlot {
    generation: u32,
    alive: bool,
    parent: Option<ScopeId>,
    depth: u32,
    key: Key,
    /// Children in the order the last build visited them.
    children: Vec<ScopeId>,
    /// State owned by this scope (`use_signal`), addressed by call order.
    hooks: Vec<Hook>,
    hook_cursor: usize,
    /// Signals read during the last build — this is the dependency tracking.
    deps: Vec<SignalId>,
    dirty: bool,
    /// Dirty as well, but left to the rebuild of a scope around it; nothing in
    /// between may be taken for up to date.
    waiting: bool,
    building: bool,
    /// Children from the previous build not yet matched (key reconciliation).
    old_children: HashMap<Key, ScopeId>,
    /// Children already visited by the build in progress.
    new_children: Vec<ScopeId>,
    /// Keys already used in this build — the duplicate-key detector.
    seen_keys: HashSet<Key>,
}

impl ScopeSlot {
    fn new(parent: Option<ScopeId>, depth: u32, key: Key) -> Self {
        Self {
            generation: 0,
            alive: true,
            parent,
            depth,
            key,
            children: Vec::new(),
            hooks: Vec::new(),
            hook_cursor: 0,
            deps: Vec::new(),
            dirty: false,
            waiting: false,
            building: false,
            old_children: HashMap::new(),
            new_children: Vec::new(),
            seen_keys: HashSet::new(),
        }
    }
}

struct SignalSlot {
    generation: u32,
    alive: bool,
    /// `None` while the value is borrowed out (see [`ValueGuard`]).
    value: Option<Box<dyn Any>>,
    /// Scopes that read this signal during their last build.
    subscribers: Vec<ScopeId>,
    /// The owning scope if it came from `use_signal`; `None` if runtime-owned.
    owner: Option<ScopeId>,
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct State {
    scopes: Vec<ScopeSlot>,
    free_scopes: Vec<u32>,
    live_scopes: usize,
    signals: Vec<SignalSlot>,
    free_signals: Vec<u32>,
    live_signals: usize,
    dirty: Vec<ScopeId>,
    batch_depth: u32,
    wake_pending: bool,
}

impl State {
    fn scope(&self, id: ScopeId) -> Option<&ScopeSlot> {
        self.scopes
            .get(id.index as usize)
            .filter(|s| s.alive && s.generation == id.generation)
    }

    fn scope_mut(&mut self, id: ScopeId) -> Option<&mut ScopeSlot> {
        self.scopes
            .get_mut(id.index as usize)
            .filter(|s| s.alive && s.generation == id.generation)
    }

    fn signal(&self, id: SignalId) -> Option<&SignalSlot> {
        self.signals
            .get(id.index as usize)
            .filter(|s| s.alive && s.generation == id.generation)
    }

    fn signal_mut(&mut self, id: SignalId) -> Option<&mut SignalSlot> {
        self.signals
            .get_mut(id.index as usize)
            .filter(|s| s.alive && s.generation == id.generation)
    }

    fn alloc_scope(
        &mut self,
        rt: RuntimeId,
        parent: Option<ScopeId>,
        depth: u32,
        key: Key,
    ) -> ScopeId {
        self.live_scopes += 1;
        if let Some(index) = self.free_scopes.pop() {
            let slot = &mut self.scopes[index as usize];
            slot.alive = true;
            slot.parent = parent;
            slot.depth = depth;
            slot.key = key;
            slot.dirty = false;
            slot.waiting = false;
            slot.building = false;
            slot.hook_cursor = 0;
            return ScopeId {
                rt,
                index,
                generation: slot.generation,
            };
        }
        let index = self.scopes.len() as u32;
        self.scopes.push(ScopeSlot::new(parent, depth, key));
        ScopeId {
            rt,
            index,
            generation: 0,
        }
    }

    fn alloc_signal(
        &mut self,
        rt: RuntimeId,
        value: Box<dyn Any>,
        owner: Option<ScopeId>,
    ) -> SignalId {
        self.live_signals += 1;
        if let Some(index) = self.free_signals.pop() {
            let slot = &mut self.signals[index as usize];
            slot.alive = true;
            slot.value = Some(value);
            slot.owner = owner;
            slot.subscribers.clear();
            return SignalId {
                rt,
                index,
                generation: slot.generation,
            };
        }
        let index = self.signals.len() as u32;
        self.signals.push(SignalSlot {
            generation: 0,
            alive: true,
            value: Some(value),
            subscribers: Vec::new(),
            owner,
        });
        SignalId {
            rt,
            index,
            generation: 0,
        }
    }

    /// Free one signal and drop every subscription to it.
    fn free_signal(&mut self, id: SignalId) {
        let Some(slot) = self.signal_mut(id) else {
            return;
        };
        let subs = std::mem::take(&mut slot.subscribers);
        slot.value = None;
        slot.alive = false;
        slot.owner = None;
        slot.generation = slot.generation.wrapping_add(1);
        self.live_signals -= 1;
        self.free_signals.push(id.index);
        for s in subs {
            if let Some(scope) = self.scope_mut(s) {
                scope.deps.retain(|d| *d != id);
            }
        }
    }

    /// Free one scope along with its whole subtree, hooks, and subscriptions.
    fn free_scope(&mut self, id: ScopeId) {
        let Some(slot) = self.scope_mut(id) else {
            return;
        };
        let children = std::mem::take(&mut slot.children);
        let leftovers: Vec<ScopeId> = slot.old_children.drain().map(|(_, v)| v).collect();
        let pending = std::mem::take(&mut slot.new_children);
        let hooks = std::mem::take(&mut slot.hooks);
        let deps = std::mem::take(&mut slot.deps);
        slot.seen_keys.clear();
        slot.alive = false;
        slot.dirty = false;
        slot.building = false;
        slot.hook_cursor = 0;
        slot.parent = None;
        slot.generation = slot.generation.wrapping_add(1);
        self.live_scopes -= 1;
        self.free_scopes.push(id.index);

        for d in deps {
            if let Some(sig) = self.signal_mut(d) {
                sig.subscribers.retain(|s| *s != id);
            }
        }
        for h in hooks {
            self.free_signal(h.signal);
        }
        for c in children.into_iter().chain(leftovers).chain(pending) {
            self.free_scope(c);
        }
    }
}

// ---------------------------------------------------------------------------
// RuntimeInner
// ---------------------------------------------------------------------------

/// The platform's "something is dirty" notifier ([`Runtime::on_wake`]).
type Waker = Rc<dyn Fn(Dirty)>;

struct RuntimeInner {
    id: RuntimeId,
    root: ScopeId,
    state: RefCell<State>,
    wake: RefCell<Option<Waker>>,
}

impl Drop for RuntimeInner {
    fn drop(&mut self) {
        let id = self.id;
        let _ = TLS.try_with(|t| {
            t.borrow_mut().runtimes.retain(|(i, _)| *i != id);
        });
    }
}

/// A signal value borrowed out of the arena; returned when the guard drops.
///
/// The trick releases the arena's `RefCell` before the user closure runs, so
/// reading another signal inside `with(...)` does not trip the runtime borrow
/// checker. **Recursive access to the same signal** stays forbidden and is
/// reported with a clear message rather than `already borrowed`.
struct ValueGuard<'a> {
    inner: &'a RuntimeInner,
    id: SignalId,
    value: Option<Box<dyn Any>>,
}

impl Drop for ValueGuard<'_> {
    fn drop(&mut self) {
        if let Some(v) = self.value.take() {
            let mut st = self.inner.state.borrow_mut();
            if let Some(slot) = st.signal_mut(self.id) {
                slot.value = Some(v);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// The signals runtime: owner of all component state.
///
/// One runtime per window/application. The handle is cheap to clone (an `Rc`
/// inside) and is **not** `Send`: signals are a UI-thread affair.
///
/// A runtime registers itself with the thread when created and deregisters when
/// its last handle drops. That is what lets [`super::Signal`] be `Copy` without
/// carrying any pointer — exactly the Dioxus pattern.
///
/// ```
/// use silka_core::scheduler::Dirty;
/// use silka_core::signals::Runtime;
///
/// let rt = Runtime::new();
/// let count = rt.signal(0i32);
///
/// // Signals are `Copy` and carry no pointer, so they go into as many `move`
/// // closures as an application needs.
/// let increment = move || count.set(count.get() + 1);
/// increment();
/// assert_eq!(count.get(), 1);
///
/// // The whole wiring into "render only when dirty" is this one line: a
/// // signal nobody read never wakes the GPU.
/// rt.on_wake(|_reason: Dirty| { /* scheduler.request(reason) */ });
/// ```
#[derive(Clone)]
pub struct Runtime {
    inner: Rc<RuntimeInner>,
}

impl Runtime {
    /// A new runtime along with its root scope.
    pub fn new() -> Self {
        let id = alloc_runtime_id();
        let mut state = State {
            scopes: Vec::new(),
            free_scopes: Vec::new(),
            live_scopes: 0,
            signals: Vec::new(),
            free_signals: Vec::new(),
            live_signals: 0,
            dirty: Vec::new(),
            batch_depth: 0,
            wake_pending: false,
        };
        let root = state.alloc_scope(id, None, 0, Key::Root);
        let inner = Rc::new(RuntimeInner {
            id,
            root,
            state: RefCell::new(state),
            wake: RefCell::new(None),
        });
        TLS.with(|t| t.borrow_mut().runtimes.push((id, Rc::downgrade(&inner))));
        Self { inner }
    }

    /// The runtime whose scope is currently building on this thread, if any.
    pub fn current() -> Option<Runtime> {
        current_build().and_then(|(rt, _)| runtime_by_id(rt))
    }

    /// This runtime's identity.
    pub fn id(&self) -> RuntimeId {
        self.inner.id
    }

    /// The root scope.
    pub fn root(&self) -> ScopeId {
        self.inner.root
    }

    /// Install the "something is dirty" notifier.
    ///
    /// Called **once per flush** (once per batch, not once per write) with the
    /// reason [`SIGNAL_DIRTY`]. Wire it straight to
    /// [`crate::scheduler::FrameScheduler::request`].
    pub fn on_wake(&self, f: impl Fn(Dirty) + 'static) {
        *self.inner.wake.borrow_mut() = Some(Rc::new(f));
    }

    // -- building ----------------------------------------------------------

    /// Build (or rebuild) the root scope.
    pub fn build_root<R>(&self, body: impl FnOnce() -> R) -> R {
        self.run_scope(self.inner.root, body)
            .expect("the root scope is always alive")
    }

    /// Rebuild a single scope — this is the "per-component rebuild".
    ///
    /// `None` if the scope is already dead (e.g. removed from a list before it
    /// could be serviced).
    pub fn rebuild<R>(&self, id: ScopeId, body: impl FnOnce() -> R) -> Option<R> {
        self.run_scope(id, body)
    }

    pub(crate) fn run_scope<R>(&self, id: ScopeId, body: impl FnOnce() -> R) -> Option<R> {
        self.begin_build(id)?;
        let result = {
            let _g = BuildGuard::push(Some((self.inner.id, id)));
            body()
        };
        self.end_build(id);
        Some(result)
    }

    fn begin_build(&self, id: ScopeId) -> Option<()> {
        let mut st = self.inner.state.borrow_mut();
        let slot = st.scope_mut(id)?;
        assert!(
            !slot.building,
            "{id:?} is already being built — recursive build is not allowed"
        );
        slot.building = true;
        slot.dirty = false;
        slot.waiting = false;
        slot.hook_cursor = 0;
        let deps = std::mem::take(&mut slot.deps);
        let children = std::mem::take(&mut slot.children);
        slot.new_children.clear();
        slot.seen_keys.clear();

        // Old subscriptions are dropped: a component that stops reading a
        // signal must really stop being woken by it.
        for d in deps {
            if let Some(sig) = st.signal_mut(d) {
                sig.subscribers.retain(|s| *s != id);
            }
        }

        let mut old = HashMap::with_capacity(children.len());
        for c in children {
            if let Some(k) = st.scope(c).map(|s| s.key.clone()) {
                old.insert(k, c);
            }
        }
        if let Some(slot) = st.scope_mut(id) {
            slot.old_children = old;
        }
        Some(())
    }

    fn end_build(&self, id: ScopeId) {
        let mut st = self.inner.state.borrow_mut();
        let Some(slot) = st.scope_mut(id) else {
            return;
        };
        let cursor = slot.hook_cursor;
        let hooks = slot.hooks.len();
        slot.building = false;
        let leftovers: Vec<ScopeId> = slot.old_children.drain().map(|(_, v)| v).collect();
        slot.children = std::mem::take(&mut slot.new_children);
        slot.seen_keys.clear();
        for c in leftovers {
            st.free_scope(c);
        }
        drop(st);
        assert_eq!(
            cursor, hooks,
            "the number of use_signal calls changed between builds of {id:?} — hooks must not be called inside an if/loop"
        );
    }

    /// Match (or create) the child keyed `key` under the scope being built.
    pub(crate) fn reconcile_child(&self, parent: ScopeId, key: Key) -> ScopeId {
        let mut st = self.inner.state.borrow_mut();
        let slot = st
            .scope_mut(parent)
            .unwrap_or_else(|| panic!("{parent:?} is already dead"));
        assert!(
            slot.building,
            "scope(...) may only be called while a component is being built"
        );
        assert!(
            slot.seen_keys.insert(key.clone()),
            "duplicate key {key:?} under {parent:?} — child identity must be unique (REKOMENDASI §2.5)"
        );
        if let Some(existing) = slot.old_children.remove(&key) {
            slot.new_children.push(existing);
            return existing;
        }
        let depth = slot.depth + 1;
        let child = st.alloc_scope(self.inner.id, Some(parent), depth, key);
        if let Some(slot) = st.scope_mut(parent) {
            slot.new_children.push(child);
        }
        child
    }

    /// The child keyed `key` from the last build of `parent`, which is being
    /// built again.
    pub(crate) fn known_child(&self, parent: ScopeId, key: &Key) -> Option<ScopeId> {
        let st = self.inner.state.borrow();
        st.scope(parent)?.old_children.get(key).copied()
    }

    /// Keep the child keyed `key` without building it. Refused when it, or
    /// anything in it, has to be rebuilt.
    pub(crate) fn keep_child(&self, parent: ScopeId, key: &Key) -> bool {
        fn clean(st: &State, id: ScopeId) -> bool {
            st.scope(id)
                .is_some_and(|s| !s.dirty && !s.waiting && s.children.iter().all(|c| clean(st, *c)))
        }
        let Some(child) = self.known_child(parent, key) else {
            return false;
        };
        if !clean(&self.inner.state.borrow(), child) {
            return false;
        }
        self.reconcile_child(parent, key.clone());
        true
    }

    // -- hooks -------------------------------------------------------------

    /// The implementation behind [`super::use_signal`].
    pub(crate) fn use_signal_hook<T: 'static>(
        &self,
        scope: ScopeId,
        init: impl FnOnce() -> T,
    ) -> SignalId {
        let cursor = {
            let mut st = self.inner.state.borrow_mut();
            let slot = st
                .scope_mut(scope)
                .unwrap_or_else(|| panic!("{scope:?} is already dead"));
            assert!(
                slot.building,
                "use_signal may only be called while a component is being built"
            );
            let cursor = slot.hook_cursor;
            slot.hook_cursor += 1;
            if let Some(hook) = slot.hooks.get(cursor) {
                assert!(
                    hook.type_id == TypeId::of::<T>(),
                    "the order of use_signal calls changed between builds of {scope:?} (hook #{cursor})"
                );
                return hook.signal;
            }
            cursor
        };
        // `init` may read other signals or call into the runtime, so the arena
        // must not be borrowed while it runs.
        let value = init();
        let mut st = self.inner.state.borrow_mut();
        let id = st.alloc_signal(self.inner.id, Box::new(value), Some(scope));
        let slot = st
            .scope_mut(scope)
            .unwrap_or_else(|| panic!("{scope:?} is already dead"));
        assert_eq!(
            slot.hooks.len(),
            cursor,
            "the hook order is broken in {scope:?} (hook #{cursor})"
        );
        slot.hooks.push(Hook {
            signal: id,
            type_id: TypeId::of::<T>(),
        });
        id
    }

    /// A runtime-owned signal (not owned by a scope) — alive as long as the
    /// runtime is.
    ///
    /// Used for application-level state and for testing; component-local state
    /// uses [`super::use_signal`].
    pub fn signal<T: 'static>(&self, value: T) -> super::Signal<T> {
        let mut st = self.inner.state.borrow_mut();
        let id = st.alloc_signal(self.inner.id, Box::new(value), None);
        super::Signal::from_id(id)
    }

    // -- signal values -----------------------------------------------------

    fn take_value(&self, id: SignalId) -> ValueGuard<'_> {
        let mut st = self.inner.state.borrow_mut();
        let slot = st.signal_mut(id).unwrap_or_else(|| {
            panic!("{id:?} is already dead — the scope that owned it was dropped")
        });
        let value = slot
            .value
            .take()
            .unwrap_or_else(|| panic!("recursive access to {id:?}: its value is already borrowed"));
        drop(st);
        ValueGuard {
            inner: &self.inner,
            id,
            value: Some(value),
        }
    }

    pub(crate) fn with_value<T: 'static, R>(&self, id: SignalId, f: impl FnOnce(&T) -> R) -> R {
        let guard = self.take_value(id);
        let value = guard
            .value
            .as_ref()
            .expect("the value is held by the guard")
            .downcast_ref::<T>()
            .unwrap_or_else(|| panic!("type mismatch for {id:?}"));
        f(value)
    }

    pub(crate) fn update_value<T: 'static, R>(
        &self,
        id: SignalId,
        f: impl FnOnce(&mut T) -> R,
    ) -> R {
        let result = {
            let mut guard = self.take_value(id);
            let value = guard
                .value
                .as_mut()
                .expect("the value is held by the guard")
                .downcast_mut::<T>()
                .unwrap_or_else(|| panic!("type mismatch for {id:?}"));
            f(value)
        };
        self.notify(id);
        result
    }

    pub(crate) fn replace_value<T: 'static>(&self, id: SignalId, value: T) -> T {
        let old = {
            let mut guard = self.take_value(id);
            let slot = guard
                .value
                .as_mut()
                .expect("the value is held by the guard")
                .downcast_mut::<T>()
                .unwrap_or_else(|| panic!("type mismatch for {id:?}"));
            std::mem::replace(slot, value)
        };
        self.notify(id);
        old
    }

    /// Record that the scope currently building read `id`.
    pub(crate) fn track(&self, id: SignalId) {
        let Some((rt, scope)) = current_build() else {
            return;
        };
        if rt != self.inner.id {
            return;
        }
        let mut st = self.inner.state.borrow_mut();
        if st.signal(id).is_none() {
            return;
        }
        let new = match st.scope_mut(scope) {
            Some(slot) => {
                if slot.deps.contains(&id) {
                    false
                } else {
                    slot.deps.push(id);
                    true
                }
            }
            None => false,
        };
        if new {
            if let Some(sig) = st.signal_mut(id) {
                if !sig.subscribers.contains(&scope) {
                    sig.subscribers.push(scope);
                }
            }
        }
    }

    // -- dirty & batching ---------------------------------------------------

    /// Mark every reader of `id` dirty, then wake (once).
    pub(crate) fn notify(&self, id: SignalId) {
        let flush = {
            let mut st = self.inner.state.borrow_mut();
            let Some(sig) = st.signal(id) else {
                return;
            };
            let subs = sig.subscribers.clone();
            let mut marked = false;
            for s in subs {
                let needed = match st.scope_mut(s) {
                    Some(slot) if !slot.dirty => {
                        slot.dirty = true;
                        true
                    }
                    _ => false,
                };
                if needed {
                    st.dirty.push(s);
                    marked = true;
                }
            }
            if marked {
                st.wake_pending = true;
            }
            st.batch_depth == 0 && st.wake_pending
        };
        if flush {
            self.flush_wake();
        }
    }

    fn flush_wake(&self) {
        let fire = {
            let mut st = self.inner.state.borrow_mut();
            std::mem::replace(&mut st.wake_pending, false)
        };
        if !fire {
            return;
        }
        let wake = self.inner.wake.borrow().clone();
        if let Some(wake) = wake {
            wake(SIGNAL_DIRTY);
        }
    }

    /// Group many writes into **one** renderer wake-up.
    ///
    /// Signal values change immediately (there is no transaction); only the
    /// notification to the scheduler is deferred. Batches may nest — the flush
    /// happens when the outermost one finishes.
    pub fn batch<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Guard<'a>(&'a Runtime);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                let depth = {
                    let mut st = self.0.inner.state.borrow_mut();
                    st.batch_depth -= 1;
                    st.batch_depth
                };
                if depth == 0 {
                    self.0.flush_wake();
                }
            }
        }
        self.inner.state.borrow_mut().batch_depth += 1;
        let _g = Guard(self);
        f()
    }

    /// True while inside a [`Runtime::batch`].
    pub fn is_batching(&self) -> bool {
        self.inner.state.borrow().batch_depth > 0
    }

    /// Take the list of scopes that must be rebuilt.
    ///
    /// The result is already **sorted root-to-leaf** and **pruned**: descendants
    /// of a scope that is itself dirty are dropped, because rebuilding the
    /// ancestor already rebuilds its subtree (§2.5). All dirty marks are
    /// cleared — the caller must actually rebuild what it gets back.
    ///
    /// A consequence of the pruning contract: **rebuilding a scope must re-enter
    /// every child it keeps** (via [`super::scope`]), or keep it as it is after
    /// making sure that nothing in it is dirty ([`Runtime::keep_child`]).
    ///
    /// A pitfall worth knowing: writing a signal that is read by the scope
    /// currently building marks that scope dirty again, and the next frame keeps
    /// getting scheduled. That shows up plainly in the frame log as an animation
    /// that never settles — not as a silent hang.
    pub fn drain_dirty(&self) -> Vec<ScopeId> {
        let mut st = self.inner.state.borrow_mut();
        let mut candidate = std::mem::take(&mut st.dirty);
        candidate.retain(|id| match st.scope_mut(*id) {
            Some(slot) => {
                slot.dirty = false;
                true
            }
            None => false,
        });
        let set: HashSet<ScopeId> = candidate.iter().copied().collect();
        candidate.sort_by_key(|id| (st.scope(*id).map(|s| s.depth).unwrap_or(0), id.index));

        let mut leaving = Vec::with_capacity(candidate.len());
        'candidate: for id in candidate {
            let mut up = st.scope(id).and_then(|s| s.parent);
            while let Some(a) = up {
                if set.contains(&a) {
                    if let Some(slot) = st.scope_mut(id) {
                        slot.waiting = true;
                    }
                    continue 'candidate;
                }
                up = st.scope(a).and_then(|s| s.parent);
            }
            leaving.push(id);
        }
        leaving
    }

    // -- introspection (used by the view layer, devtools, and tests) --------

    /// True while the scope is alive.
    pub fn is_scope_alive(&self, id: ScopeId) -> bool {
        self.inner.state.borrow().scope(id).is_some()
    }

    /// True while the signal is alive.
    pub fn is_signal_alive(&self, id: SignalId) -> bool {
        self.inner.state.borrow().signal(id).is_some()
    }

    /// True when the scope is waiting to be rebuilt.
    pub fn is_dirty(&self, id: ScopeId) -> bool {
        self.inner.state.borrow().scope(id).is_some_and(|s| s.dirty)
    }

    /// How many scopes are waiting to be rebuilt (before pruning).
    pub fn dirty_len(&self) -> usize {
        self.inner.state.borrow().dirty.len()
    }

    /// A scope's children, in last-build order.
    pub fn children(&self, id: ScopeId) -> Vec<ScopeId> {
        self.inner
            .state
            .borrow()
            .scope(id)
            .map(|s| s.children.clone())
            .unwrap_or_default()
    }

    /// A scope's parent (`None` for the root or a dead scope).
    pub fn parent(&self, id: ScopeId) -> Option<ScopeId> {
        self.inner.state.borrow().scope(id).and_then(|s| s.parent)
    }

    /// A scope's depth; the root is 0.
    pub fn depth(&self, id: ScopeId) -> Option<u32> {
        self.inner.state.borrow().scope(id).map(|s| s.depth)
    }

    /// A scope's identity key.
    pub fn key(&self, id: ScopeId) -> Option<Key> {
        self.inner.state.borrow().scope(id).map(|s| s.key.clone())
    }

    /// The number of live scopes (including the root).
    pub fn live_scopes(&self) -> usize {
        self.inner.state.borrow().live_scopes
    }

    /// The number of live signals.
    pub fn live_signals(&self) -> usize {
        self.inner.state.borrow().live_signals
    }

    /// How many scopes are subscribed to a signal.
    pub fn subscriber_count(&self, id: SignalId) -> usize {
        self.inner
            .state
            .borrow()
            .signal(id)
            .map(|s| s.subscribers.len())
            .unwrap_or(0)
    }

    /// The scope that owns a signal; `None` when the signal is runtime-owned
    /// ([`Runtime::signal`]) or already dead.
    pub fn signal_owner(&self, id: SignalId) -> Option<ScopeId> {
        self.inner.state.borrow().signal(id).and_then(|s| s.owner)
    }

    /// How many signals a scope read during its last build.
    pub fn dependency_count(&self, id: ScopeId) -> usize {
        self.inner
            .state
            .borrow()
            .scope(id)
            .map(|s| s.deps.len())
            .unwrap_or(0)
    }

    /// How many `use_signal` hooks a scope owns.
    pub fn hook_count(&self, id: ScopeId) -> usize {
        self.inner
            .state
            .borrow()
            .scope(id)
            .map(|s| s.hooks.len())
            .unwrap_or(0)
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = self.inner.state.borrow();
        f.debug_struct("Runtime")
            .field("id", &self.inner.id)
            .field("scopes", &st.live_scopes)
            .field("signals", &st.live_signals)
            .field("dirty", &st.dirty.len())
            .finish()
    }
}
