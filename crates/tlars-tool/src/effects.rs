//! The one effect channel (grafted from candidate 3's `EvalCx`/`World`).
//!
//! Everything an evaluation can observe or change outside its arguments goes through
//! [`Effects`]: the RandomElement RNG, `TLCSet`/`TLCGet` registers, run counters read by
//! `TLCGet("distinct")` and friends, runtime string interning, the clock, and `Print`
//! notices. A native that touches the world must call a method here, so a new native
//! cannot silently break determinism, and the future in-order commit scheduler (DESIGN.md,
//! M6) has exactly one place to journal speculative effects.

use crate::fp64::Fp;
use crate::state::State;
use crate::value::Value;
use tlars_java::JavaRandom;

/// `RandomEnumerableValues.TLCStateRandom` (`RandomEnumerableValues.java:127-165`).
///
/// - Init generation (`IdThread.getCurrentState() == null`): the stream seeded with the
///   run seed, never re-seeded.
/// - Next-state generation: on the first draw for a new parent, `setSeed(fp(parent) ^ seed)`;
///   later draws for the same parent continue the stream, so
///   `x' = RandomElement(0..2) /\ y' = RandomElement(0..2)` gives two draws.
/// - Trace replay (`Tool.getState(fp, s)` calls `IdThread.setCurrentState(s)`): the same
///   rule, so replay regenerates the same choices without any snapshot/restore.
///
/// Only a `ModelChecker` gets this stream. Under the simulator or the DFID checker each
/// thread draws from `DefaultRandom`, a plain `Random` seeded with the run seed and never
/// re-seeded (`RandomEnumerableValues.java:93-104`): that is `per_state == false`. So does a
/// main thread that first draws while the spec is processed, before there is a checker.
#[derive(Clone)]
pub(crate) struct StateRandom {
    run_seed: i64,
    rng: JavaRandom,
    /// `TLCStateRandom.state`, compared by identity ([`State::is_same_object`]).
    seeded_for: Option<State>,
    per_state: bool,
    /// The thread's `RANDOMS` holds a stream: TLC creates it at the first draw.
    drawn: bool,
}

impl StateRandom {
    pub(crate) fn new(run_seed: i64, per_state: bool) -> Self {
        StateRandom { run_seed, rng: JavaRandom::new(run_seed), seeded_for: None, per_state, drawn: false }
    }

    pub(crate) fn has_drawn(&self) -> bool {
        self.drawn
    }

    /// `initialize()`: `parent == None` during init generation.
    pub(crate) fn for_draw(&mut self, parent: Option<&CurrentState>) -> &mut JavaRandom {
        self.drawn = true;
        if let Some(parent) = parent
            && self.per_state
            && !self.seeded_for.as_ref().is_some_and(|s| s.is_same_object(&parent.state))
        {
            self.rng.set_seed(parent.fp.raw() as i64 ^ self.run_seed);
            self.seeded_for = Some(parent.state.clone());
        }
        &mut self.rng
    }
}

/// `TLCGlobals.mainChecker`, as `TLCGet`/`TLCSet` use it: the live counters of the run plus
/// the one write, `stop()`. The checker implements it; the evaluator only calls through it.
/// Every counter is read live, so it answers what it would have answered at that point of the
/// search.
///
/// Nothing attached means `TLCGlobals.mainChecker == null`, which in TLC is the NPE the
/// module turns into `TLC_MODULE_TLCGET_UNDEFINED`.
pub trait MainChecker: Send + Sync {
    /// `getDistinctStatesGenerated`. `AbstractChecker`'s default, which `DFIDModelChecker`
    /// keeps, is -1, as for the other counters.
    fn distinct(&self) -> i64;
    /// `getStatesGenerated`.
    fn generated(&self) -> i64;
    /// `getInitialStatesGenerated`.
    fn initial(&self) -> i64;
    /// `getStateQueueSize`.
    fn queue(&self) -> i64;
    /// `getProgress`, the level `TLCTrace` reports.
    fn diameter(&self) -> i32;
    /// `(System.currentTimeMillis() - startTime) / 1000`.
    fn duration_secs(&self) -> i64;
    /// `ModelChecker.stop()`: `theStateQueue.finishAll()`, so the workers stop dequeuing and
    /// the run ends where it stands. What `TLCSet("exit", TRUE)` does.
    fn stop(&self);
    /// `((ModelChecker) TLCGlobals.mainChecker).theFPSet.contains(fp)`, which
    /// `TLCExt!PickSuccessor` asks before it prompts.
    fn fpset_contains(&self, fp: Fp) -> bool;
    /// `theFPSet.put(fp)`: what `PickSuccessor`'s `explored` answer does.
    fn fpset_put(&self, fp: Fp);
    /// `ConcurrentTLCTrace.getTrace(state)`'s record chain (`ConcurrentTLCTrace.java:87-110`):
    /// the fingerprints of the behaviour that ends at the trace record `uid`, initial state
    /// first and that record's own fingerprint last. `None` is a state with no record.
    fn trace_fingerprints(&self, uid: Option<crate::state::TraceUid>) -> crate::error::EvalResult<Vec<crate::state::TraceStep>>;
}

/// `TLCGlobals.simulator`, as `TLCGet`/`TLCSet` use it: the counters the simulator's
/// workers share, read live.
pub trait Simulator: Send + Sync {
    /// `numOfGenStates`.
    fn generated(&self) -> u64;
    /// `numOfGenTraces`.
    fn traces(&self) -> u64;
    /// `welfordM2AndMean` unpacked: the running mean of the behaviour lengths and the sum of
    /// squared differences from it.
    fn level_mean_and_m2(&self) -> (u64, u64);
    /// `(System.currentTimeMillis() - startTime) / 1000`.
    fn duration_secs(&self) -> i64;
    /// `workers.get(0).statistics.globalTraceCnt`: the behaviour the first worker is on,
    /// which is what a thread outside the workers reads.
    fn first_worker_trace_id(&self) -> u64;
    /// `Simulator.stop()`: every worker stops after the step it is on.
    fn stop(&self);
}

/// `Simulator.createConfig()` (`Simulator.java:978-1001`), which the constructor builds once.
#[derive(Clone, Debug)]
pub struct SimulatorConfig {
    /// `Tool.isProbabilistic()`: `-generate`.
    pub generate: bool,
    /// `-depth`, with `Integer.MAX_VALUE` reported as -1.
    pub depth: i32,
    /// `(int) (numWorkers * traceNum)`.
    pub traces: i32,
    pub deadlock: bool,
    pub seed: i64,
    /// The `aril` field when the record is built, which is before `simulate()` reads the
    /// generator's count, so always 0.
    pub aril: i64,
    pub workers: i32,
    /// `"random"`, `"rl"` or `"rlaction"`.
    pub sched: &'static str,
}

/// A `SimulationWorker` thread: the behaviour it is on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SimulationThread {
    /// `traceCnt`: the behaviours this worker has finished.
    pub(crate) finished: u64,
    /// `globalTraceCnt`: the number the shared counter gave this behaviour.
    pub(crate) global: u64,
}

/// `IdThread.localValues` and `IdThread.namedRegisters`: what `TLCSet` writes and `TLCGet`
/// reads back. They belong to the run, not to one [`Effects`], because TLC keeps them in the
/// worker *threads*, which outlive any single generation step: a register an ASSUME sets is
/// read back by the initial predicate, and one an action sets by the invariant.
///
/// One bank, which is exactly TLC's single-worker behaviour: the main thread writes every
/// worker's bank (`AbstractChecker.setAllValues`) and reads worker 0's, and worker 0 reads
/// and writes its own. Per-worker banks, and with them the per-worker tuples of
/// `TLCGet("all")`, arrive with `-workers` (M6).
#[derive(Default)]
pub(crate) struct Registers {
    /// `IdThread.localValues`, a `ConcurrentHashMap<Integer, IValue>`: keyed by register
    /// number, so `TLCSet(1000000000, v)` costs one entry and not an array of a billion.
    /// Ordered, because `getLocalValues()` lays the entries out by index.
    indexed: std::collections::BTreeMap<usize, Value>,
    /// The `"s:"`-prefixed named registers, in the order they were first set.
    named: Vec<(tlars_sany::Atom, Value)>,
}

impl Registers {
    /// `IdThread.setLocalValue(idx, val)`.
    pub(crate) fn set(&mut self, index: usize, v: Value) {
        self.indexed.insert(index, v);
    }
    /// `IdThread.getLocalValue(idx)`; `None` = `TLC_MODULE_TLCGET_UNDEFINED`.
    pub(crate) fn get(&self, index: usize) -> Option<Value> {
        self.indexed.get(&index).cloned()
    }
    /// `localValues.get(idx)` for an index that may be negative: nothing is ever stored
    /// under one, because `TLCSet` refuses it, so it reads as an absent key rather than an
    /// error (`TLCExt.tlcGetOrDefault`).
    pub(crate) fn get_i32(&self, index: i32) -> Option<Value> {
        usize::try_from(index).ok().and_then(|i| self.get(i))
    }
    /// `IdThread.setNamedRegister(name, val)`.
    pub(crate) fn set_named(&mut self, name: tlars_sany::Atom, v: Value) {
        match self.named.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = v,
            None => self.named.push((name, v)),
        }
    }
    /// `IdThread.getNamedRegister(name)`.
    pub(crate) fn get_named(&self, name: tlars_sany::Atom) -> Option<Value> {
        self.named.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone())
    }
    /// `IdThread.getLocalValues()`' written entries, which `getAllValues` walks in index
    /// order to fill its map.
    pub(crate) fn indexed(&self) -> impl Iterator<Item = (usize, &Value)> {
        self.indexed.iter().map(|(&i, v)| (i, v))
    }
    /// The length of the array `getLocalValues()` returns: one past the largest index
    /// written, which is the capacity `getAllValues` gives its `HashMap`.
    pub(crate) fn indexed_len(&self) -> usize {
        self.indexed.keys().next_back().map_or(0, |&i| i + 1)
    }
    /// `IdThread.getNamedRegisters()`, whose key set `getAllNamedRegisterValues` walks.
    pub(crate) fn named(&self) -> &[(tlars_sany::Atom, Value)] {
        &self.named
    }
}

/// `IdThread.setCurrentState(s)`: the state whose successors are being generated. The RNG
/// re-seeds from its fingerprint, and `TLCExt!Trace` reads the state itself when the state it
/// is asked about has no trace record of its own.
#[derive(Clone)]
pub(crate) struct CurrentState {
    pub(crate) fp: Fp,
    pub(crate) state: State,
}

/// Per-worker effect state: what TLC keeps in `IdThread` locals and statics.
pub(crate) struct Effects {
    pub(crate) random: StateRandom,
    /// The parent being expanded, set by `next_states` and by replay.
    pub(crate) current: Option<CurrentState>,
}

impl Effects {
    pub(crate) fn new(run_seed: i64, per_state: bool) -> Self {
        Effects { random: StateRandom::new(run_seed, per_state), current: None }
    }
    /// `RandomEnumerableValues.reset()`: a fresh stream seeded with the run seed. It returns
    /// the stream it replaced, which `RandomEnumerableValues.set` puts back.
    pub(crate) fn reset_random(&mut self, run_seed: i64, per_state: bool) -> StateRandom {
        std::mem::replace(&mut self.random, StateRandom::new(run_seed, per_state))
    }
    /// `RandomEnumerableValues.set(snapshot)`.
    pub(crate) fn set_random(&mut self, random: StateRandom) {
        self.random = random;
    }
    pub(crate) fn rng(&mut self) -> &mut JavaRandom {
        self.random.for_draw(self.current.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::Registers;
    use crate::value::Value;

    /// `localValues` is a map, so a large index costs one entry; the array
    /// `getLocalValues()` hands `getAllValues` is still as long as the largest index plus one.
    #[test]
    fn a_large_register_index_costs_one_entry() {
        let mut registers = Registers::default();
        registers.set(1_000_000_000, Value::Int(7));
        assert!(matches!(registers.get(1_000_000_000), Some(Value::Int(7))));
        assert!(registers.get(0).is_none(), "nothing was written at 0");
        assert_eq!(registers.indexed().count(), 1, "one entry, not a billion");
        assert_eq!(registers.indexed_len(), 1_000_000_001, "getLocalValues()' array length");
    }

    /// `getAllValues` walks the array by index, so the entries come out in index order
    /// whatever order they were written in.
    #[test]
    fn written_registers_come_out_in_index_order() {
        let mut registers = Registers::default();
        for index in [3, 0, 17, 4] {
            registers.set(index, Value::Int(index as i32));
        }
        assert_eq!(registers.indexed().map(|(i, _)| i).collect::<Vec<_>>(), vec![0, 3, 4, 17]);
        assert_eq!(registers.indexed_len(), 18);
    }
}
