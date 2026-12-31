//! `tlc2.value.impl`, mirrored: one [`Value`] variant per TLC value class.
//!
//! Why mirror the classes: the representation is observable. `1..3` prints as `1..3` and
//! `{1,2,3}` as `{1, 2, 3}`; `x' \in S` enumerates a lazy `SetCup` with duplicates; the
//! error text of `a = b` depends on the *receiver's* class.
//!
//! Invariants encoded in types:
//! - `Value` implements **no** `PartialEq`/`Eq`/`Ord`/`Hash`. TLC's equality and order are
//!   fallible (incomparable kinds are errors) and need the evaluator to force closures, so
//!   they are `tlc_equals`/`tlc_compare` (see `order`). Nobody can write `==` or key a std
//!   map by a value and get silently wrong semantics.
//! - Evaluation-only classes (LazyValue, OpLambda, Method, OpRcd) are `ctx::Binding`s.
//! - Payloads are immutable; the only interior mutability is write-once `OnceLock`
//!   caches (normalised order, converted lazy sets, function index), whose contents are a
//!   pure function of the payload. TLC's in-place `normalize()` becomes "once normalised,
//!   only the normalised form is read".
//! - No hash-consing: it would merge representations whose printed forms differ.

pub(crate) mod enumerate;
mod fingerprint;
mod function;
#[cfg(test)]
mod golden;
pub(crate) mod order;
pub(crate) mod print;
#[cfg(test)]
mod properties;
pub(crate) mod random;
mod sets;
pub(crate) mod stream;

pub(crate) use function::{Except, empty_rcd, warn};
pub(crate) use sets::{lazy_cap, lazy_cup, lazy_diff, set_of_fcns, set_of_rcds, set_of_tuples, subset};

use crate::ctx::Ctx;
use crate::error::{EvalError, EvalErrorData, EvalResult};
use crate::eval::{Ev, EvalControl};
use crate::state::StateRef;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use tlars_sany::Atom;
use tlars_sany::graph::{ExprId, ParamId, SymbolRef};

/// `Value.source` (`Value.java:120-135`): the expression that produced the value. Only
/// `CallStackTool.setSource` writes it, so in an ordinary run every value is unsourced and
/// a failing value method raises its exception unchanged. Held as the `ExprId`'s index so
/// the field costs four bytes and `Value` stays two words.
pub(crate) struct Source(AtomicU32);

const NO_SOURCE: u32 = u32::MAX;

impl Source {
    pub(crate) fn none() -> Source {
        Source(AtomicU32::new(NO_SOURCE))
    }
    fn get(&self) -> Option<ExprId> {
        match self.0.load(Ordering::Relaxed) {
            NO_SOURCE => None,
            i => Some(ExprId::from_index(i)),
        }
    }
    /// `setSource`, which overwrites: a value handed on by a second expression takes that
    /// expression as its source.
    fn set(&self, expr: ExprId) {
        self.0.store(expr.index() as u32, Ordering::Relaxed);
    }
}

/// `ValueConstants` kind bytes. The discriminants go into fingerprints.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[expect(dead_code, reason = "TLC's kind numbering kept whole; some kinds are never values here")]
pub(crate) enum ValueKind {
    Bool = 0,
    Int = 1,
    Real = 2,
    String = 3,
    Record = 4,
    SetEnum = 5,
    SetPred = 6,
    Tuple = 7,
    FcnLambda = 8,
    FcnRcd = 9,
    OpLambda = 10,
    OpRcd = 11,
    Method = 12,
    SetOfFcns = 13,
    SetOfRcds = 14,
    SetOfTuples = 15,
    Subset = 16,
    SetDiff = 17,
    SetCap = 18,
    SetCup = 19,
    Union = 20,
    Model = 21,
    User = 22,
    Interval = 23,
    Undef = 24,
    Lazy = 25,
    Dummy = 26,
}

pub enum Value {
    Bool(bool),
    /// 32-bit, overflow is an error (`TLC_MODULE_OVERFLOW`).
    Int(i32),
    /// `StringValue`: compares by intern token.
    Str(Atom),
    Model(ModelValue),
    Tuple(Arc<TupleValue>),
    Record(Arc<RecordValue>),
    FcnRcd(Arc<FcnRcdValue>),
    SetEnum(Arc<SetEnumValue>),
    Interval(IntervalValue),
    Subset(Arc<SubsetValue>),
    KSubset(Arc<KSubsetValue>),
    SetOfFcns(Arc<SetOfFcnsValue>),
    SetOfRcds(Arc<SetOfRcdsValue>),
    SetOfTuples(Arc<SetOfTuplesValue>),
    Union(Arc<UnionValue>),
    SetCup(Arc<SetBinValue>),
    SetCap(Arc<SetBinValue>),
    SetDiff(Arc<SetBinValue>),
    SetPred(Arc<SetPredValue>),
    FcnLambda(Arc<FcnLambdaValue>),
    User(Arc<UserValue>),
    Undef,
}

/// What the derived `clone` does, but the copy is written in one 16-byte store. The derived
/// one writes the tag and the payload apart, and the caller then moves the value with a
/// 16-byte load, which the CPU cannot forward from two smaller stores and so waits for.
/// Evaluation clones a value for almost every name it reads.
impl Clone for Value {
    #[inline]
    fn clone(&self) -> Value {
        /// Takes the reference the copy will own.
        fn shared<T>(a: &Arc<T>) {
            std::mem::forget(Arc::clone(a));
        }
        /// Accepts only data that a bitwise copy duplicates.
        fn plain<T: Copy>(_: &T) {}
        match self {
            Value::Bool(b) => plain(b),
            Value::Int(i) => plain(i),
            Value::Str(s) => plain(s),
            Value::Model(m) => plain(m),
            Value::Interval(i) => plain(i),
            Value::Undef => {}
            Value::Tuple(a) => shared(a),
            Value::Record(a) => shared(a),
            Value::FcnRcd(a) => shared(a),
            Value::SetEnum(a) => shared(a),
            Value::Subset(a) => shared(a),
            Value::KSubset(a) => shared(a),
            Value::SetOfFcns(a) => shared(a),
            Value::SetOfRcds(a) => shared(a),
            Value::SetOfTuples(a) => shared(a),
            Value::Union(a) => shared(a),
            Value::SetCup(a) | Value::SetCap(a) | Value::SetDiff(a) => shared(a),
            Value::SetPred(a) => shared(a),
            Value::FcnLambda(a) => shared(a),
            Value::User(a) => shared(a),
        }
        // SAFETY: `self` is a valid, aligned `Value`. The copy owns what it points to: the
        // match took one reference for a variant that holds an `Arc`, and `plain` proves that
        // every other payload is `Copy`.
        unsafe { std::ptr::read(self) }
    }
}

/// `ModelValue`: name token, creation index (`ModelValue.index`, used by symmetry
/// permutations), and the optional type char of typed model values (`a_x`).
#[derive(Clone, Copy, Debug)]
pub struct ModelValue {
    pub(crate) name: Atom,
    pub(crate) index: u16,
    pub(crate) ty: Option<u8>,
}

impl ModelValue {
    /// `new ModelValue(val)` (`ModelValue.java:84-95`): `index` is the creation counter and
    /// the type is `val.charAt(0)` when `val.length() > 2 && val.charAt(1) == '_'`. So `t_`
    /// and `ab_1` are untyped while `t_1` has type `t`. TLA+ identifiers are ASCII, so
    /// counting bytes is counting `char`s.
    pub(crate) fn new(name: Atom, index: u16, text: &str) -> ModelValue {
        let b = text.as_bytes();
        let ty = (b.len() > 2 && b[1] == b'_').then(|| b[0]);
        ModelValue { name, index, ty }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct IntervalValue {
    pub(crate) lo: i32,
    pub(crate) hi: i32,
    /// `Value.source` as [`Source`] stores it, not shared: a copy keeps its own.
    source: u32,
}

/// The longest object array HotSpot allocates: `new Object[n]` for a larger `n` throws
/// `OutOfMemoryError("Requested array size exceeds VM limit")` before it looks at the heap.
/// The corpus only shows `n = Integer.MAX_VALUE`; the bound two below it is HotSpot's for
/// 64-bit object arrays and is not checked against a recording.
const MAX_ARRAY_LENGTH: i32 = i32::MAX - 2;

impl IntervalValue {
    pub(crate) fn new(lo: i32, hi: i32) -> IntervalValue {
        IntervalValue { lo, hi, source: NO_SOURCE }
    }

    /// `IntervalValue.size()` (`IntervalValue.java:120-137`): counted in `long`, so an
    /// interval of more than `Integer.MAX_VALUE` elements fails instead of wrapping.
    pub(crate) fn size(&self, ev: &mut Ev<'_>) -> EvalResult<i32> {
        if self.hi < self.lo {
            return Ok(0);
        }
        let sz = i64::from(self.hi) - i64::from(self.lo) + 1;
        if sz > i64::from(i32::MAX) {
            let shown = crate::value::print::ppr(ev, &format!("{}..{}", self.lo, self.hi));
            return Err(EvalError::detailed(
                format!("Size of interval value exceeds the maximum representable size (32bits): {shown}."),
                None,
            ));
        }
        Ok(sz as i32)
    }

    /// `high < low`, which every caller of `size()` that only asks about emptiness uses.
    pub(crate) fn is_empty(&self) -> bool {
        self.hi < self.lo
    }

    /// `toSetEnum()`: the elements in order, already normalised.
    /// `IntervalValue.toSetEnum()` (`IntervalValue.java:296-303`): `new Value[size()]` first,
    /// so an interval too large to count, or larger than the JVM's largest array, fails before
    /// any element is made.
    pub(crate) fn to_set_enum_checked(self, ev: &mut Ev<'_>) -> EvalResult<Arc<SetEnumValue>> {
        if self.size(ev)? > MAX_ARRAY_LENGTH {
            return Err(EvalError::array_size_exceeds_vm_limit());
        }
        Ok(self.to_set_enum_arc())
    }

    fn to_set_enum_arc(self) -> Arc<SetEnumValue> {
        let elems: Box<[Value]> = (i64::from(self.lo)..=i64::from(self.hi)).map(|n| Value::Int(n as i32)).collect();
        let norm = OnceLock::new();
        let _ = norm.set(None);
        Arc::new(SetEnumValue { built: elems, norm, source: Source::none(), cm: crate::cost::CmCell::none() })
    }
}

/// `OpRcdValue`: the cfg's `op(a, b) = v` lines for one name, in cfg order.
pub(crate) type OpRcd = Arc<[(Box<[Value]>, Value)]>;

pub struct TupleValue {
    pub(crate) elems: Box<[Value]>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// `SetEnumValue`: elements as constructed (possibly unsorted, with duplicates) plus the
/// normalised (sorted, deduplicated) form once computed. A failed normalisation (e.g.
/// `{1, "a"}`) is not cached, so the error re-surfaces at the next use, as in TLC.
pub struct SetEnumValue {
    pub(crate) built: Box<[Value]>,
    /// Set once normalised: `None` when `built` already is the normalised array, so a set
    /// built normalised does not hold its elements twice.
    pub(crate) norm: OnceLock<Option<Box<[Value]>>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

impl SetEnumValue {
    /// `this.elems`: the normalised array once `normalize()` has run, the constructed one
    /// before. The eager set operators read it, which is why their result's order depends on
    /// whether the operand had been normalised.
    pub(crate) fn snapshot(&self) -> &[Value] {
        match self.norm.get() {
            Some(Some(norm)) => norm,
            _ => &self.built,
        }
    }
}

/// A record's names and values, in the same order.
pub(crate) type RecordFields = (Box<[Atom]>, Box<[Value]>);

/// Fields as constructed; normalised = sorted by name token.
pub struct RecordValue {
    pub(crate) names: Box<[Atom]>,
    pub(crate) values: Box<[Value]>,
    /// Set once normalised: `None` when the constructed order already is the sorted one, so
    /// a record built normalised does not hold its fields twice.
    pub(crate) norm: OnceLock<Option<RecordFields>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
    /// `tlc2.value.impl.CounterExample`, a subclass of `RecordValue` that behaves like one
    /// everywhere but in `TLCExt!ToTrace`, which refuses a record of the same shape, and in
    /// the class name a cast error prints.
    pub(crate) counter_example: bool,
}

pub enum FcnDomain {
    Explicit(Box<[Value]>),
    /// `FcnRcdValue.intv`: printed as a tuple when `lo == 1`, and always normalised.
    Interval(IntervalValue),
}

/// Domain and values as constructed, plus the normalised (sorted by domain) pair once
/// computed. An interval domain is normalised by construction, so `norm` stays empty and
/// `is_normalized` reports the domain's kind. A failed sort (a duplicate domain element) is
/// not cached, so the error re-surfaces at the next use, as in TLC.
/// A function's domain and values, in the same order.
pub(crate) type FcnPairs = (Box<[Value]>, Box<[Value]>);

pub struct FcnRcdValue {
    pub(crate) domain: FcnDomain,
    pub(crate) values: Box<[Value]>,
    /// Set once normalised: `None` when the explicit domain already is in normal order, so
    /// a function built normalised does not hold its domain and values twice.
    pub(crate) norm: OnceLock<Option<FcnPairs>>,
    /// `Value.cm`: the model a conversion of the function counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// Lazy sets. `converted` is `convertAndCache()`'s SetEnum.
pub struct SubsetValue {
    pub(crate) base: Value,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

pub struct KSubsetValue {
    pub(crate) base: Value,
    #[expect(dead_code, reason = "M5: the k-subset operations read it")]
    pub(crate) k: i32,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
}

pub struct SetOfFcnsValue {
    pub(crate) domain: Value,
    pub(crate) range: Value,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// Field names sorted by token at construction (`SetOfRcdsValue(..., isNorm=false)`).
pub struct SetOfRcdsValue {
    pub(crate) names: Box<[Atom]>,
    pub(crate) sets: Box<[Value]>,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

pub struct SetOfTuplesValue {
    pub(crate) sets: Box<[Value]>,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

pub struct UnionValue {
    pub(crate) set: Value,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// SetCup / SetCap / SetDiff, built only when neither side is Reducible.
pub struct SetBinValue {
    pub(crate) left: Value,
    pub(crate) right: Value,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// A captured evaluation environment: TLC's `(tool, con, state, pstate, control)` minus the
/// tool, which is passed explicitly as `Ev` when the closure is forced. Both states are
/// copied, as the `FcnLambdaValue` / `SetPredValue` constructors do.
#[derive(Clone)]
pub struct Closure {
    pub(crate) ctx: Ctx,
    pub(crate) s0: Option<Arc<crate::state::PartialState>>,
    pub(crate) s1: Option<Arc<crate::state::PartialState>>,
    pub(crate) control: EvalControl,
}

impl Closure {
    /// `new FcnLambdaValue(..., c, s0, s1, control)`.
    pub(crate) fn capture(ctx: &Ctx, s0: StateRef<'_>, s1: StateRef<'_>, control: EvalControl) -> EvalResult<Closure> {
        Ok(Closure { ctx: ctx.clone(), s0: capture_state(s0), s1: capture_state(s1), control })
    }

    /// The captured `(state, pstate)` as `eval` takes them.
    pub(crate) fn states(&self) -> (StateRef<'_>, StateRef<'_>) {
        let s0 = match &self.s0 {
            Some(p) => StateRef::Partial(p),
            None => StateRef::Empty,
        };
        let s1 = match &self.s1 {
            Some(p) => StateRef::Partial(p),
            None => StateRef::Empty,
        };
        (s0, s1)
    }
}

/// `s.copy()`; `None` where TLC's state holds no variable at all, which is how the closure
/// then evaluates (`TLCState.Empty`). `TLCStateFun` has no `copy`, and ENABLED's thunks are
/// not cachable, so no closure is built over one.
fn capture_state(s: StateRef<'_>) -> Option<Arc<crate::state::PartialState>> {
    match s {
        StateRef::Empty | StateRef::Null => None,
        StateRef::Full(s) => Some(Arc::new(crate::state::PartialState::from_values(s.values()))),
        StateRef::Partial(p) => Some(Arc::new(p.copy())),
        StateRef::Fun(_) => None,
    }
}

/// `{x \in S : P}` over a non-Reducible `S`.
pub struct SetPredValue {
    pub(crate) vars: Box<[ParamId]>,
    pub(crate) tuple: bool,
    pub(crate) inner: Value,
    pub(crate) pred: ExprId,
    pub(crate) env: Closure,
    pub(crate) converted: OnceLock<Arc<SetEnumValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// `[x \in S |-> e]` kept lazy (non-Reducible domain, or KeepLazy), incl. recursive
/// functions. Recursion: TLC stores the function in its own context (`makeRecursive`), a
/// cycle that would leak under `Arc`. Here `rec_name` is kept and `f := self` is consed onto
/// the context *at apply time*: same semantics, no cycle.
/// One `x, y \in S` list of `FcnParams`, as `(formals, isTuple, domain)`.
pub(crate) type FcnParam = (Box<[ParamId]>, bool, Value);

pub struct FcnLambdaValue {
    /// `FcnParams`: one entry per `x, y \in S` list.
    pub(crate) params: Box<[FcnParam]>,
    pub(crate) body: ExprId,
    pub(crate) env: Closure,
    pub(crate) rec_name: Option<SymbolRef>,
    pub(crate) excepts: Box<[Except]>,
    pub(crate) converted: OnceLock<Arc<FcnRcdValue>>,
    pub(crate) source: Source,
    /// `Value.cm`: the model an enumeration of the value counts into.
    pub(crate) cm: crate::cost::CmCell,
}

/// `UserValue(UserObj)`: the infinite / special sets TLC's Java modules provide.
pub enum UserValue {
    Nat,
    Int,
    Real,
    Seq(Value),
    String,
    AnySet,
}

impl Value {
    /// `Value.getSource()`. The inline variants (Bool, Int, String, ModelValue, Interval,
    /// Undef, the special constants) carry no source; TLC never sets one on them either,
    /// except on the interval a `DOMAIN <<..>>` returns.
    /// Java's `a == b` on two values: the same object. Only the shared classes can be; a
    /// scalar is a fresh copy here, which an identity test treats as a different object.
    pub(crate) fn same_object(&self, other: &Value) -> bool {
        fn same<T>(a: &Arc<T>, b: &Arc<T>) -> bool {
            Arc::ptr_eq(a, b)
        }
        match (self, other) {
            (Value::Tuple(a), Value::Tuple(b)) => same(a, b),
            (Value::Record(a), Value::Record(b)) => same(a, b),
            (Value::FcnRcd(a), Value::FcnRcd(b)) => same(a, b),
            (Value::SetEnum(a), Value::SetEnum(b)) => same(a, b),
            (Value::Subset(a), Value::Subset(b)) => same(a, b),
            (Value::KSubset(a), Value::KSubset(b)) => same(a, b),
            (Value::SetOfFcns(a), Value::SetOfFcns(b)) => same(a, b),
            (Value::SetOfRcds(a), Value::SetOfRcds(b)) => same(a, b),
            (Value::SetOfTuples(a), Value::SetOfTuples(b)) => same(a, b),
            (Value::Union(a), Value::Union(b)) => same(a, b),
            (Value::SetCup(a), Value::SetCup(b)) | (Value::SetCap(a), Value::SetCap(b)) | (Value::SetDiff(a), Value::SetDiff(b)) => {
                same(a, b)
            }
            (Value::SetPred(a), Value::SetPred(b)) => same(a, b),
            (Value::FcnLambda(a), Value::FcnLambda(b)) => same(a, b),
            (Value::User(a), Value::User(b)) => same(a, b),
            _ => false,
        }
    }

    pub(crate) fn source(&self) -> Option<ExprId> {
        match self {
            Value::Tuple(v) => v.source.get(),
            Value::Record(v) => v.source.get(),
            Value::SetEnum(v) => v.source.get(),
            Value::Subset(v) => v.source.get(),
            Value::SetOfFcns(v) => v.source.get(),
            Value::SetOfRcds(v) => v.source.get(),
            Value::SetOfTuples(v) => v.source.get(),
            Value::Union(v) => v.source.get(),
            Value::SetCup(v) | Value::SetCap(v) | Value::SetDiff(v) => v.source.get(),
            Value::SetPred(v) => v.source.get(),
            Value::FcnLambda(v) => v.source.get(),
            Value::Interval(v) => (v.source != NO_SOURCE).then(|| ExprId::from_index(v.source)),
            _ => None,
        }
    }

    /// `Value.setSource(node)`, which only `CallStackTool` calls.
    pub(crate) fn set_source(&mut self, expr: ExprId) {
        match self {
            Value::Tuple(v) => v.source.set(expr),
            Value::Record(v) => v.source.set(expr),
            Value::SetEnum(v) => v.source.set(expr),
            Value::Subset(v) => v.source.set(expr),
            Value::SetOfFcns(v) => v.source.set(expr),
            Value::SetOfRcds(v) => v.source.set(expr),
            Value::SetOfTuples(v) => v.source.set(expr),
            Value::Union(v) => v.source.set(expr),
            Value::SetCup(v) | Value::SetCap(v) | Value::SetDiff(v) => v.source.set(expr),
            Value::SetPred(v) => v.source.set(expr),
            Value::FcnLambda(v) => v.source.set(expr),
            Value::Interval(v) => v.source = expr.index() as u32,
            _ => {}
        }
    }

    /// `Value.cm`, the model an enumeration or conversion of the value counts into
    /// (`DO_NOT_RECORD` for the classes that have none).
    pub(crate) fn cm(&self) -> crate::cost::CmId {
        match self {
            Value::Tuple(v) => v.cm.get(),
            Value::Record(v) => v.cm.get(),
            Value::FcnRcd(v) => v.cm.get(),
            Value::SetEnum(v) => v.cm.get(),
            Value::Subset(v) => v.cm.get(),
            Value::SetOfFcns(v) => v.cm.get(),
            Value::SetOfRcds(v) => v.cm.get(),
            Value::SetOfTuples(v) => v.cm.get(),
            Value::Union(v) => v.cm.get(),
            Value::SetCup(v) | Value::SetCap(v) | Value::SetDiff(v) => v.cm.get(),
            Value::SetPred(v) => v.cm.get(),
            Value::FcnLambda(v) => v.cm.get(),
            _ => crate::cost::CmId::DO_NOT_RECORD,
        }
    }

    /// The constructors' `cm` argument, set after construction.
    pub(crate) fn with_cm(self, cm: crate::cost::CmId) -> Value {
        if cm == crate::cost::CmId::DO_NOT_RECORD {
            return self;
        }
        match &self {
            Value::Tuple(v) => v.cm.set(cm),
            Value::Record(v) => v.cm.set(cm),
            Value::FcnRcd(v) => v.cm.set(cm),
            Value::SetEnum(v) => v.cm.set(cm),
            Value::Subset(v) => v.cm.set(cm),
            Value::SetOfFcns(v) => v.cm.set(cm),
            Value::SetOfRcds(v) => v.cm.set(cm),
            Value::SetOfTuples(v) => v.cm.set(cm),
            Value::Union(v) => v.cm.set(cm),
            Value::SetCup(v) | Value::SetCap(v) | Value::SetDiff(v) => v.cm.set(cm),
            Value::SetPred(v) => v.cm.set(cm),
            Value::FcnLambda(v) => v.cm.set(cm),
            _ => {}
        }
        self
    }

    /// The `catch (RuntimeException | OutOfMemoryError e) { if (hasSource()) { throw
    /// FingerprintException.getNewHead(this, e); } else { throw e; } }` that every method of
    /// every value class carries. The head of the chain is the outermost value, as
    /// `prependNewHead` builds it.
    #[inline(always)]
    pub(crate) fn fp<T>(&self, r: EvalResult<T>) -> EvalResult<T> {
        match r {
            Ok(v) => Ok(v),
            Err(e) => Err(self.fp_chain(e)),
        }
    }

    /// The `catch` half of [`Value::fp`], kept out of line so that the success path, which
    /// every comparison and permutation takes, is not a call.
    #[cold]
    #[inline(never)]
    fn fp_chain(&self, e: EvalError) -> EvalError {
        let Some(source) = self.source() else { return e };
        let sources = match e.kind {
            crate::error::EvalErrorKind::Fingerprint { ref sources } => {
                let mut chain = Vec::with_capacity(sources.len() + 1);
                chain.push(source);
                chain.extend_from_slice(sources);
                chain
            }
            _ => vec![source],
        };
        let mut e = e;
        e.kind = crate::error::EvalErrorKind::Fingerprint { sources };
        e
    }

    pub(crate) fn kind(&self) -> ValueKind {
        match self {
            Value::Bool(_) => ValueKind::Bool,
            Value::Int(_) => ValueKind::Int,
            Value::Str(_) => ValueKind::String,
            Value::Model(_) => ValueKind::Model,
            Value::Tuple(_) => ValueKind::Tuple,
            Value::Record(_) => ValueKind::Record,
            Value::FcnRcd(_) => ValueKind::FcnRcd,
            Value::SetEnum(_) => ValueKind::SetEnum,
            Value::Interval(_) => ValueKind::Interval,
            Value::Subset(_) | Value::KSubset(_) => ValueKind::Subset,
            Value::SetOfFcns(_) => ValueKind::SetOfFcns,
            Value::SetOfRcds(_) => ValueKind::SetOfRcds,
            Value::SetOfTuples(_) => ValueKind::SetOfTuples,
            Value::Union(_) => ValueKind::Union,
            Value::SetCup(_) => ValueKind::SetCup,
            Value::SetCap(_) => ValueKind::SetCap,
            Value::SetDiff(_) => ValueKind::SetDiff,
            Value::SetPred(_) => ValueKind::SetPred,
            Value::FcnLambda(_) => ValueKind::FcnLambda,
            Value::User(_) => ValueKind::User,
            Value::Undef => ValueKind::Undef,
        }
    }

    /// `Value.getKindString()` (`Value.java:34-62`).
    pub(crate) fn kind_string(&self) -> &'static str {
        match self.kind() {
            ValueKind::Bool => "a Boolean value",
            ValueKind::Int => "an integer",
            ValueKind::Real => "a real",
            ValueKind::String => "a string",
            ValueKind::Record => "a record",
            ValueKind::SetEnum => "a set of the form {e1, ... ,eN}",
            ValueKind::SetPred => "a set of the form {x \\in S : expr}",
            ValueKind::Tuple => "a tuple",
            ValueKind::FcnLambda => "a function of the form  [x \\in S |-> expr]",
            ValueKind::FcnRcd => "a function  of the form (d1 :> e1 @@ ... @@ dN :> eN)",
            ValueKind::OpLambda => "an operator",
            ValueKind::OpRcd => "a constant operator",
            ValueKind::Method => "a java method",
            ValueKind::SetOfFcns => "a set of the form [S -> T]",
            ValueKind::SetOfRcds => "a set of the form [d1 : S1, ... , dN : SN]",
            ValueKind::SetOfTuples => "a cartesian product",
            ValueKind::Subset => "a set of the form SUBSET S",
            ValueKind::SetDiff => "a set of the form S \\ T",
            ValueKind::SetCap => "a set of the form S \\cap T",
            ValueKind::SetCup => "a set of the form S \\cup T",
            ValueKind::Union => "a set of the form UNION  S",
            ValueKind::Model => "a model value",
            ValueKind::User => "a special set constant",
            ValueKind::Interval => "a set of the form i..j",
            ValueKind::Undef => "an undefined value",
            ValueKind::Lazy => "a value represented in lazy form",
            ValueKind::Dummy => "a dummy for not-a-value",
        }
    }

    /// The simple name of the `tlc2.value.impl` class, as cast errors print it.
    pub(crate) fn java_class(&self) -> &'static str {
        match self {
            Value::Bool(_) => "BoolValue",
            Value::Int(_) => "IntValue",
            Value::Str(_) => "StringValue",
            Value::Model(_) => "ModelValue",
            Value::Tuple(_) => "TupleValue",
            Value::Record(r) if r.counter_example => "CounterExample",
            Value::Record(_) => "RecordValue",
            Value::FcnRcd(_) => "FcnRcdValue",
            Value::SetEnum(_) => "SetEnumValue",
            Value::Interval(_) => "IntervalValue",
            Value::Subset(_) => "SubsetValue",
            Value::KSubset(_) => "KSubsetValue",
            Value::SetOfFcns(_) => "SetOfFcnsValue",
            Value::SetOfRcds(_) => "SetOfRcdsValue",
            Value::SetOfTuples(_) => "SetOfTuplesValue",
            Value::Union(_) => "UnionValue",
            Value::SetCup(_) => "SetCupValue",
            Value::SetCap(_) => "SetCapValue",
            Value::SetDiff(_) => "SetDiffValue",
            Value::SetPred(_) => "SetPredValue",
            Value::FcnLambda(_) => "FcnLambdaValue",
            Value::User(_) => "UserValue",
            Value::Undef => "UndefValue",
        }
    }

    pub(crate) fn tuple(elems: Vec<Value>) -> Value {
        Value::Tuple(Arc::new(TupleValue { elems: elems.into_boxed_slice(), source: Source::none(), cm: crate::cost::CmCell::none() }))
    }

    /// `new RecordValue(names, values, isNorm)`.
    pub(crate) fn record_arc(names: Vec<Atom>, values: Vec<Value>, is_norm: bool) -> Arc<RecordValue> {
        Self::record_of(names, values, is_norm, false)
    }

    /// `new CounterExample(..)`, the `RecordValue` subclass.
    pub(crate) fn counter_example_arc(names: Vec<Atom>, values: Vec<Value>) -> Arc<RecordValue> {
        Self::record_of(names, values, false, true)
    }

    fn record_of(names: Vec<Atom>, values: Vec<Value>, is_norm: bool, counter_example: bool) -> Arc<RecordValue> {
        let (names, values) = (names.into_boxed_slice(), values.into_boxed_slice());
        let norm = OnceLock::new();
        if is_norm {
            let _ = norm.set(None);
        }
        Arc::new(RecordValue { names, values, norm, source: Source::none(), cm: crate::cost::CmCell::none(), counter_example })
    }

    /// `new FcnRcdValue(domain, values, isNorm)`.
    pub(crate) fn fcn_rcd_arc(domain: Vec<Value>, values: Vec<Value>, is_norm: bool) -> Arc<FcnRcdValue> {
        let (domain, values) = (domain.into_boxed_slice(), values.into_boxed_slice());
        let norm = OnceLock::new();
        if is_norm {
            let _ = norm.set(None);
        }
        Arc::new(FcnRcdValue { domain: FcnDomain::Explicit(domain), values, norm, cm: crate::cost::CmCell::none() })
    }

    /// `new FcnRcdValue(intv, values)`.
    pub(crate) fn fcn_rcd_interval_arc(intv: IntervalValue, values: Vec<Value>) -> Arc<FcnRcdValue> {
        Arc::new(FcnRcdValue {
            domain: FcnDomain::Interval(intv),
            values: values.into_boxed_slice(),
            norm: OnceLock::new(),
            cm: crate::cost::CmCell::none(),
        })
    }

    /// A SetEnum built normalised (`new SetEnumValue(elems, true)`).
    pub(crate) fn set_enum_normalized(elems: Vec<Value>) -> Value {
        Value::set_enum_of(elems, true)
    }

    /// `new SetEnumValue(vals, isNorm)`.
    pub(crate) fn set_enum_of(elems: Vec<Value>, is_norm: bool) -> Value {
        Value::SetEnum(set_enum_arc(elems, is_norm))
    }

    /// Unnormalised SetEnum, as `{e : x \in S}` and cfg `{...}` produce.
    pub(crate) fn set_enum(elems: Vec<Value>) -> Value {
        Value::set_enum_of(elems, false)
    }

    /// `toSetEnum()`: `None` if this value is not an enumerable set. A lazy set answers its
    /// cache when it has one, and otherwise enumerates itself *without* caching, as TLC's
    /// `toSetEnum` does; only `convertAndCache` publishes.
    pub(crate) fn to_set_enum(&self, ev: &mut Ev<'_>) -> EvalResult<Option<Arc<SetEnumValue>>> {
        let r = self.to_set_enum_inner(ev);
        self.fp(r)
    }

    fn to_set_enum_inner(&self, ev: &mut Ev<'_>) -> EvalResult<Option<Arc<SetEnumValue>>> {
        let cache = match self {
            Value::SetEnum(s) => return Ok(Some(s.clone())),
            Value::Interval(i) => return Ok(Some(i.to_set_enum_checked(ev)?)),
            Value::Subset(s) => s.converted.get(),
            Value::KSubset(s) => s.converted.get(),
            Value::SetOfFcns(s) => s.converted.get(),
            Value::SetOfRcds(s) => s.converted.get(),
            Value::SetOfTuples(s) => s.converted.get(),
            Value::Union(s) => s.converted.get(),
            Value::SetCup(s) | Value::SetCap(s) | Value::SetDiff(s) => s.converted.get(),
            Value::SetPred(s) => s.converted.get(),
            _ => return Ok(None),
        };
        if let Some(set) = cache {
            return Ok(Some(set.clone()));
        }
        // The `isNorm` each class passes to the SetEnum it builds: its own order is
        // normalised exactly when its operands' are.
        let is_norm = match self {
            Value::Subset(_) | Value::KSubset(_) => true,
            Value::SetCup(_) | Value::Union(_) => false,
            Value::SetCap(s) => s.left.is_normalized() && s.right.is_normalized(),
            Value::SetDiff(s) => s.left.is_normalized(),
            Value::SetOfFcns(s) => s.domain.is_normalized() && s.range.is_normalized(),
            Value::SetOfRcds(s) => s.sets.iter().all(Value::is_normalized),
            Value::SetOfTuples(s) => s.sets.iter().all(Value::is_normalized),
            Value::SetPred(s) => s.inner.is_normalized(),
            _ => unreachable!("only the lazy set classes reach this"),
        };
        // `SubsetValue.toSetEnum` sizes its array up front, which is how a power set may
        // exceed `setBound`; the others start at the default capacity and so cannot.
        let mut vals = match self {
            Value::Subset(_) => {
                let capacity = self.size(ev)?.max(0) as usize;
                ValueVec::with_capacity(ev, capacity)
            }
            _ => ValueVec::new(ev),
        };
        let mut elems = self.elements(ev, enumerate::EnumOrder::Native)?.expect("an enumerable value enumerates");
        while let Some(v) = elems.next(ev)? {
            vals.push(v)?;
        }
        // Each lazy class counts `vals.size()` into its model, on top of what its
        // enumerator counted, and passes the model on to the SetEnum it builds.
        let cm = self.cm();
        ev.cm_add_secondary(cm, vals.size() as u64);
        let set = set_enum_arc(vals.into_vec(), is_norm);
        set.cm.set(cm);
        Ok(Some(set))
    }

    /// `convertAndCache()`: the enumerated, deep-normalised set, published once. Comparison,
    /// equality, cardinality and fingerprinting of a lazy set all go through it, which is
    /// why they leave the set in normalised order.
    pub(crate) fn convert_and_cache(&self, ev: &mut Ev<'_>) -> EvalResult<Arc<SetEnumValue>> {
        let r = self.convert_and_cache_inner(ev);
        self.fp(r)
    }

    fn convert_and_cache_inner(&self, ev: &mut Ev<'_>) -> EvalResult<Arc<SetEnumValue>> {
        let cache = match self {
            Value::Subset(s) => &s.converted,
            Value::KSubset(s) => &s.converted,
            Value::SetOfFcns(s) => &s.converted,
            Value::SetOfRcds(s) => &s.converted,
            Value::SetOfTuples(s) => &s.converted,
            Value::Union(s) => &s.converted,
            Value::SetCup(s) | Value::SetCap(s) | Value::SetDiff(s) => &s.converted,
            Value::SetPred(s) => &s.converted,
            _ => unreachable!("convert_and_cache is for the lazy set classes"),
        };
        if let Some(set) = cache.get() {
            return Ok(set.clone());
        }
        let set = self.to_set_enum(ev)?.expect("a lazy set converts");
        // `SetPredValue.convertAndCache` normalises without descending; the others
        // deep-normalise.
        if matches!(self, Value::SetPred(_)) {
            order::normalized(ev, &set)?;
        } else {
            Value::SetEnum(set.clone()).deep_normalize(ev)?;
        }
        let _ = cache.set(set.clone());
        Ok(cache.get().expect("just published").clone())
    }

    /// `isNormalized()`.
    pub(crate) fn is_normalized(&self) -> bool {
        match self {
            Value::SetEnum(s) => s.norm.get().is_some(),
            Value::Record(r) => r.is_normalized(),
            Value::FcnRcd(f) => f.is_normalized(),
            Value::FcnLambda(f) => f.converted.get().is_some_and(|r| r.is_normalized()),
            // `SetPredValue` replaces `inVal` with the converted set, so once converted it
            // reports that set's flag (`SetPredValue.java:220-222`).
            Value::SetPred(s) => match s.converted.get() {
                Some(set) => set.norm.get().is_some(),
                None => s.inner.is_normalized(),
            },
            // A cache that exists was deep-normalised; without one these classes report
            // their operands', and SetCup/Subset/Union report false.
            Value::SetCap(s) => match s.converted.get() {
                Some(set) => set.norm.get().is_some(),
                None => s.left.is_normalized() && s.right.is_normalized(),
            },
            Value::SetDiff(s) => match s.converted.get() {
                Some(set) => set.norm.get().is_some(),
                None => s.left.is_normalized(),
            },
            Value::SetOfFcns(s) => match s.converted.get() {
                Some(set) => set.norm.get().is_some(),
                None => s.domain.is_normalized() && s.range.is_normalized(),
            },
            Value::SetOfRcds(s) => match s.converted.get() {
                Some(set) => set.norm.get().is_some(),
                None => s.sets.iter().all(Value::is_normalized),
            },
            Value::SetOfTuples(s) => match s.converted.get() {
                Some(set) => set.norm.get().is_some(),
                None => s.sets.iter().all(Value::is_normalized),
            },
            Value::SetCup(s) => s.converted.get().is_some_and(|set| set.norm.get().is_some()),
            Value::Subset(s) => s.converted.get().is_some_and(|set| set.norm.get().is_some()),
            Value::KSubset(s) => s.converted.get().is_some_and(|set| set.norm.get().is_some()),
            Value::Union(s) => s.converted.get().is_some_and(|set| set.norm.get().is_some()),
            _ => true,
        }
    }

    /// `Reducible`: only Interval and SetEnum; decides eager vs lazy set operators.
    pub(crate) fn is_reducible(&self) -> bool {
        matches!(self, Value::Interval(_) | Value::SetEnum(_))
    }

    /// `instanceof Enumerable`: the set classes. TLC tests the class, not whether the
    /// enumeration succeeds, so `SUBSET Nat` is enumerable and fails while enumerating.
    pub(crate) fn is_enumerable(&self) -> bool {
        matches!(
            self,
            Value::SetEnum(_)
                | Value::Interval(_)
                | Value::Subset(_)
                | Value::KSubset(_)
                | Value::SetOfFcns(_)
                | Value::SetOfRcds(_)
                | Value::SetOfTuples(_)
                | Value::Union(_)
                | Value::SetCup(_)
                | Value::SetCap(_)
                | Value::SetDiff(_)
                | Value::SetPred(_)
        )
    }

    /// `normalize()`: the in-place sort TLC runs before a value is compared or printed. Here
    /// it publishes the `OnceLock`, after which only the normalised form is read.
    pub(crate) fn normalize(&self, ev: &mut Ev<'_>) -> EvalResult<()> {
        let r = self.normalize_inner(ev);
        self.fp(r)
    }

    fn normalize_inner(&self, ev: &mut Ev<'_>) -> EvalResult<()> {
        match self {
            Value::Bool(_) | Value::Int(_) | Value::Str(_) | Value::Model(_) | Value::Interval(_) | Value::User(_) | Value::Undef => Ok(()),
            Value::Tuple(_) => Ok(()),
            Value::SetEnum(s) => order::normalized(ev, s).map(|_| ()),
            Value::Record(r) => order::record_normalized(ev, r).map(|_| ()),
            Value::FcnRcd(f) => f.normalize(ev).map(|_| ()),
            Value::FcnLambda(f) => match f.converted.get() {
                Some(r) => r.normalize(ev).map(|_| ()),
                None => Ok(()),
            },
            // A lazy set with a cache normalises the cache; without one it normalises the
            // operands it reads its own `isNormalized` from, and nothing else.
            Value::SetCup(s) => cached_or(ev, s.converted.get(), &[]),
            Value::Union(u) => cached_or(ev, u.converted.get(), &[]),
            Value::SetCap(s) | Value::SetDiff(s) => cached_or(ev, s.converted.get(), &[s.left.clone(), s.right.clone()]),
            Value::Subset(s) => cached_or(ev, s.converted.get(), std::slice::from_ref(&s.base)),
            Value::KSubset(s) => cached_or(ev, s.converted.get(), std::slice::from_ref(&s.base)),
            Value::SetOfFcns(s) => cached_or(ev, s.converted.get(), &[s.domain.clone(), s.range.clone()]),
            Value::SetOfRcds(s) => cached_or(ev, s.converted.get(), &s.sets),
            Value::SetOfTuples(s) => cached_or(ev, s.converted.get(), &s.sets),
            Value::SetPred(s) => match s.converted.get() {
                Some(set) => order::normalized(ev, set).map(|_| ()),
                None => s.inner.normalize(ev),
            },
        }
    }

    /// `deepNormalize()`: done before a state is fingerprinted / shared.
    pub(crate) fn deep_normalize(&self, ev: &mut Ev<'_>) -> EvalResult<()> {
        let r = self.deep_normalize_inner(ev);
        self.fp(r)
    }

    fn deep_normalize_inner(&self, ev: &mut Ev<'_>) -> EvalResult<()> {
        match self {
            Value::Bool(_) | Value::Int(_) | Value::Str(_) | Value::Model(_) | Value::Interval(_) | Value::User(_) | Value::Undef => Ok(()),
            // Elements first, then the set itself (`SetEnumValue.java:307-319`).
            Value::SetEnum(set) => {
                for e in set.built.iter() {
                    e.deep_normalize(ev)?;
                }
                order::normalized(ev, set).map(|_| ())
            }
            Value::Tuple(t) => {
                for e in t.elems.iter() {
                    e.deep_normalize(ev)?;
                }
                Ok(())
            }
            // The snapshot's values, then the record / function itself
            // (`RecordValue.java:653-666`, `FcnRcdValue.java:751-764`).
            Value::Record(r) => {
                for v in r.snapshot().1.iter() {
                    v.deep_normalize(ev)?;
                }
                order::record_normalized(ev, r).map(|_| ())
            }
            Value::FcnRcd(f) => {
                for v in f.snapshot().1.iter() {
                    v.deep_normalize(ev)?;
                }
                f.normalize(ev).map(|_| ())
            }
            Value::FcnLambda(f) => match f.converted.get() {
                Some(r) => Value::FcnRcd(r.clone()).deep_normalize(ev),
                None => {
                    for ex in f.excepts.iter() {
                        ex.value.deep_normalize(ev)?;
                        for p in ex.path.iter() {
                            p.deep_normalize(ev)?;
                        }
                    }
                    for (_, _, domain) in f.params.iter() {
                        domain.deep_normalize(ev)?;
                    }
                    Ok(())
                }
            },
            // A lazy set descends into its operands and leaves itself lazy
            // (`SetCupValue.java:150-160`).
            Value::SetCup(s) | Value::SetCap(s) | Value::SetDiff(s) => {
                s.left.deep_normalize(ev)?;
                s.right.deep_normalize(ev)
            }
            Value::Subset(s) => s.base.deep_normalize(ev),
            Value::KSubset(s) => s.base.deep_normalize(ev),
            Value::Union(u) => u.set.deep_normalize(ev),
            Value::SetOfFcns(s) => {
                s.domain.deep_normalize(ev)?;
                s.range.deep_normalize(ev)
            }
            Value::SetOfRcds(s) => s.sets.iter().try_for_each(|v| v.deep_normalize(ev)),
            Value::SetOfTuples(s) => s.sets.iter().try_for_each(|v| v.deep_normalize(ev)),
            Value::SetPred(s) => match s.converted.get() {
                Some(set) => Value::SetEnum(set.clone()).deep_normalize(ev),
                None => s.inner.deep_normalize(ev),
            },
        }
    }

    /// `permute(MVPerm)`. `None` is TLC's "returns `this` if nothing is permuted": the
    /// identity the caller tests with `!=` to decide whether the state changed. A lazy set
    /// answers `Some` even when no model value moved, because it permutes its *converted*
    /// set, which is never the same object as itself.
    pub(crate) fn permute(&self, ev: &mut Ev<'_>, perm: &crate::symmetry::MvPerm) -> EvalResult<Option<Value>> {
        let r = self.permute_inner(ev, perm);
        self.fp(r)
    }

    fn permute_inner(&self, ev: &mut Ev<'_>, perm: &crate::symmetry::MvPerm) -> EvalResult<Option<Value>> {
        match self {
            // The classes a permutation cannot touch return `this`.
            Value::Bool(_) | Value::Int(_) | Value::Str(_) | Value::Interval(_) => Ok(None),
            Value::Model(mv) => Ok(perm.get(*mv)?.map(Value::Model)),
            Value::SetEnum(set) => Ok(permute_all(ev, perm, set.snapshot())?.map(|vals| Value::SetEnum(set_enum_arc(vals, false)))),
            Value::Record(r) => {
                let (names, values) = order::record_normalized(ev, r)?;
                Ok(permute_all(ev, perm, values)?.map(|vals| Value::Record(Value::record_arc(names.to_vec(), vals, true))))
            }
            Value::Tuple(t) => Ok(permute_all(ev, perm, &t.elems)?.map(Value::tuple)),
            Value::FcnRcd(fcn) => {
                let (domain, values) = fcn.normalize(ev)?;
                let vals = permute_all(ev, perm, values)?;
                match (domain, fcn.interval()) {
                    (Some(domain), _) => match (permute_all(ev, perm, domain)?, vals) {
                        (Some(dom), vals) => {
                            let vals = vals.unwrap_or_else(|| values.to_vec());
                            Ok(Some(Value::FcnRcd(Value::fcn_rcd_arc(dom, vals, false))))
                        }
                        (None, Some(vals)) => Ok(Some(Value::FcnRcd(Value::fcn_rcd_arc(domain.to_vec(), vals, true)))),
                        (None, None) => Ok(None),
                    },
                    (None, Some(iv)) => Ok(vals.map(|vals| Value::FcnRcd(Value::fcn_rcd_interval_arc(iv, vals)))),
                    (None, None) => unreachable!("a function record has an explicit or an interval domain"),
                }
            }
            // `toFcnRcd().permute(perm)`, whose result is a different object either way.
            Value::FcnLambda(l) => {
                let fcn = Value::FcnRcd(l.to_fcn_rcd(ev)?);
                Ok(Some(fcn.permute(ev, perm)?.unwrap_or(fcn)))
            }
            Value::Subset(_)
            | Value::KSubset(_)
            | Value::SetOfFcns(_)
            | Value::SetOfRcds(_)
            | Value::SetOfTuples(_)
            | Value::Union(_)
            | Value::SetCup(_)
            | Value::SetCap(_)
            | Value::SetDiff(_)
            | Value::SetPred(_) => {
                let set = Value::SetEnum(self.convert_and_cache(ev)?);
                Ok(Some(set.permute(ev, perm)?.unwrap_or(set)))
            }
            // `Value.permute` (`Value.java:283-294`): the classes that do not override it
            // are the ones a variable may not hold.
            Value::User(_) | Value::Undef => {
                let shown = self.ppr(ev)?;
                Err(EvalError::detailed(format!("TLC has found a state in which the value of a variable contains {shown}"), None))
            }
        }
    }
}

/// One `for` loop of `permute`: the permuted elements, or `None` when none of them is a
/// new object, which is TLC's `!changed`. The copy is only made once an element changes.
fn permute_all(ev: &mut Ev<'_>, perm: &crate::symmetry::MvPerm, values: &[Value]) -> EvalResult<Option<Vec<Value>>> {
    let mut out: Option<Vec<Value>> = None;
    for (i, v) in values.iter().enumerate() {
        match (v.permute(ev, perm)?, &mut out) {
            (Some(p), Some(out)) => out.push(p),
            (Some(p), None) => {
                let mut vals = Vec::with_capacity(values.len());
                vals.extend_from_slice(&values[..i]);
                vals.push(p);
                out = Some(vals);
            }
            (None, Some(out)) => out.push(v.clone()),
            (None, None) => {}
        }
    }
    Ok(out)
}

/// `new SetEnumValue(vals, isNorm)` as an `Arc`.
pub(crate) fn set_enum_arc(elems: Vec<Value>, is_norm: bool) -> Arc<SetEnumValue> {
    let elems = elems.into_boxed_slice();
    let norm = OnceLock::new();
    if is_norm {
        let _ = norm.set(None);
    }
    Arc::new(SetEnumValue { built: elems, norm, source: Source::none(), cm: crate::cost::CmCell::none() })
}

/// `normalize()` of a lazy set: the cached SetEnum if it has one, else the given operands.
fn cached_or(ev: &mut Ev<'_>, cached: Option<&Arc<SetEnumValue>>, operands: &[Value]) -> EvalResult<()> {
    match cached {
        Some(set) => order::normalized(ev, set).map(|_| ()),
        None => operands.iter().try_for_each(|v| v.normalize(ev)),
    }
}

/// `tlc2.value.impl.ValueVec`: the array a set class fills element by element. The single
/// owner of "a set built one element at a time holds at most `TLCGlobals.setBound` of them":
/// the array refuses to grow past the bound, which an initial capacity may still exceed
/// (`ValueVec.java:90-108`), so `SUBSET S` of a 20-element S is built without complaint.
pub(crate) struct ValueVec {
    elems: Vec<Value>,
    capacity: usize,
    bound: usize,
}

impl ValueVec {
    /// `new ValueVec()`.
    pub(crate) fn new(ev: &Ev<'_>) -> ValueVec {
        ValueVec::with_capacity(ev, 10)
    }

    /// `new ValueVec(initialCapacity)`.
    pub(crate) fn with_capacity(ev: &Ev<'_>, capacity: usize) -> ValueVec {
        ValueVec { elems: Vec::new(), capacity, bound: ev.tool().globals().max_set_size.max(0) as usize }
    }

    /// `addElement(val)`, which grows the array when it is full.
    pub(crate) fn push(&mut self, value: Value) -> EvalResult<()> {
        if self.elems.len() == self.capacity {
            if self.capacity >= self.bound {
                // `ValueVec.ensureCapacity` throws a `WrongInvocationException`, which is
                // not an `Assert.TLCRuntimeException`, so no `CallStackTool` catch freezes
                // the nested-expression stack (`ValueVec.java:90-93`).
                let bound = self.bound;
                return Err(EvalError::from(EvalErrorData {
                    ec: tlars_msg::Ec::GENERAL,
                    message: format!("Attempted to construct a set with too many elements (>{bound})."),
                    loc: None,
                    kind: crate::error::EvalErrorKind::Jvm { class: "util.WrongInvocationException" },
                    params: Vec::new(),
                }));
            }
            let doubled = (self.capacity as i64 * 2).min(i64::from(i32::MAX) - 8);
            self.capacity = doubled.max(self.elems.len() as i64 + 1).min(self.bound as i64) as usize;
        }
        self.elems.push(value);
        Ok(())
    }

    pub(crate) fn into_vec(self) -> Vec<Value> {
        self.elems
    }

    /// `size()`.
    pub(crate) fn size(&self) -> usize {
        self.elems.len()
    }

    pub(crate) fn get(&self, index: usize) -> Value {
        self.elems[index].clone()
    }
}

#[cfg(test)]
mod tests {
    use super::{IntervalValue, Value};
    use std::sync::Arc;

    #[test]
    fn a_clone_owns_one_reference_and_keeps_the_payload() {
        let tuple = Value::tuple(vec![Value::Int(1), Value::Bool(true)]);
        let Value::Tuple(arc) = &tuple else { unreachable!() };
        let copy = tuple.clone();
        assert_eq!(Arc::strong_count(arc), 2);
        let Value::Tuple(copied) = &copy else { panic!("the variant changed") };
        assert!(Arc::ptr_eq(arc, copied));
        drop(copy);
        assert_eq!(Arc::strong_count(arc), 1);
        assert!(matches!(arc.elems[..], [Value::Int(1), Value::Bool(true)]));

        assert!(matches!(Value::Int(i32::MIN).clone(), Value::Int(i32::MIN)));
        assert!(matches!(Value::Undef.clone(), Value::Undef));
        let interval = Value::Interval(IntervalValue::new(-1, 7));
        assert!(matches!(interval.clone(), Value::Interval(IntervalValue { lo: -1, hi: 7, .. })));
    }
}
