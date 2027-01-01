//! The frozen `Tool`: everything SpecProcessor and the `Tool` constructor computed, shared
//! read-only by every worker (`Arc<Tool>`). Per-worker state lives in `WorkerLocals`.

use crate::actions::{Action, ActionId};
use crate::ctx::Ctx;
use crate::eval::{Ev, WorkerLocals};
use crate::fp64::Fp64;
use crate::globals::TlcGlobals;
use crate::spec::Bindings;
use crate::state::VarTable;
use crate::symmetry::MvPerm;
use crate::value::{ModelValue, Value};
use std::marker::PhantomData;
use std::sync::Arc;
use tlars_msg::Report;
use tlars_sany::Atom;
use tlars_sany::graph::{ExprId, OpDefId, SemanticGraph};

/// Kinds of named checks; an id of one kind cannot be passed where another is expected.
#[derive(Clone, Copy, Debug)]
pub enum Invariant {}
#[derive(Clone, Copy, Debug)]
pub enum ImpliedInit {}
#[derive(Clone, Copy, Debug)]
pub enum ImpliedAction {}

#[derive(Debug)]
pub struct CheckId<K>(u32, PhantomData<K>);

impl<K> Clone for CheckId<K> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<K> Copy for CheckId<K> {}

impl<K> CheckId<K> {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// An INVARIANT / implied property / constraint: its cfg name, expression and context.
pub(crate) struct NamedCheck {
    /// The `Action`'s name: the cfg name, which `TLCGet("spec")` reports.
    pub(crate) name: Atom,
    /// The name a violation message prints. For a check the cfg names directly it is that
    /// name; for one a PROPERTY conjunct yields it is whatever `processConfigProps` passed
    /// down, often the conjunct's `toString()`, its location.
    pub(crate) shown: Arc<str>,
    pub(crate) expr: ExprId,
    pub(crate) ctx: Ctx,
    /// The definition the cfg named, when there was one. `TLCGet("spec")` reports a
    /// constraint as its `OpDefNode`, so it prints the whole definition's location rather
    /// than the body's (`TLCGetSet.constraint2Value`).
    pub(crate) op_def: Option<OpDefId>,
    /// `Action.isInternal()`: a `-inv` or `-invlevel` invariant, which coverage leaves out.
    pub(crate) internal: bool,
    /// The substitution nodes `Specs.addSubsts` wrapped a PROPERTY's conjunct in, outermost
    /// first. `ctx` holds their substitutions already.
    pub(crate) wraps: Box<[ExprId]>,
}

impl NamedCheck {
    /// `Action.pred`: the outermost wrapper, or the predicate itself without one.
    pub(crate) fn located_at(&self) -> ExprId {
        self.wraps.first().copied().unwrap_or(self.expr)
    }
}

/// The post-condition of one cfg `_POSSIBLE` predicate (`PossibleAction`). The constraint that
/// witnesses the predicate is among the tool's constraints.
pub(crate) struct PossibleCheck {
    /// The user predicate's name.
    pub(crate) name: Atom,
    /// `getPred()`: the user predicate's body, whose location the message reports.
    pub(crate) predicate: ExprId,
    /// `pred`: the generated `_CheckName("<name>")`, which is what is evaluated.
    pub(crate) check: ExprId,
}

/// The cfg ALIAS: the definition body `getAliasSpec()` returns, or the framed message of
/// the `Assert.fail` it raises instead.
pub(crate) struct AliasSpec {
    pub(crate) body: Result<ExprId, String>,
    /// `TLCExt!Trace`, which `evalAlias` binds to the behaviour printed so far when the
    /// module is in scope.
    pub(crate) trace_symbol: Option<tlars_sany::graph::SymbolRef>,
}

/// `Spec.getCounterExampleDef()` (`Spec.java:337-356`): what `defns` holds for
/// `CounterExample`, which decides whether the counterexample is bound at all.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterExampleDef {
    /// `defns.get("CounterExample") == null`: not used anywhere in the spec, so the
    /// POSTCONDITIONs are checked with an empty context.
    Absent,
    /// The `EvaluatingValue` of `TLCExt!CounterExample`, whose `getOpDef()` is the name the
    /// counterexample is bound to while the POSTCONDITIONs are checked.
    Evaluating(OpDefId),
    /// Anything else under that name, a definition of the spec's own among them:
    /// `Assert.fail(EC.GENERAL)`, whatever the cfg asks for.
    NotEvaluating,
}

/// `TLCExt!TLCCache`'s `HashMap<Value, Value>` per expression node, which TLC keeps as a tool
/// object on the node (`expr.setToolObject`). Each entry holds the key's `Value.hashCode()`
/// so that a lookup compares only the keys a `HashMap` would.
pub(crate) type TlcCaches = tlars_java::sync::Mutex<std::collections::BTreeMap<ExprId, Vec<(i32, Value, Value)>>>;

/// Temporal part handed to the liveness checker (`Liveness.parseLiveness` input).
pub struct Temporal {
    pub fairness: Box<[(ExprId, Ctx)]>,
    /// `getImpliedTemporals()`: the PROPERTY conjuncts of temporal level, in cfg order.
    pub properties: Box<[TemporalCheck]>,
    /// The cfg's SPECIFICATION and the location of its definition, which
    /// `printStutteringCounterExampleWarning` names; `None` when the cfg has none.
    pub spec: Option<(String, String)>,
}

/// One implied temporal formula. Its `Action` is named after the cfg PROPERTY it came from,
/// which is what `findViolatedProperties` reports (`getNameOfDefault`).
pub struct TemporalCheck {
    pub name: Atom,
    /// `impliedTemporalNames`, which TLC records but does not print.
    pub shown: Arc<str>,
    pub expr: ExprId,
    pub ctx: Ctx,
}

pub struct Tool {
    pub(crate) graph: Arc<SemanticGraph>,
    /// `BuiltInOPs.getOpCode(name)` of every definition, by `OpDefId`, so an application does
    /// not look its operator's name up each time.
    pub(crate) builtins: Box<[Option<crate::eval::expr::Builtin>]>,
    pub(crate) bindings: Bindings,
    pub(crate) vars: VarTable,
    pub(crate) init_actions: Box<[Action]>,
    pub(crate) actions: Box<[Action]>,
    pub(crate) invariants: Box<[NamedCheck]>,
    pub(crate) implied_inits: Box<[NamedCheck]>,
    pub(crate) implied_actions: Box<[NamedCheck]>,
    pub(crate) model_constraints: Box<[NamedCheck]>,
    pub(crate) action_constraints: Box<[NamedCheck]>,
    pub(crate) view: Option<NamedCheck>,
    /// `SpecProcessor.rlReward`: the body of the cfg's `_RL_REWARD` definition, which the
    /// `sched=rl` simulator scores its steps with.
    pub(crate) rl_reward: Option<ExprId>,
    /// `SpecProcessor.periodic`: the body of the cfg's `_PERIODIC` definition, which the
    /// simulator's progress thread evaluates after each report.
    pub(crate) periodic: Option<ExprId>,
    /// `Spec.hasAlias()` plus what `Spec.getAliasSpec()` would return. TLC resolves the
    /// name every time it prints a trace state, so a name it cannot resolve is reported per
    /// state as `_ALIASEvalError` rather than at startup.
    pub(crate) alias: Option<AliasSpec>,
    /// `Spec.getPostConditionSpecs()`, resolved here because the lookups and the arity
    /// checks are pure. TLC runs them when the search ends, so a bad name is reported after
    /// the search, not at startup: [`Tool::postcondition_error`] holds that message.
    pub(crate) postconditions: Box<[NamedCheck]>,
    /// `-postCondition` and `-dumpTrace`, which `getPostConditionSpecs()` puts first.
    pub(crate) cli_postconditions: Box<[NamedCheck]>,
    /// The cfg's `_POSSIBLE` predicates, in cfg order. They are checked ahead of
    /// `postconditions`, as `getPostConditionSpecs()` orders them.
    pub(crate) possible: Box<[PossibleCheck]>,
    /// The `Assert.fail` that `getPostConditionSpecs` raises on the first name it cannot
    /// resolve. It leaves TLC with no postconditions at all, and no `checkPostCondition*`
    /// catches it, so each caller handles it where TLC does.
    pub(crate) postcondition_error: Option<crate::error::EvalError>,
    /// What `getCounterExampleDef()` finds, which every
    /// `checkPostConditionWithCounterExample` asks for before it looks at the
    /// POSTCONDITIONs.
    pub(crate) counter_example: CounterExampleDef,
    /// Closed permutation group of SYMMETRY (`MVPerms`), empty if none.
    pub(crate) symmetry: Box<[MvPerm]>,
    /// [`crate::symmetry::moves_only_untyped`] of the group, which lets a set-valued
    /// variable be compared without building its permutations.
    pub(crate) symmetry_keeps_shapes: bool,
    pub(crate) temporal: Temporal,
    pub(crate) fp64: Fp64,
    /// What fingerprinting each string adds, by token, for the strings interned when the
    /// first one was fingerprinted. A string interned later is encoded again each time.
    pub(crate) string_extensions: std::sync::OnceLock<Box<[crate::fp64::Extension]>>,
    pub(crate) globals: TlcGlobals,
    pub(crate) tlc_caches: TlcCaches,
    /// `ModelValue.mvs`, in creation order (cfg first).
    pub(crate) model_values: Box<[ModelValue]>,
    /// What `ModelValue.add` created past the cfg's own, which is `TLCExt!TLCModelValue`.
    /// `mvTable` is one table in TLC, but the cfg's half is frozen before anything can
    /// evaluate, and only that half sizes the SYMMETRY permutations.
    pub(crate) added_model_values: tlars_java::sync::Mutex<Vec<ModelValue>>,
    /// `TLCSet`'s registers, which live in TLC's worker threads and so outlast any one
    /// `WorkerLocals` (`effects::Registers`).
    pub(crate) registers: tlars_java::sync::Mutex<crate::effects::Registers>,
    /// The main thread's `RandomEnumerableValues.RANDOMS`, once an evaluation that processes
    /// the spec has drawn from it ([`Tool::at_start_up`]).
    pub(crate) start_up_random: tlars_java::sync::Mutex<Option<crate::effects::StateRandom>>,
    /// Under `-dfid`, no worker exists yet: `DFIDModelChecker.workers[0]` is null until the
    /// first level starts one, so there are no registers to read.
    pub(crate) dfid_no_worker: std::sync::atomic::AtomicBool,
    /// `TLCEval`'s tool objects: `arg.setToolObject(tool.getId(), eval)` for a constant
    /// argument evaluated with an empty context (`TLCEval.tlcEvalConst`). The tool objects
    /// `SpecProcessor` writes are in [`Bindings`], which is frozen with the `Tool`; this is
    /// the one slot a *run* writes, so it needs interior mutability. TLC guards its tool
    /// objects here with a single static `ReadWriteLock`, which this one mutex is. The lock
    /// is never held across an evaluation: Java's write lock is reentrant, so a nested
    /// `TLCEval` reacquires it, and a plain mutex gets the same per-expression value by
    /// releasing first.
    pub(crate) tlc_eval_values: tlars_java::sync::Mutex<std::collections::BTreeMap<ExprId, crate::value::Value>>,
    /// What `TLCSet("-Dkey", v)` wrote, newest last. TLC calls `System.setProperty`, a JVM
    /// global; tlars keeps it per run, so two runs in one process cannot see each other's.
    pub(crate) set_properties: tlars_java::sync::Mutex<Vec<(String, String)>>,
    /// `System.in`: `TLCSet("pause", TRUE)` reads one byte from it under the lock TLC takes
    /// on the state queue, so one paused worker at a time prompts and waits.
    pub(crate) stdin: tlars_java::sync::Mutex<Box<dyn std::io::Read + Send>>,
    /// `TLCGlobals.mainChecker` as `TLCGet`/`TLCSet` use it, set once by the checker. Unset
    /// until then, which is TLC's `null`.
    pub(crate) main_checker: std::sync::OnceLock<Arc<dyn crate::effects::MainChecker>>,
    /// `TLCGlobals.simulator`, set once by the simulator, with the `TLCGet("config")` record
    /// its constructor built.
    pub(crate) simulator: std::sync::OnceLock<(Arc<dyn crate::effects::Simulator>, crate::value::Value)>,
    /// `getNextStateSpec()`: the cfg's next-state relation before it is split into actions,
    /// which `getPrimedLocs` walks.
    pub(crate) next_state_spec: Option<(ExprId, crate::ctx::Ctx)>,
    /// The `CostModel`s `CostModelCreator.create` gives the actions under `-coverage`.
    pub(crate) coverage: Option<crate::coverage::CostModel>,
    /// The names `defns` binds to something, sorted: what `Defns.get` finds.
    pub(crate) defined_names: Box<[Atom]>,
    /// `TLC.recorder`: the error trace as printed, for the trace-exploration spec.
    pub(crate) error_trace: crate::error_trace::ErrorTraceRecorder,
}

impl Tool {
    /// A worker's view of the tool. `out` is where `Print`, warnings and evaluation-time
    /// messages go.
    pub fn ev<'t>(&'t self, locals: &'t mut WorkerLocals, out: &'t dyn Report) -> Ev<'t> {
        Ev::new(self, locals, out)
    }
    /// Whether the run's checker is a `ModelChecker`, whose threads re-seed their random
    /// stream for each state they expand.
    pub(crate) fn random_is_per_state(&self) -> bool {
        matches!(self.globals.run_mode, crate::globals::RunMode::ModelCheck)
    }
    /// The locals of the thread that runs the checker. A stream that [`Tool::at_start_up`]
    /// began goes on, and as TLC created it before the checker, no state re-seeds it.
    pub fn main_thread_locals(&self) -> WorkerLocals {
        let mut locals = match self.random_is_per_state() {
            true => WorkerLocals::new(0, self.globals.seed),
            false => WorkerLocals::with_plain_random(0, self.globals.seed),
        };
        if let Some(random) = self.start_up_random.lock().clone() {
            locals.effects.set_random(random);
        }
        locals
    }
    /// Evaluates on the main thread while the spec is processed, when `TLCGlobals.mainChecker`
    /// is still null: every draw comes from one stream, which the checker then inherits.
    pub(crate) fn at_start_up<T>(&self, out: &dyn Report, f: impl FnOnce(&mut Ev<'_>) -> T) -> T {
        let mut locals = WorkerLocals::with_plain_random(0, self.globals.seed);
        if let Some(random) = self.start_up_random.lock().clone() {
            locals.effects.set_random(random);
        }
        let result = f(&mut self.ev(&mut locals, out));
        if locals.effects.random.has_drawn() {
            *self.start_up_random.lock() = Some(locals.effects.random);
        }
        result
    }

    pub fn graph(&self) -> &SemanticGraph {
        &self.graph
    }
    /// Whether `-coverage` built a `CostModel`.
    pub fn has_coverage(&self) -> bool {
        self.coverage.is_some()
    }
    /// `CostModelCreator.report(tool, startTime)`: the coverage statistics (2201 to 2202),
    /// with the overhead note when the run took over five minutes.
    pub fn report_coverage(&self, out: &dyn Report, overhead: bool) {
        if let Some(model) = &self.coverage {
            model.report(self, out, overhead);
        }
    }
    pub fn globals(&self) -> &TlcGlobals {
        &self.globals
    }
    /// `TLCGlobals.mainChecker = this`: the checker publishes itself for `TLCGet`/`TLCSet`.
    pub fn attach_main_checker(&self, checker: Arc<dyn crate::effects::MainChecker>) {
        let _ = self.main_checker.set(checker);
    }
    pub(crate) fn main_checker(&self) -> Option<&dyn crate::effects::MainChecker> {
        self.main_checker.get().map(|c| &**c)
    }
    /// `TLCGlobals.simulator = simulator`, with `createConfig()`'s record built here, as the
    /// simulator's constructor does, so its strings are interned before anything runs.
    pub fn attach_simulator(&self, simulator: Arc<dyn crate::effects::Simulator>, config: &crate::effects::SimulatorConfig) {
        let record = crate::modules::tlc_get_set::simulator_config(self, config);
        let _ = self.simulator.set((simulator, record));
    }
    pub(crate) fn simulator(&self) -> Option<&dyn crate::effects::Simulator> {
        self.simulator.get().map(|(s, _)| &**s)
    }
    pub(crate) fn simulator_config(&self) -> Option<&crate::value::Value> {
        self.simulator.get().map(|(_, c)| c)
    }
    /// `System.getProperty(name)`: what `TLCSet` wrote last, else the CLI's `-D` option.
    pub(crate) fn property(&self, name: &str) -> Option<String> {
        let set = self.set_properties.lock();
        if let Some((_, v)) = set.iter().rev().find(|(k, _)| k == name) {
            return Some(v.clone());
        }
        self.globals.properties.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }
    /// `Boolean.getBoolean(name)`: true only for a property that reads `true`, in any case.
    pub(crate) fn property_is_true(&self, name: &str) -> bool {
        self.property(name).is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }
    /// `(HashMap<Value, Value>) expr.getToolObject(tool.getId())` for `TLCExt!TLCCache`: the
    /// entry whose stored hash and key match, if any (`HashMap.get`). The value's own hash
    /// decides which entries `equals` is called on, which is why a key of another kind never
    /// raises a comparison error.
    pub(crate) fn tlc_cache_get(&self, expr: ExprId, hash: i32) -> Vec<(Value, Value)> {
        let caches = self.tlc_caches.lock();
        match caches.get(&expr) {
            None => Vec::new(),
            Some(entries) => entries.iter().filter(|(h, _, _)| *h == hash).map(|(_, k, v)| (k.clone(), v.clone())).collect(),
        }
    }
    /// `cache.put(key, value)`, allocating the map on the node the way `setToolObject` does.
    pub(crate) fn tlc_cache_put(&self, expr: ExprId, key: Value, hash: i32, value: Value) {
        let mut caches = self.tlc_caches.lock();
        caches.entry(expr).or_default().push((hash, key, value));
    }
    /// `Spec.getCounterExampleDef()`'s `OpDefNode`: the definition a counterexample is bound
    /// to, if `TLCExt!CounterExample`'s Java override is the one under that name.
    /// Whether `TLCExt!CounterExample` appears in the spec, so that a POSTCONDITION is
    /// evaluated with a counterexample bound.
    pub fn uses_counter_example(&self) -> bool {
        self.counter_example != CounterExampleDef::Absent
    }
    pub(crate) fn counter_example_def(&self) -> Option<OpDefId> {
        match self.counter_example {
            CounterExampleDef::Evaluating(d) => Some(d),
            CounterExampleDef::Absent | CounterExampleDef::NotEvaluating => None,
        }
    }
    /// `ModelValue.add(str)` (`ModelValue.java:109-124`): the model value of that name, which
    /// is created with the next creation index when the table has none. `None` is the
    /// `count > Short.MAX_VALUE` refusal of `ModelValue`'s constructor.
    pub(crate) fn add_model_value(&self, name: Atom, text: &str) -> Option<ModelValue> {
        if let Some(mv) = self.model_values.iter().find(|mv| mv.name == name) {
            return Some(*mv);
        }
        let mut added = self.added_model_values.lock();
        if let Some(mv) = added.iter().find(|mv| mv.name == name) {
            return Some(*mv);
        }
        let count = self.model_values.len() + added.len();
        if count > i16::MAX as usize {
            return None;
        }
        let mv = ModelValue::new(name, count as u16, text);
        added.push(mv);
        Some(mv)
    }
    /// `new DFIDWorker(..)` for a level of `-dfid`: a new `IdThread`, whose registers start
    /// empty, and which `workers[0]` holds from then on.
    pub fn start_dfid_worker(&self) {
        *self.registers.lock() = crate::effects::Registers::default();
        self.dfid_no_worker.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    /// `ModelValue.mvs` after `setValues()`: every model value of the run, by creation index.
    pub(crate) fn all_model_values(&self) -> Vec<ModelValue> {
        let mut all = self.model_values.to_vec();
        all.extend(self.added_model_values.lock().iter().copied());
        all
    }
    /// `getSpecProcessor().getDefns().get(name) != null`.
    pub fn defines(&self, name: &str) -> bool {
        self.graph.interner().interned(name).is_some_and(|a| self.defined_names.binary_search(&a).is_ok())
    }
    /// The recorded error trace (`recorder.getMCErrorTrace()`).
    pub fn error_trace(&self) -> Option<crate::error_trace::McError> {
        self.error_trace.take()
    }
    /// `TLCState.Empty.getVarsAsStrings()`: the variables in `vars[]` order.
    pub fn var_names(&self) -> Vec<String> {
        self.vars.names.iter().map(|&n| self.graph.interner().text(n).to_string()).collect()
    }
    /// `ModelValue.mvs[index]`: the model value with that creation index, counting the ones
    /// `ModelValue.add` made during the run.
    pub(crate) fn model_value_at(&self, index: i16) -> Option<ModelValue> {
        let index = usize::try_from(index).ok()?;
        match self.model_values.get(index) {
            Some(mv) => Some(*mv),
            None => {
                let added = self.added_model_values.lock();
                added.get(index - self.model_values.len()).copied()
            }
        }
    }

    /// `ModelValue.mvs.length`, which an out-of-bounds read reports.
    pub(crate) fn model_value_count(&self) -> usize {
        self.model_values.len() + self.added_model_values.lock().len()
    }

    /// `System.setProperty(name, value)`.
    pub(crate) fn set_property(&self, name: &str, value: String) {
        let mut set = self.set_properties.lock();
        match set.iter_mut().find(|(k, _)| k == name) {
            Some(slot) => slot.1 = value,
            None => set.push((name.to_string(), value)),
        }
    }
    /// Next-state actions in split order (= successor generation order).
    pub fn actions(&self) -> &[Action] {
        &self.actions
    }
    pub fn action(&self, id: ActionId) -> &Action {
        &self.actions[id.index()]
    }
    pub(crate) fn init_actions(&self) -> &[Action] {
        &self.init_actions
    }
    /// Whether the cfg names a `_PERIODIC`.
    pub fn has_periodic(&self) -> bool {
        self.periodic.is_some()
    }
    /// Whether a postcondition check has anything to check: a POSTCONDITION or a
    /// `_POSSIBLE` property. Without one, `checkPostConditionWithCounterExample` returns
    /// before it reads the counterexample.
    pub fn has_postconditions(&self) -> bool {
        !self.postconditions.is_empty() || !self.cli_postconditions.is_empty() || !self.possible.is_empty()
    }
    /// `getInitStateSpec().size()`.
    pub fn init_predicate_count(&self) -> usize {
        self.init_actions.len()
    }
    pub(crate) fn vars(&self) -> &VarTable {
        &self.vars
    }
    /// Whether INIT (or SPECIFICATION) gave any initial predicate.
    pub fn has_init_predicates(&self) -> bool {
        !self.init_actions.is_empty()
    }
    pub fn var_count(&self) -> usize {
        self.vars.decls.len()
    }
    pub fn invariants(&self) -> impl Iterator<Item = CheckId<Invariant>> + use<> {
        (0..self.invariants.len() as u32).map(|i| CheckId(i, PhantomData))
    }
    pub fn implied_inits(&self) -> impl Iterator<Item = CheckId<ImpliedInit>> + use<> {
        (0..self.implied_inits.len() as u32).map(|i| CheckId(i, PhantomData))
    }
    pub fn implied_actions(&self) -> impl Iterator<Item = CheckId<ImpliedAction>> + use<> {
        (0..self.implied_actions.len() as u32).map(|i| CheckId(i, PhantomData))
    }
    pub fn invariant_name(&self, id: CheckId<Invariant>) -> &str {
        &self.invariants[id.0 as usize].shown
    }
    pub fn implied_init_name(&self, id: CheckId<ImpliedInit>) -> &str {
        &self.implied_inits[id.0 as usize].shown
    }
    pub fn implied_action_name(&self, id: CheckId<ImpliedAction>) -> &str {
        &self.implied_actions[id.0 as usize].shown
    }
    /// `!livenessIsTrue()`: only a temporal PROPERTY turns liveness checking on; fairness
    /// alone is never checked (`Spec.java:358-360`).
    pub fn has_liveness(&self) -> bool {
        !self.temporal.properties.is_empty()
    }
    pub fn temporal(&self) -> &Temporal {
        &self.temporal
    }
    /// `Spec.hasAlias()`.
    pub fn has_alias(&self) -> bool {
        self.alias.is_some()
    }
    pub fn has_symmetry(&self) -> bool {
        !self.symmetry.is_empty()
    }
}
