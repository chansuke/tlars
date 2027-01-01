//! `TLCStateMut` (complete), the partially bound successor TLC builds with `bind`/`unbind`,
//! and `TLCStateFun` (ENABLED). Values are indexed by [`VarSlot`] in `vars[]` order, which
//! is SANY's reversed-Hashtable order (`SpecProcessor.java:473-482`).

use crate::value::Value;
use std::sync::{Arc, OnceLock};
use tlars_sany::Atom;
use tlars_sany::graph::DeclId;

/// Index into `vars[]`. Replaces TLC's `UniqueString.setLoc`/`getVarLoc`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct VarSlot(u16);

impl VarSlot {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// `vars[]`: the single source of variable order for fingerprint, symmetry compare and
/// printing. Built once from `ModuleNode::variable_decls` of the root module.
pub(crate) struct VarTable {
    pub(crate) decls: Box<[DeclId]>,
    pub(crate) names: Box<[Atom]>,
}

impl VarTable {
    /// `UniqueString.getVarLoc()`: the slot the name was given by `setLoc`. Keyed by name, as
    /// in TLC, so a variable an instantiated module declares under the same name shares it.
    pub(crate) fn slot_of(&self, name: Atom) -> Option<VarSlot> {
        self.names.iter().position(|n| *n == name).map(|i| VarSlot(i as u16))
    }

    pub(crate) fn slot(&self, index: usize) -> VarSlot {
        VarSlot(index as u16)
    }
}

/// `TLCState.INIT_LEVEL`: an initial state is at level 1, so that `TLCGet("level")` in the
/// first evaluation of the next-state relation is 1 (`TLCState.java:32-38`).
pub const INIT_LEVEL: u32 = 1;

/// A complete state. Cheap to clone; shared across workers.
#[derive(Clone)]
pub struct State {
    values: Arc<[Value]>,
    /// `TLCState.level`, as `setPredecessor` maintains it: one more than the predecessor's.
    /// `TLCGet("level")` is the only reader; no equality, fingerprint or printing sees it.
    level: u32,
    /// `TLCState.uid`, which `Worker.writeState` sets to the trace record the state was
    /// written at; `None` is `TLCState.INIT_UID`, "not in the trace yet". `TLCExt!Trace` is
    /// the only reader, and like `level` it takes no part in equality, fingerprints or
    /// printing.
    uid: Option<TraceUid>,
    /// `TLCStateMutExt.action` and `predecessor`, which only the simulator's states carry
    /// (`Tool.java:216-222`). `None` is TLC's plain `TLCStateMut`. Neither takes part in
    /// equality, fingerprints or printing.
    ext: Option<Arc<StateExt>>,
}

/// What a simulated state knows about how it was reached.
pub struct StateExt {
    /// `TLCState.getAction()`.
    pub action: StepAction,
    /// `TLCState.getPredecessor()`: `None` for an initial state.
    pub predecessor: Option<State>,
}

/// A behaviour can be long (`-depth -1` runs until a deadlock), so the chain of
/// predecessors is unlinked one state at a time rather than by recursive drops.
impl Drop for StateExt {
    fn drop(&mut self) {
        let mut next = self.predecessor.take();
        while let Some(mut state) = next {
            next = state.ext.take().and_then(|ext| Arc::try_unwrap(ext).ok()).and_then(|mut ext| ext.predecessor.take());
        }
    }
}

/// A next-state action, by its position in split order. It lives here, below the actions
/// themselves, because a simulated state records the action that produced it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ActionId(pub(crate) u32);

impl ActionId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// The `Action` a simulated state carries: an initial predicate (an index into the init
/// predicates, `Tool.getInitStateSpec()`) or a next-state action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StepAction {
    Init(usize),
    Next(ActionId),
}

/// The position of a state's record in the trace store, as `TLCState.uid` holds it. The
/// checker chooses the encoding; the evaluator only hands it back through
/// [`crate::effects::MainChecker::trace_fingerprints`].
pub type TraceUid = u64;

/// One record of the chain `ConcurrentTLCTrace.getTrace` walks: a state's fingerprint and
/// the trace record it was written at.
pub type TraceStep = (crate::fp64::Fp, TraceUid);

impl State {
    /// `TLCState.isInitial()`: `level == INIT_LEVEL`.
    pub fn is_initial(&self) -> bool {
        self.level == INIT_LEVEL
    }
    /// Java's `==` on two `TLCState`s: whether both are clones of the same state, rather than
    /// two states with equal values.
    pub(crate) fn is_same_object(&self, other: &State) -> bool {
        Arc::ptr_eq(&self.values, &other.values)
    }
    pub fn uid(&self) -> Option<TraceUid> {
        self.uid
    }
    /// `Worker.writeState`: the state is now in the trace at `uid`.
    pub fn set_uid(&mut self, uid: TraceUid) {
        self.uid = Some(uid);
    }
    pub fn get(&self, slot: VarSlot) -> &Value {
        &self.values[slot.index()]
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    /// `TLCState.getLevel()`.
    pub fn level(&self) -> u32 {
        self.level
    }
    /// The level `setPredecessor` gives a state whose predecessor changed:
    /// `SimulationWorker.getTrace` relinks a behaviour after it drops its stuttering steps,
    /// which numbers its states from one again.
    pub fn set_level(&mut self, level: u32) {
        self.level = level;
    }
    pub(crate) fn values(&self) -> &[Value] {
        &self.values
    }
    /// `setAction(action).setPredecessor(predecessor)` on a `TLCStateMutExt`.
    pub fn set_ext(&mut self, action: StepAction, predecessor: Option<State>) {
        self.ext = Some(Arc::new(StateExt { action, predecessor }));
    }
    pub fn ext(&self) -> Option<&StateExt> {
        self.ext.as_deref()
    }
    /// `new TLCStateMut(vals)`: the state a symmetry permutation produced, which
    /// `fingerPrint` evaluates the VIEW against (`TLCStateMut.java:265-268`). The private
    /// constructor leaves `level` at `INIT_LEVEL` (`TLCState.java:38`).
    pub(crate) fn of_values(values: Vec<Value>) -> State {
        State { values: values.into(), level: INIT_LEVEL, uid: None, ext: None }
    }
    pub(crate) fn snapshot(&self) -> Snapshot {
        Snapshot::Full(self.values.clone())
    }
}

/// The successor (or initial state) under construction. Generation binds a slot, recurses
/// into the continuation, then unbinds: exactly `TLCState.bind` / `unbind`.
///
/// `slots` changes only in `bind` and `unbind`, which also drop `copied`.
pub struct PartialState {
    slots: Box<[Option<Value>]>,
    /// The slots as the snapshots taken since the last change share them. Many thunks are
    /// cached between two changes, and most states built never have one.
    copied: OnceLock<Arc<[Option<Value>]>>,
    /// `TLCState.level`. `getNextStates` builds the successor as
    /// `TLCState.Empty.createEmpty().setPredecessor(state)`, so it is the parent's level plus
    /// one; the initial-state generator leaves it at `INIT_LEVEL`.
    level: u32,
}

impl PartialState {
    fn new(slots: Box<[Option<Value>]>, level: u32) -> Self {
        PartialState { slots, copied: OnceLock::new(), level }
    }
    pub(crate) fn empty(vars: usize) -> Self {
        PartialState::new(vec![None; vars].into_boxed_slice(), INIT_LEVEL)
    }
    /// `TLCState.Empty.createEmpty().setPredecessor(s0)` (`TLCState.java:144-153`).
    pub(crate) fn successor_of(vars: usize, s0: &State) -> Self {
        PartialState::new(vec![None; vars].into_boxed_slice(), s0.level.saturating_add(1))
    }
    pub(crate) fn bind(&mut self, slot: VarSlot, v: Value) {
        self.copied.take();
        self.slots[slot.index()] = Some(v);
    }
    pub(crate) fn unbind(&mut self, slot: VarSlot) {
        self.copied.take();
        self.slots[slot.index()] = None;
    }
    pub fn lookup(&self, slot: VarSlot) -> Option<&Value> {
        self.slots[slot.index()].as_ref()
    }
    pub fn all_assigned(&self) -> bool {
        self.slots.iter().all(Option::is_some)
    }
    /// `TLCStateMut.getUnassigned()`, in the order it prints them: sorted by variable name.
    pub(crate) fn unassigned(&self, vars: &VarTable, interner: &tlars_sany::Interner) -> Vec<String> {
        let mut names: Vec<String> =
            self.slots.iter().enumerate().filter(|(_, v)| v.is_none()).map(|(i, _)| interner.text(vars.names[i]).to_string()).collect();
        names.sort();
        names
    }
    /// `isGoodState` + copy: `None` if some variable is unassigned.
    pub(crate) fn freeze(&self) -> Option<State> {
        if !self.all_assigned() {
            return None;
        }
        Some(State {
            values: self.slots.iter().map(|v| v.clone().expect("all assigned")).collect(),
            level: self.level,
            uid: None,
            ext: None,
        })
    }
    pub(crate) fn snapshot(&self) -> Snapshot {
        let copied = self.copied.get_or_init(|| self.slots.iter().cloned().collect());
        Snapshot::Slots(copied.clone())
    }
    /// `TLCState.copy()`.
    pub fn copy(&self) -> PartialState {
        PartialState::new(self.slots.clone(), self.level)
    }
    pub(crate) fn from_values(values: &[Value]) -> PartialState {
        PartialState::new(values.iter().map(|v| Some(v.clone())).collect(), INIT_LEVEL)
    }
    /// A complete state as the partial form the equality search compares.
    pub fn from_state(s: &State) -> PartialState {
        PartialState::new(s.values().iter().map(|v| Some(v.clone())).collect(), s.level)
    }
    /// `copy()` for a caller outside this crate.
    pub fn copy_out(&self) -> PartialState {
        self.copy()
    }
}

/// `TLCStateFun`: persistent bindings for ENABLED (bind returns a new state).
///
/// Keyed by variable *name*, not by [`VarSlot`]: `TLCStateFun.bind` keeps the `SymbolNode`
/// `getVar` returned and `lookup` compares `var == cur.name.getName()`
/// (`TLCStateFun.java:47-59`). ENABLED's cutoff can reach a variable an instantiated module
/// declares, which has no slot in `vars[]` at all.
pub struct FunState {
    /// Cons list of `(name, value)`, newest first, as `TLCStateFun.bind` conses.
    cell: Option<Arc<FunCell>>,
}

pub(crate) struct FunCell {
    name: Atom,
    value: Value,
    next: Option<Arc<FunCell>>,
}

impl FunState {
    pub(crate) const EMPTY: FunState = FunState { cell: None };

    pub(crate) fn bind(&self, name: Atom, value: Value) -> FunState {
        FunState { cell: Some(Arc::new(FunCell { name, value, next: self.cell.clone() })) }
    }

    pub(crate) fn lookup(&self, name: Atom) -> Option<&Value> {
        self.cell.as_deref().and_then(|cell| cell.lookup(name))
    }
}

impl FunCell {
    fn lookup(&self, name: Atom) -> Option<&Value> {
        let mut cur = Some(self);
        while let Some(cell) = cur {
            if cell.name == name {
                return Some(&cell.value);
            }
            cur = cell.next.as_deref();
        }
        None
    }
}

/// What `eval` reads variables from. `Empty` is TLC's `TLCState.Empty`, `Null` its
/// `TLCState.Null` (a `null` reference): both hold no variable, but a `null` successor also
/// stops `LazyValue` from reusing a cached value.
#[derive(Clone, Copy)]
pub enum StateRef<'a> {
    Empty,
    Null,
    Full(&'a State),
    Partial(&'a PartialState),
    Fun(&'a FunState),
}

impl StateRef<'_> {
    /// `s.lookup(name)`: the value of a variable, or `None` where TLC's state returns `null`.
    /// A `TLCStateMut` indexes `values` by `name.getVarLoc()` and returns `null` for a name
    /// with no slot, while a `TLCStateFun` searches its cons list by name.
    pub(crate) fn get(&self, name: Atom, slot: Option<VarSlot>) -> Option<&Value> {
        match self {
            StateRef::Empty | StateRef::Null => None,
            StateRef::Full(s) => slot.map(|slot| s.get(slot)),
            StateRef::Partial(p) => slot.and_then(|slot| p.lookup(slot)),
            StateRef::Fun(f) => f.lookup(name),
        }
    }

    /// `s0.getLevel()`. `TLCState.Empty` and `TLCStateFun.Empty` are plain `TLCState`s whose
    /// level field still holds the value it starts at.
    pub(crate) fn level(&self) -> u32 {
        match self {
            StateRef::Full(s) => s.level(),
            StateRef::Partial(p) => p.level,
            StateRef::Empty | StateRef::Null | StateRef::Fun(_) => INIT_LEVEL,
        }
    }

    /// `s.copy()` as `LazyValue`'s cache keeps it; `None` for `Null`.
    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        match self {
            StateRef::Null => None,
            StateRef::Empty => Some(Snapshot::Empty),
            StateRef::Full(s) => Some(s.snapshot()),
            StateRef::Partial(p) => Some(p.snapshot()),
            // `TLCStateFun.copy()` returns `this` (`TLCStateFun.java:66-71`), so the cache
            // keeps the ENABLED state itself: both the bindings `isSubset` reads through
            // `vars[]` and the identity its fast path compares. ENABLED does cons cachable
            // thunks (`getLetContext`, `getOpContext(.., true)`), so this is reached. One
            // that binds nothing is a subset of every state, as `Empty` is.
            StateRef::Fun(f) => Some(f.cell.clone().map_or(Snapshot::Empty, Snapshot::Fun)),
        }
    }
}

/// Copy of the assigned part of a state, for `LazyValue` cache guards (`TLCState.isSubset`).
///
/// It shares the values of the state instead of copying each one, which `TLCStateMut.copy()`
/// would: a complete state never changes, nor do the bindings of a [`FunState`], and a
/// [`PartialState`] makes one copy for all the snapshots between two changes.
#[derive(Clone)]
pub(crate) enum Snapshot {
    /// `TLCState.Empty`.
    Empty,
    Slots(Arc<[Option<Value>]>),
    Full(Arc<[Value]>),
    Fun(Arc<FunCell>),
}

impl Snapshot {
    /// `TLCState.isSubset(s1, s2)` (`TLCState.java:259-291`), with `self` as `s2`: every
    /// variable `self` has a value for has the same value in `s1`. An equality that throws
    /// makes the answer unknown, which is not a cache hit, but two states that *are* the same
    /// object answer yes before any value is compared. `equals` is `Value.equals`, false when
    /// it throws.
    pub(crate) fn covers(&self, vars: &VarTable, s1: &StateRef<'_>, mut equals: impl FnMut(&Value, &Value) -> bool) -> bool {
        if self.is_copy_of(s1) {
            return true;
        }
        for (i, &name) in vars.names.iter().enumerate() {
            let Some(val2) = self.get(name, i) else { continue };
            // `Objects.equals(val1, val2)`, which answers yes for the same object without
            // calling `equals`. A cached state shares the values of every variable the step
            // left alone, so this is the common case.
            let equal = match s1.get(name, Some(VarSlot(i as u16))) {
                None => false,
                Some(val1) => val1.same_object(val2) || equals(val1, val2),
            };
            if !equal {
                return false;
            }
        }
        true
    }

    /// Whether `s1` still is the state `self` was copied from, or `self` is empty: `covers`
    /// without looking at a value. Sharing the very values of `s1` makes every slot the same
    /// object, which answers yes without an `equals`.
    pub(crate) fn is_copy_of(&self, s1: &StateRef<'_>) -> bool {
        match (self, s1) {
            (Snapshot::Empty, _) => true,
            (Snapshot::Full(cached), StateRef::Full(s)) => Arc::ptr_eq(cached, &s.values),
            (Snapshot::Slots(cached), StateRef::Partial(p)) => p.copied.get().is_some_and(|copied| Arc::ptr_eq(cached, copied)),
            (Snapshot::Fun(cached), StateRef::Fun(f)) => f.cell.as_ref().is_some_and(|cell| Arc::ptr_eq(cached, cell)),
            _ => false,
        }
    }

    /// The value of the variable `name`, which has slot `i`, as `isSubset` reads it out of
    /// the cached state.
    fn get(&self, name: Atom, i: usize) -> Option<&Value> {
        match self {
            Snapshot::Empty => None,
            Snapshot::Slots(v) => v[i].as_ref(),
            Snapshot::Full(v) => Some(&v[i]),
            Snapshot::Fun(cell) => cell.lookup(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FunState, PartialState, Snapshot, StateRef, VarSlot, VarTable};
    use crate::value::Value;

    fn slot(snap: &Snapshot, i: usize) -> Option<&Value> {
        let Snapshot::Slots(slots) = snap else { panic!("a partial state is copied as its slots") };
        slots[i].as_ref()
    }

    #[test]
    fn a_snapshot_keeps_the_slots_it_was_taken_with() {
        let mut p = PartialState::empty(2);
        p.bind(VarSlot(0), Value::Int(1));
        let snap = p.snapshot();
        assert!(snap.is_copy_of(&StateRef::Partial(&p)));

        p.bind(VarSlot(1), Value::Int(2));
        assert!(!snap.is_copy_of(&StateRef::Partial(&p)));
        assert!(matches!(slot(&snap, 0), Some(Value::Int(1))));
        assert!(slot(&snap, 1).is_none());

        p.unbind(VarSlot(0));
        assert!(matches!(slot(&snap, 0), Some(Value::Int(1))));
        assert!(p.lookup(VarSlot(0)).is_none());
        assert!(matches!(p.lookup(VarSlot(1)), Some(Value::Int(2))));
    }

    #[test]
    fn an_empty_snapshot_is_a_copy_of_every_state() {
        let empty = StateRef::Empty.snapshot().expect("only a null state has no copy");
        assert!(empty.is_copy_of(&StateRef::Null));
        assert!(empty.is_copy_of(&StateRef::Partial(&PartialState::empty(1))));
    }

    #[test]
    fn a_copy_of_an_enabled_state_covers_the_states_that_extend_it() {
        let interner = tlars_sany::Interner::new();
        let (x, y) = (interner.intern("x"), interner.intern("y"));
        let vars = VarTable { decls: Box::new([]), names: Box::new([x, y]) };
        let same_int = |a: &Value, b: &Value| matches!((a, b), (Value::Int(a), Value::Int(b)) if a == b);
        let only_x = FunState::EMPTY.bind(x, Value::Int(1));
        let snap = StateRef::Fun(&only_x).snapshot().expect("only a null state has no copy");
        assert!(snap.is_copy_of(&StateRef::Fun(&only_x)));

        let both = only_x.bind(y, Value::Int(2));
        assert!(!snap.is_copy_of(&StateRef::Fun(&both)));
        assert!(snap.covers(&vars, &StateRef::Fun(&both), same_int));

        let other_x = FunState::EMPTY.bind(x, Value::Int(3));
        assert!(!snap.covers(&vars, &StateRef::Fun(&other_x), same_int));
        assert!(!snap.covers(&vars, &StateRef::Fun(&FunState::EMPTY), same_int));

        let unbound = StateRef::Fun(&FunState::EMPTY).snapshot().expect("only a null state has no copy");
        assert!(unbound.is_copy_of(&StateRef::Fun(&both)));
    }
}
