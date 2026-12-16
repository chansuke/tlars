//! Native standard-module operators (`tlc2.module.*`), one registry.
//!
//! TLC binds a module's definitions to the public static methods of the Java class named
//! like the module (`SpecProcessor.processModuleOverrides`), mapping method names to TLA+
//! names through `TLARegistry`. Modules are processed in `getModuleNodes()` order and a
//! module's definitions include the ones it extends, so with `EXTENDS Integers` the `+` of
//! Naturals ends up bound to `Integers.Plus`. Overrides replace bodies for *evaluation
//! only*; SANY still level-checks the TLA+ text. User `.class` overrides are not supported
//! in v1 (see DESIGN.md).
//!
//! Which definitions have an override at all is [`java_overrides::JAVA_OVERRIDES`], read out
//! of the pinned Java by `xtask gen-fidelity`. [`REGISTRY`] is the part of it tlars
//! implements; the rest stops evaluation as unimplemented. Everything else, including the
//! other definitions of a module that does have a Java class, is an ordinary TLA+ definition.

mod any_set;
mod bags;
mod file;
mod finite_sets;
#[rustfmt::skip]
#[expect(dead_code, reason = "the generated table carries every field of TLC's override set; modules reads only some")]
mod java_overrides;
mod json;
mod naturals;
mod possible;
mod randomization;
mod sequences;
pub(crate) mod tlc;
mod tlc_eval;
pub(crate) mod tlc_ext;
pub(crate) mod tlc_get_set;
mod tlc_trace;

pub(crate) use crate::eval::eval_exception;

pub(crate) use java_overrides::{JAVA_OVERRIDES, JavaOverride};

use crate::ctx::Ctx;
use crate::error::{EvalError, EvalResult};
use crate::eval::{Ev, EvalControl};
use crate::state::StateRef;
use crate::value::Value;
use tlars_sany::graph::ExprOrOpArg;

pub(crate) use crate::ctx::NativeId;

pub(crate) type StrictFn = fn(&mut Ev<'_>, &[Value]) -> EvalResult<Value>;
/// `@Evaluation`-style: receives unevaluated arguments (TLCGet, Assert, ...). `Ok(None)` is
/// the Java method returning `null`, which makes `EvaluatingValue.eval` fall back to the
/// operator's own TLA+ definition (`EvaluatingValue.java:84-88`).
pub(crate) type LazyFn = fn(&mut Ev<'_>, &[ExprOrOpArg], &Ctx, StateRef<'_>, StateRef<'_>, EvalControl) -> EvalResult<Option<Value>>;

#[derive(Clone, Copy)]
pub(crate) enum NativeImpl {
    Strict(StrictFn),
    Lazy(LazyFn),
}

/// A Java parameter type, for the `ClassCastException` `MethodHandle.invoke` raises when an
/// argument has another class.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum JavaParam {
    Value,
    IntValue,
    StringValue,
}

impl JavaParam {
    /// The parameter's class when the argument cannot be cast to it. `Value` (and `IValue`,
    /// which no value fails either) accepts everything.
    fn mismatch(self, arg: &Value) -> Option<&'static str> {
        match self {
            JavaParam::Value => None,
            JavaParam::IntValue => (!matches!(arg, Value::Int(_))).then_some("IntValue"),
            JavaParam::StringValue => (!matches!(arg, Value::Str(_))).then_some("StringValue"),
        }
    }
}

pub(crate) struct NativeOp {
    /// The Java class, which is the module it overrides.
    pub(crate) module: &'static str,
    pub(crate) tla_name: &'static str,
    pub(crate) params: &'static [JavaParam],
    pub(crate) imp: NativeImpl,
    /// `Method.toString()`, as TLC_MODULE_VALUE_JAVA_METHOD_OVERRIDE prints it.
    pub(crate) signature: &'static str,
    /// `@Evaluation(minLevel = ...)` / `@TLAPlusOperator(minLevel = ...)`, which
    /// `getLevelBound` takes as the level of an application. It is what keeps `TLCGet` out of
    /// constant folding (`SymbolNodeValueLookupProvider.java:270-276`).
    pub(crate) min_level: u8,
}

use JavaParam::{IntValue as I, StringValue as S, Value as V};

macro_rules! natives {
    ($( $class:literal $name:literal ($($p:ident),*) $kind:ident $imp:expr, $sig:literal $(, min_level $lvl:literal)?; )*) => {
        pub(crate) static REGISTRY: &[NativeOp] = &[
            $( NativeOp {
                module: $class,
                tla_name: $name,
                params: &[$($p),*],
                imp: NativeImpl::$kind($imp),
                signature: $sig,
                min_level: 0 $(+ $lvl)?,
            }, )*
        ];
    };
}

natives! {
    "Naturals" "Nat" () Strict naturals::nat, "public static tlc2.value.impl.Value tlc2.module.Naturals.Nat()";
    "Naturals" "+" (I, I) Strict naturals::plus, "public static tlc2.value.impl.IntValue tlc2.module.Naturals.Plus(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Naturals" "-" (I, I) Strict naturals::minus, "public static tlc2.value.impl.IntValue tlc2.module.Naturals.Minus(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Naturals" "*" (I, I) Strict naturals::times, "public static tlc2.value.impl.IntValue tlc2.module.Naturals.Times(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Naturals" "<" (V, V) Strict naturals::lt, "public static tlc2.value.IBoolValue tlc2.module.Naturals.LT(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Naturals" "\\leq" (V, V) Strict naturals::le, "public static tlc2.value.IBoolValue tlc2.module.Naturals.LE(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Naturals" ">" (V, V) Strict naturals::gt, "public static tlc2.value.IBoolValue tlc2.module.Naturals.GT(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Naturals" "\\geq" (V, V) Strict naturals::geq_naturals, "public static tlc2.value.IBoolValue tlc2.module.Naturals.GEQ(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Naturals" ".." (I, I) Strict naturals::dot_dot, "public static tlc2.value.impl.IntervalValue tlc2.module.Naturals.DotDot(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Naturals" "\\div" (I, I) Strict naturals::divide_naturals, "public static tlc2.value.impl.IntValue tlc2.module.Naturals.Divide(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Naturals" "%" (I, I) Strict naturals::modulo, "public static tlc2.value.impl.IntValue tlc2.module.Naturals.Mod(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Naturals" "^" (I, I) Strict naturals::expt, "public static tlc2.value.impl.IntValue tlc2.module.Naturals.Expt(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "Int" () Strict naturals::int, "public static tlc2.value.impl.Value tlc2.module.Integers.Int()";
    "Integers" "Nat" () Strict naturals::nat, "public static tlc2.value.impl.Value tlc2.module.Integers.Nat()";
    "Integers" "+" (I, I) Strict naturals::plus, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Plus(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "-" (I, I) Strict naturals::minus, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Minus(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "*" (I, I) Strict naturals::times, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Times(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "<" (V, V) Strict naturals::lt, "public static tlc2.value.IBoolValue tlc2.module.Integers.LT(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Integers" "\\leq" (V, V) Strict naturals::le, "public static tlc2.value.IBoolValue tlc2.module.Integers.LE(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Integers" ">" (V, V) Strict naturals::gt, "public static tlc2.value.impl.BoolValue tlc2.module.Integers.GT(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Integers" "\\geq" (V, V) Strict naturals::geq_integers, "public static tlc2.value.IBoolValue tlc2.module.Integers.GEQ(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Integers" ".." (I, I) Strict naturals::dot_dot, "public static tlc2.value.impl.IntervalValue tlc2.module.Integers.DotDot(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "-." (I) Strict naturals::neg, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Neg(tlc2.value.impl.IntValue)";
    "Integers" "\\div" (I, I) Strict naturals::divide_integers, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Divide(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "%" (I, I) Strict naturals::modulo, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Mod(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Integers" "^" (I, I) Strict naturals::expt, "public static tlc2.value.impl.IntValue tlc2.module.Integers.Expt(tlc2.value.impl.IntValue,tlc2.value.impl.IntValue)";
    "Randomization" "RandomSubset" (V, V) Strict randomization::random_subset, "public static tlc2.value.impl.Value tlc2.module.Randomization.RandomSubset(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Randomization" "RandomSetOfSubsets" (V, V, V) Strict randomization::random_set_of_subsets, "public static tlc2.value.impl.Value tlc2.module.Randomization.RandomSetOfSubsets(tlc2.value.impl.Value,tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Randomization" "RandomSubsetSet" (V, V, V) Strict randomization::random_subset_set, "public static tlc2.value.impl.Value tlc2.module.Randomization.RandomSubsetSet(tlc2.value.impl.Value,tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Sequences" "Seq" (V) Strict sequences::seq, "public static tlc2.value.impl.Value tlc2.module.Sequences.Seq(tlc2.value.impl.Value)";
    "Sequences" "Len" (V) Strict sequences::len, "public static tlc2.value.impl.IntValue tlc2.module.Sequences.Len(tlc2.value.impl.Value)";
    "Sequences" "Head" (V) Strict sequences::head, "public static tlc2.value.impl.Value tlc2.module.Sequences.Head(tlc2.value.impl.Value)";
    "Sequences" "Tail" (V) Strict sequences::tail, "public static tlc2.value.impl.Value tlc2.module.Sequences.Tail(tlc2.value.impl.Value)";
    "Sequences" "Append" (V, V) Strict sequences::append, "public static tlc2.value.impl.Value tlc2.module.Sequences.Append(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Sequences" "\\o" (V, V) Strict sequences::concat, "public static tlc2.value.impl.Value tlc2.module.Sequences.Concat(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Sequences" "SubSeq" (V, V, V) Strict sequences::sub_seq, "public static tlc2.value.impl.Value tlc2.module.Sequences.SubSeq(tlc2.value.impl.Value,tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Sequences" "SelectSeq" (V, V) Lazy sequences::select_seq, "public static tlc2.value.impl.Value tlc2.module.Sequences.SelectSeq(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "FiniteSets" "IsFiniteSet" (V) Strict finite_sets::is_finite_set, "public static tlc2.value.IBoolValue tlc2.module.FiniteSets.IsFiniteSet(tlc2.value.impl.Value)";
    "FiniteSets" "Cardinality" (V) Strict finite_sets::cardinality, "public static tlc2.value.impl.IntValue tlc2.module.FiniteSets.Cardinality(tlc2.value.impl.Value)";
    "TLC" "Print" (V, V) Strict tlc::print, "public static tlc2.value.impl.Value tlc2.module.TLC.Print(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "TLC" "PrintT" (V) Strict tlc::print_t, "public static tlc2.value.impl.Value tlc2.module.TLC.PrintT(tlc2.value.impl.Value)";
    "TLC" "ToString" (V) Strict tlc::to_string, "public static tlc2.value.impl.Value tlc2.module.TLC.ToString(tlc2.value.impl.Value)";
    "TLC" "Assert" (V, V) Strict tlc::assert, "public static tlc2.value.impl.Value tlc2.module.TLC.Assert(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "TLC" "Permutations" (V) Strict tlc::permutations, "public static tlc2.value.impl.Value tlc2.module.TLC.Permutations(tlc2.value.impl.Value)";
    "TLC" "SortSeq" (V, V) Lazy tlc::sort_seq, "public static tlc2.value.impl.Value tlc2.module.TLC.SortSeq(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "TLC" "RandomElement" (V) Strict tlc::random_element, "public static tlc2.value.impl.Value tlc2.module.TLC.RandomElement(tlc2.value.impl.Value)";
    "TLC" ":>" (V, V) Strict tlc::make_fcn, "public static tlc2.value.impl.Value tlc2.module.TLC.MakeFcn(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "TLC" "@@" (V, V) Strict tlc::combine_fcn, "public static tlc2.value.impl.Value tlc2.module.TLC.CombineFcn(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "TLC" "TLCGet" (V) Lazy tlc_get_set::tlc_get, "public static tlc2.value.impl.Value tlc2.module.TLCGetSet.TLCGetEval(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)", min_level 1;
    "TLC" "TLCSet" (V, V) Strict tlc_get_set::tlc_set, "public static tlc2.value.impl.Value tlc2.module.TLCGetSet.TLCSet(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "TLCExt" "AssertError" (V, V) Lazy tlc_ext::assert_error, "public static synchronized tlc2.value.impl.Value tlc2.module.TLCExt.assertError(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)";
    "TLCExt" "PickSuccessor" (V) Lazy tlc_ext::pick_successor, "public static synchronized tlc2.value.impl.Value tlc2.module.TLCExt.pickSuccessor(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)", min_level 2;
    "TLCExt" "TLCCache" (V, V) Lazy tlc_ext::tlc_eval2, "public static tlc2.value.impl.Value tlc2.module.TLCExt.tlcEval2(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)";
    "TLCExt" "TLCDefer" (V) Lazy tlc_ext::tlc_defer, "public static tlc2.value.impl.Value tlc2.module.TLCExt.tlcDefer(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)";
    "TLCExt" "CounterExample" () Lazy tlc_ext::counter_example, "public static tlc2.value.impl.Value tlc2.module.TLCExt.error(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel) throws java.io.IOException", min_level 1;
    "TLCExt" "Trace" () Lazy tlc_ext::get_trace, "public static tlc2.value.impl.TupleValue tlc2.module.TLCExt.getTrace(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel) throws java.io.IOException", min_level 1;
    "TLCExt" "ToTrace" (V) Strict tlc_ext::to_trace, "public static tlc2.value.impl.Value tlc2.module.TLCExt.lassoOrdinal(tlc2.value.impl.Value)";
    "TLCExt" "TLCEvalDefinition" (V) Lazy tlc_ext::tlc_def_by_name, "public static tlc2.value.impl.Value tlc2.module.TLCExt.tlcDefByName(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)";
    "TLCExt" "TLCNoOp" (V) Strict tlc_ext::tlc_no_op, "public static tlc2.value.impl.Value tlc2.module.TLCExt.tlcNoOp(tlc2.value.impl.Value)";
    "TLCExt" "TLCFP" (V) Strict tlc_ext::tlc_fingerprint, "public static synchronized tlc2.value.impl.IntValue tlc2.module.TLCExt.tlcFingerprint(tlc2.value.impl.Value)";
    "TLCExt" "TLCModelValue" (V) Strict tlc_ext::tlc_model_value, "public static synchronized tlc2.value.impl.Value tlc2.module.TLCExt.tlcModelValue(tlc2.value.impl.Value)";
    "TLCExt" "TLCGetOrDefault" (V, V) Strict tlc_ext::tlc_get_or_default, "public static tlc2.value.impl.Value tlc2.module.TLCExt.tlcGetOrDefault(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "_Possible" "_Counts" () Strict possible::counts, "public static tlc2.value.impl.Value tlc2.module._Possible.counts()", min_level 1;
    "AnySet" "ANY" () Strict any_set::any, "public static tlc2.value.impl.Value tlc2.module.AnySet.ANY()";
    "Bags" "EmptyBag" () Strict bags::empty_bag, "public static tlc2.value.impl.Value tlc2.module.Bags.EmptyBag()";
    "Bags" "IsABag" (V) Strict bags::is_a_bag, "public static tlc2.value.IBoolValue tlc2.module.Bags.IsABag(tlc2.value.impl.Value)";
    "Bags" "BagCardinality" (V) Strict bags::bag_cardinality, "public static tlc2.value.impl.IntValue tlc2.module.Bags.BagCardinality(tlc2.value.impl.Value)";
    "Bags" "BagIn" (V, V) Strict bags::bag_in, "public static tlc2.value.IBoolValue tlc2.module.Bags.BagIn(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Bags" "CopiesIn" (V, V) Strict bags::copies_in, "public static tlc2.value.impl.IntValue tlc2.module.Bags.CopiesIn(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Bags" "\\oplus" (V, V) Strict bags::bag_cup, "public static tlc2.value.impl.Value tlc2.module.Bags.BagCup(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Bags" "\\ominus" (V, V) Strict bags::bag_diff, "public static tlc2.value.impl.Value tlc2.module.Bags.BagDiff(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Bags" "BagUnion" (V) Strict bags::bag_union, "public static tlc2.value.impl.Value tlc2.module.Bags.BagUnion(tlc2.value.impl.Value)";
    "Bags" "\\sqsubseteq" (V, V) Strict bags::sq_subseteq, "public static tlc2.value.IBoolValue tlc2.module.Bags.SqSubseteq(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Bags" "BagOfAll" (V, V) Lazy bags::bag_of_all, "public static tlc2.value.impl.Value tlc2.module.Bags.BagOfAll(tlc2.value.impl.Value,tlc2.value.impl.Value)";
    "Bags" "BagToSet" (V) Strict bags::bag_to_set, "public static tlc2.value.impl.Value tlc2.module.Bags.BagToSet(tlc2.value.impl.Value)";
    "Bags" "SetToBag" (V) Strict bags::set_to_bag, "public static tlc2.value.impl.Value tlc2.module.Bags.SetToBag(tlc2.value.impl.Value)";
    "TLC" "Any" () Strict any_set::any, "public static tlc2.value.impl.Value tlc2.module.TLC.Any()";
    "TLC" "TLCEval" (V) Lazy tlc_eval::tlc_eval, "public static tlc2.value.impl.Value tlc2.module.TLCEval.tlcEval(tlc2.tool.impl.Tool,tla2sany.semantic.ExprOrOpArgNode[],tlc2.util.Context,tlc2.tool.TLCState,tlc2.tool.TLCState,int,tlc2.tool.coverage.CostModel)";
    "_TLCTrace" "_TLCTraceSerialize" (V, S) Strict tlc_trace::serialize, "public static final tlc2.value.IValue tlc2.module._TLCTrace.ioSerialize(tlc2.value.IValue,tlc2.value.impl.StringValue) throws java.io.IOException";
    "_TLCTrace" "_TLCTraceDeserialize" (S) Strict tlc_trace::deserialize, "public static final tlc2.value.IValue tlc2.module._TLCTrace.ioDeserialize(tlc2.value.impl.StringValue) throws java.io.IOException";
    "Json" "ToJson" (V) Strict json::to_json, "public static tlc2.value.impl.StringValue tlc2.module.Json.toJson(tlc2.value.IValue) throws java.io.IOException";
    "Json" "ToJsonArray" (V) Strict json::to_json_array, "public static tlc2.value.impl.StringValue tlc2.module.Json.toJsonArray(tlc2.value.IValue) throws java.io.IOException";
    "Json" "ToJsonObject" (V) Strict json::to_json_object, "public static tlc2.value.impl.StringValue tlc2.module.Json.toJsonObject(tlc2.value.IValue) throws java.io.IOException";
    "Json" "JsonSerialize" (S, V) Strict json::serialize, "public static synchronized tlc2.value.impl.BoolValue tlc2.module.Json.serialize(tlc2.value.impl.StringValue,tlc2.value.impl.Value) throws java.io.IOException";
    "Json" "JsonDeserialize" (S) Strict json::deserialize, "public static tlc2.value.IValue tlc2.module.Json.deserialize(tlc2.value.impl.StringValue) throws java.io.IOException";
    "Json" "ndJsonSerialize" (S, V) Strict json::nd_serialize, "public static synchronized tlc2.value.impl.BoolValue tlc2.module.Json.ndSerialize(tlc2.value.impl.StringValue,tlc2.value.impl.Value) throws java.io.IOException";
    "Json" "ndJsonDeserialize" (S) Strict json::nd_deserialize, "public static tlc2.value.IValue tlc2.module.Json.ndDeserialize(tlc2.value.impl.StringValue) throws java.io.IOException";
}

/// The Java override `processModuleOverrides` binds to `module!tla_name`, if any. A
/// definition with no entry here is an ordinary TLA+ definition, evaluated from its body,
/// whatever the module it lives in is named.
pub(crate) fn java_override(module: &str, tla_name: &str) -> Option<&'static JavaOverride> {
    JAVA_OVERRIDES.iter().find(|o| o.module == module && o.tla_name == tla_name)
}

impl NativeId {
    pub(crate) fn of_module(module: &str, tla_name: &str) -> Option<NativeId> {
        REGISTRY.iter().position(|op| op.module == module && op.tla_name == tla_name).map(|i| NativeId::new(i as u16))
    }

    pub(crate) fn op(self) -> &'static NativeOp {
        &REGISTRY[self.index()]
    }
}

/// Whether this native receives its arguments evaluated.
pub(crate) fn imp(id: NativeId) -> NativeImpl {
    id.op().imp
}

/// The Java method's parameter count.
pub(crate) fn arity(id: NativeId) -> usize {
    id.op().params.len()
}

/// `EvaluatingValue.getMinLevel()` / `MethodValue.getMinLevel()`.
pub(crate) fn min_level(id: NativeId) -> u8 {
    id.op().min_level
}

/// `EvaluatingValue.eval`'s `catch (Throwable e)` (`EvaluatingValue.java:92-95`): where
/// `MethodValue` lets an `EvalException` the method raised on purpose through, an
/// `@Evaluation` override wraps *every* failure, so even `TLCGet(1) was undefined` reaches
/// the spec inside `TLC_MODULE_VALUE_JAVA_METHOD_OVERRIDE`.
pub(crate) fn wrap_evaluating(ev: &Ev<'_>, module: &str, tla_name: &str, e: EvalError) -> EvalError {
    use crate::error::EvalErrorKind::{StackOverflow, Unimplemented};
    if matches!(e.kind, Unimplemented | StackOverflow) {
        return e;
    }
    let signature = NativeId::of_module(module, tla_name).expect("a registered native").op().signature;
    override_failed(ev, signature, &e.message)
}

/// [`wrap`] for an override tlars registers as `Lazy` because the Java method takes an
/// operator: the dispatcher hands it the argument expressions instead of calling [`apply`],
/// so the method body runs `MethodValue.eval`'s catch itself.
pub(crate) fn wrap_method(ev: &Ev<'_>, module: &str, tla_name: &str, e: EvalError) -> EvalError {
    let op = NativeId::of_module(module, tla_name).expect("a registered native").op();
    wrap(ev, op, e)
}

/// `MethodValue.eval(args)`: the arguments are cast to the method's parameter types first.
/// When several arguments fail the cast, TLC reports the last one: the recorded cases with two
/// ill-typed arguments (`Integers.Minus`, `Times`, `DotDot`) all name the second. That order
/// comes from the spreader handle the JVM builds (`MethodValue.java:65`), not from TLC's
/// source, so it is taken from those recordings.
pub(crate) fn apply(ev: &mut Ev<'_>, id: NativeId, args: &[Value]) -> EvalResult<Value> {
    let op = id.op();
    for (arg, param) in args.iter().zip(op.params).rev() {
        if let Some(to) = param.mismatch(arg) {
            // `MethodHandle.invoke`'s own `asType` cast, whose message is shorter than the
            // `ClassCastException` of a cast written in Java.
            let cause = format!("Cannot cast tlc2.value.impl.{} to tlc2.value.impl.{to}", arg.java_class());
            return Err(override_failed(ev, op.signature, &cause));
        }
    }
    match op.imp {
        NativeImpl::Strict(f) => f(ev, args).map_err(|e| wrap(ev, op, e)),
        NativeImpl::Lazy(_) => unreachable!("lazy natives are applied with their argument expressions"),
    }
}

/// `MethodValue.eval`'s catch (`MethodValue.java:147-169`): an `EvalException` the method
/// raised on purpose passes through, and anything else is rewrapped as
/// `TLC_MODULE_VALUE_JAVA_METHOD_OVERRIDE` naming the Java method. A construct tlars does
/// not implement is not one of TLC's failures, so it is not wrapped either.
fn wrap(ev: &Ev<'_>, op: &NativeOp, e: EvalError) -> EvalError {
    use crate::error::EvalErrorKind::{Eval, StackOverflow, Unimplemented};
    if matches!(e.kind, Eval | Unimplemented | StackOverflow) {
        return e;
    }
    override_failed(ev, op.signature, &e.message)
}

/// `Assert.fail(TLC_MODULE_VALUE_JAVA_METHOD_OVERRIDE, new String[] { method, cause })`,
/// which keeps both parameters for `printTLCRuntimeException`.
fn override_failed(ev: &Ev<'_>, signature: &str, cause: &str) -> EvalError {
    let ec = tlars_msg::Ec::TLC_MODULE_VALUE_JAVA_METHOD_OVERRIDE;
    EvalError::runtime(ec, ev.out().text(ec, &[signature, cause])).with_params(vec![signature.to_string(), cause.to_string()])
}

#[cfg(test)]
mod tests {
    use super::{JAVA_OVERRIDES, REGISTRY, java_override, java_overrides::OverrideKind};

    /// Every native stands for a Java override TLC really has, with the same `minLevel` and,
    /// where TLC wraps the method in a `MethodValue`, the same parameter count. A native for
    /// an operator TLC evaluates from its TLA+ body would be a parity bug that no corpus case
    /// need cover.
    #[test]
    fn every_native_mirrors_a_java_override() {
        for op in REGISTRY {
            let o = java_override(op.module, op.tla_name)
                .unwrap_or_else(|| panic!("{}!{} is a native but TLC has no override for it", op.module, op.tla_name));
            assert_eq!(op.min_level, o.min_level, "{}!{} minLevel", op.module, op.tla_name);
            if o.kind == OverrideKind::Method {
                assert_eq!(op.params.len(), usize::from(o.params), "{}!{} arity of {}", op.module, op.tla_name, o.java);
            }
        }
    }

    /// The generated table is keyed by `(module, tla_name)`, so a repeated key would make
    /// `java_override` pick by position.
    #[test]
    fn java_overrides_are_unique() {
        for (i, o) in JAVA_OVERRIDES.iter().enumerate() {
            let first = JAVA_OVERRIDES.iter().position(|p| (p.module, p.tla_name) == (o.module, o.tla_name));
            assert_eq!(first, Some(i), "{}!{} appears twice", o.module, o.tla_name);
        }
    }
}
