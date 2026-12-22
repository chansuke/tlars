//! `tlc2.util.Context` (cons list of name → binding) and `LazyValue` (call-by-name thunk).
//!
//! `Ctx` is an `Arc` cons list because closures (`SetPredValue`, `FcnLambdaValue`,
//! `OpLambdaValue`) capture it and can travel to other workers inside a state.

use crate::error::EvalResult;
use crate::eval::{Ev, EvalControl};
use crate::state::StateRef;
use crate::value::Value;
use std::sync::Arc;
use tlars_java::sync::Mutex;
use tlars_sany::graph::{ExprId, OpDefId, ParamId, SymbolRef};

#[derive(Clone, Default)]
pub struct Ctx(Option<Arc<Cell>>);

struct Cell {
    name: CellName,
    binding: Binding,
    next: Ctx,
    /// Whether this cell or one after it is named by a definition. Few contexts bind one (a
    /// LET does), so a lookup of a definition in any other context skips the walk.
    binds_def: bool,
}

enum CellName {
    Sym(SymbolRef),
    /// `ToolGlobals.EXCEPT_AT`: the `@` of an EXCEPT component. TLC keys it on an `OpDefNode`
    /// it builds outside the semantic graph, so it has no `SymbolRef`.
    ExceptAt,
    /// `Context.branch`: ENABLED's cutoff marker (lookup with `cutoff` stops here).
    Branch,
}

/// A Java override: an index into `modules`' registry of native operators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NativeId(u16);

impl NativeId {
    pub(crate) const fn new(index: u16) -> NativeId {
        NativeId(index)
    }
    pub(crate) fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// What a context cell holds. Evaluation-only TLC values (`LazyValue`, `OpLambdaValue`,
/// `MethodValue`) live here and never inside a [`Value`], so a thunk cannot end up in a set
/// or a state.
#[derive(Clone)]
pub(crate) enum Binding {
    Value(Value),
    Thunk(Arc<Thunk>),
    /// Operator argument bound to a user definition (`OpArgNode`).
    OpDef(OpDefId),
    /// Operator argument bound to a Java override (`MethodValue`).
    Native(NativeId),
    /// Operator argument bound to a cfg `op(a, b) = v` constant (`OpRcdValue`).
    OpRcd(crate::value::OpRcd),
    #[expect(dead_code, reason = "LAMBDA operator arguments are not bound yet")]
    Lambda(Arc<OpLambda>),
    /// The `@` of an EXCEPT component.
    ExceptAt(Value),
}

impl Ctx {
    pub const EMPTY: Ctx = Ctx(None);

    pub(crate) fn cons(&self, name: SymbolRef, binding: Binding) -> Ctx {
        Ctx(Some(Arc::new(Cell {
            name: CellName::Sym(name),
            binding,
            next: self.clone(),
            binds_def: matches!(name, SymbolRef::OpDef(_)) || self.binds_def(),
        })))
    }
    /// Makes `slot` hold `base.cons(name, binding)`. A loop that binds a variable to each
    /// element in turn keeps the context in `slot`, and when nothing else holds the cell the
    /// last element made (no closure or thunk captured it), that cell is rebound in place
    /// instead of allocating another.
    pub(crate) fn recons(slot: &mut Ctx, base: &Ctx, name: SymbolRef, binding: Binding) {
        if let Some(cell) = slot.0.as_mut().and_then(Arc::get_mut)
            && matches!(cell.name, CellName::Sym(s) if s == name)
            && cell.next.ptr_eq(base)
        {
            cell.binding = binding;
            return;
        }
        *slot = base.cons(name, binding);
    }
    fn ptr_eq(&self, other: &Ctx) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
    fn binds_def(&self) -> bool {
        self.0.as_ref().is_some_and(|cell| cell.binds_def)
    }
    /// `c.cons(EXCEPT_AT, atVal)`; an inner EXCEPT shadows an outer one, as the chain does.
    pub(crate) fn cons_except_at(&self, value: Value) -> Ctx {
        let binding = Binding::ExceptAt(value);
        Ctx(Some(Arc::new(Cell { name: CellName::ExceptAt, binding, next: self.clone(), binds_def: self.binds_def() })))
    }
    /// `c.lookup(EXCEPT_AT)`.
    pub(crate) fn except_at(&self) -> Option<&Value> {
        let mut cur = self.0.as_deref();
        while let Some(cell) = cur {
            if let (CellName::ExceptAt, Binding::ExceptAt(v)) = (&cell.name, &cell.binding) {
                return Some(v);
            }
            cur = cell.next.0.as_deref();
        }
        None
    }
    /// `Context.branch(c)`: a nameless cell that `lookup(var, true)` stops at.
    pub(crate) fn branch(&self) -> Ctx {
        Ctx(Some(Arc::new(Cell {
            name: CellName::Branch,
            binding: Binding::Value(Value::Undef),
            next: self.clone(),
            binds_def: self.binds_def(),
        })))
    }
    /// `Context.isDeepEmpty()` (`Context.java:216-221`): the empty context, or the single
    /// `BaseBranch` cell. Java tests identity against `BaseBranch`, which is the one instance
    /// `Context.branch(Empty)` ever returns, so a branch cell directly over the empty context
    /// is exactly that instance. A branch over anything else is a fresh cell and not deeply
    /// empty, as is any cons.
    pub(crate) fn is_deep_empty(&self) -> bool {
        match &self.0 {
            None => true,
            Some(cell) => matches!(cell.name, CellName::Branch) && cell.next.0.is_none(),
        }
    }
    /// The cells innermost first, each with its name: `Some(None)` is the `@` of an
    /// EXCEPT, `None` a nameless branch cell.
    pub(crate) fn cells(&self) -> impl Iterator<Item = (Option<Option<SymbolRef>>, &Binding)> {
        let mut cur = self.0.as_deref();
        std::iter::from_fn(move || {
            let cell = cur?;
            cur = cell.next.0.as_deref();
            let name = match cell.name {
                CellName::Sym(s) => Some(Some(s)),
                CellName::ExceptAt => Some(None),
                CellName::Branch => None,
            };
            Some((name, &cell.binding))
        })
    }
    /// `Context.lookup(var)`: first cell whose name is `name`.
    pub(crate) fn lookup(&self, name: SymbolRef) -> Option<&Binding> {
        self.lookup_cutoff(name, false)
    }
    /// `Context.lookup(var, cutoff)`: with `cutoff`, the search stops at a branch cell.
    pub(crate) fn lookup_cutoff(&self, name: SymbolRef, cutoff: bool) -> Option<&Binding> {
        if matches!(name, SymbolRef::OpDef(_)) && !self.binds_def() {
            return None;
        }
        let mut cur = self.0.as_deref();
        while let Some(cell) = cur {
            match cell.name {
                CellName::Sym(s) if s == name => return Some(&cell.binding),
                CellName::Branch if cutoff => return None,
                _ => {}
            }
            cur = cell.next.0.as_deref();
        }
        None
    }
}

/// `LazyValue`: an expression + its context, evaluated on demand, cached under guards
/// (`LazyValue.java:164-204`). The cache may be *replaced*, so it is a `Mutex`, not a
/// `OnceLock`; racing workers each publish a whole entry, and an entry is only returned for
/// the states it was computed in.
pub(crate) struct Thunk {
    pub(crate) expr: ExprId,
    pub(crate) ctx: Ctx,
    pub(crate) cachable: bool,
    /// `LazyValue.cm`: `cm.get(expr)` of the model the thunk was made under, which its
    /// evaluation counts into.
    pub(crate) cm: crate::cost::CmId,
    cache: Mutex<Option<Arc<ThunkCache>>>,
    /// `getLevelBound(expr, ctx)`, which depends on nothing else, kept once computed. A
    /// chain of thunks that each name the one before (an argument `n + 1` passed down a
    /// recursion) is otherwise walked again at every depth.
    pub(crate) level_bound: std::sync::OnceLock<u8>,
}

struct ThunkCache {
    value: Value,
    /// `None` for the state TLC copied as `null` (`TLCState.Null`), which `isSubset` treats
    /// as the set of all states.
    s0: Option<crate::state::Snapshot>,
    s1: Option<crate::state::Snapshot>,
    control: EvalControl,
}

impl Thunk {
    /// `new LazyValue(expr, c, cachable, CostModel.DO_NOT_RECORD)`.
    pub(crate) fn new(expr: ExprId, ctx: Ctx, cachable: bool) -> Arc<Thunk> {
        Thunk::with_cm(expr, ctx, cachable, crate::cost::CmId::DO_NOT_RECORD)
    }
    /// `new LazyValue(expr, c, cachable, cm)`, where `cm` is already `cm.get(expr)`.
    pub(crate) fn with_cm(expr: ExprId, ctx: Ctx, cachable: bool, cm: crate::cost::CmId) -> Arc<Thunk> {
        Arc::new(Thunk { expr, ctx, cachable, cm, cache: Mutex::new(None), level_bound: std::sync::OnceLock::new() })
    }
    /// `getCachedValue` (`LazyValue.java:162-174`): hit only if s0 ⊆ cached s0, s1 ⊆ cached s1
    /// and the controls are semantically equivalent.
    pub(crate) fn cached(&self, ev: &mut Ev<'_>, s0: StateRef<'_>, s1: StateRef<'_>, control: EvalControl) -> Option<Value> {
        let cache = self.cache.lock().clone()?;
        if !control.semantically_equivalent(cache.control) {
            return None;
        }
        (covers(ev, &cache.s0, &s0) && covers(ev, &cache.s1, &s1)).then(|| cache.value.clone())
    }
    /// `LazyValue.val()`: the cached value, whichever states it was computed in.
    pub(crate) fn cached_value(&self) -> Option<Value> {
        self.cache.lock().as_ref().map(|c| c.value.clone())
    }
    /// `getValue`: cached, or evaluate in the captured context and publish.
    pub(crate) fn force(&self, ev: &mut Ev<'_>, s0: StateRef<'_>, s1: StateRef<'_>, control: EvalControl) -> EvalResult<Value> {
        if let Some(v) = self.cached(ev, s0, s1, control) {
            return Ok(v);
        }
        // `LazyValue.getValue`: `tool.eval(expr, con, s0, s1, control, getCostModel())`.
        let value = ev.with_cm(self.cm, |ev| ev.eval(self.expr, &self.ctx, s0, s1, control))?;
        if self.cachable {
            let (s0_copy, s1_copy) = { (s0.snapshot(ev.tool().vars()), s1.snapshot(ev.tool().vars())) };
            let entry = ThunkCache { value: value.clone(), s0: s0_copy, s1: s1_copy, control };
            *self.cache.lock() = Some(Arc::new(entry));
        }
        Ok(value)
    }
}

/// `TLCState.isSubset(s, cached)`: a cached `null` or `Empty` state covers every state.
fn covers(ev: &mut Ev<'_>, cached: &Option<crate::state::Snapshot>, s: &StateRef<'_>) -> bool {
    match cached {
        None => true,
        Some(snap) => snap.is_empty() || snap.covers(ev.tool().vars(), s, |a, b| matches!(a.tlc_equals(ev, b), Ok(true))),
    }
}

/// `OpLambdaValue`: `LAMBDA x, y : e` passed as an operator argument.
#[expect(dead_code, reason = "LAMBDA operator arguments are not bound yet")]
pub(crate) struct OpLambda {
    pub(crate) params: Box<[ParamId]>,
    pub(crate) body: ExprId,
    pub(crate) ctx: Ctx,
}

#[cfg(test)]
mod tests {
    use super::{Binding, Ctx};
    use crate::value::Value;
    use tlars_sany::graph::{OpDefId, ParamId, SymbolRef};

    #[test]
    fn a_definition_is_found_under_later_cells() {
        let def = SymbolRef::OpDef(OpDefId::from_index(3));
        let param = SymbolRef::Param(ParamId::from_index(0));
        let c = Ctx::EMPTY
            .cons(def, Binding::Value(Value::Int(1)))
            .branch()
            .cons_except_at(Value::Int(2))
            .cons(param, Binding::Value(Value::Int(3)));
        assert!(matches!(c.lookup(def), Some(Binding::Value(Value::Int(1)))));
        assert!(matches!(c.lookup(param), Some(Binding::Value(Value::Int(3)))));
        assert!(c.lookup(SymbolRef::OpDef(OpDefId::from_index(4))).is_none());
        assert!(c.lookup_cutoff(def, true).is_none());
        assert!(Ctx::EMPTY.cons(param, Binding::Value(Value::Int(3))).lookup(def).is_none());
    }

    #[test]
    fn a_rebound_cell_never_changes_a_context_someone_holds() {
        let x = SymbolRef::Param(ParamId::from_index(0));
        let y = SymbolRef::Param(ParamId::from_index(1));
        let base = Ctx::EMPTY.cons(y, Binding::Value(Value::Int(0)));
        let mut slot = Ctx::EMPTY;
        Ctx::recons(&mut slot, &base, x, Binding::Value(Value::Int(1)));
        let first = slot.0.as_ref().map(std::sync::Arc::as_ptr);
        // Nothing else holds the cell, so the next element reuses it.
        Ctx::recons(&mut slot, &base, x, Binding::Value(Value::Int(2)));
        assert_eq!(slot.0.as_ref().map(std::sync::Arc::as_ptr), first);
        assert!(matches!(slot.lookup(x), Some(Binding::Value(Value::Int(2)))));
        assert!(matches!(slot.lookup(y), Some(Binding::Value(Value::Int(0)))));
        // A closure that captured the context keeps seeing its element.
        let captured = slot.clone();
        Ctx::recons(&mut slot, &base, x, Binding::Value(Value::Int(3)));
        assert!(matches!(captured.lookup(x), Some(Binding::Value(Value::Int(2)))));
        assert!(matches!(slot.lookup(x), Some(Binding::Value(Value::Int(3)))));
        // Another base or another name gets a cell of its own.
        let other = Ctx::EMPTY.cons(y, Binding::Value(Value::Int(9)));
        Ctx::recons(&mut slot, &other, x, Binding::Value(Value::Int(4)));
        assert!(matches!(slot.lookup(y), Some(Binding::Value(Value::Int(9)))));
        Ctx::recons(&mut slot, &other, y, Binding::Value(Value::Int(5)));
        assert!(matches!(slot.lookup(y), Some(Binding::Value(Value::Int(5)))));
        assert!(slot.lookup(x).is_none());
    }
}
