//! Trace reconstruction support (`Tool.getState(fp)`, `getState(fp, pred)`): regenerate and
//! take the **first** state whose (VIEW/SYMMETRY-canonical) fingerprint matches, in action
//! split order. That choice decides the printed action label and, under VIEW/SYMMETRY, the
//! printed state. The engine never re-derives labels itself.

use super::{Ev, InitSink, NextSink, StateInfo};
use crate::actions::ActionId;
use crate::error::{EvalResult, Flow, Halt};
use crate::fp64::Fp;
use crate::state::{PartialState, State};

impl<'t> Ev<'t> {
    /// `getState(fp)` (`Tool.java:3719-3762`): the first initial state with this fingerprint.
    /// Generation runs to the end; later matches do not replace the first.
    pub fn state_from_fp(&mut self, fp: Fp) -> EvalResult<Option<StateInfo>> {
        let mut sink = InitMatch { want: fp, found: None };
        match self.init_states(&mut sink) {
            Ok(()) | Err(Halt::Stop) => {}
            Err(Halt::Eval(e)) => return Err(e),
        }
        Ok(sink.found.map(|state| StateInfo { state, action: None, fp: Some(fp) }))
    }

    /// `getState(fp, pred)` starts with `IdThread.setCurrentState(pred)` (`Tool.java:3786`),
    /// so RandomElement re-seeds with `fp(pred) ^ seed` exactly as during the search: replay
    /// needs no RNG snapshot. Only the init step uses the unseeded run stream, which
    /// `RandomEnumerableValues.reset()` rewinds (`reset_init_random`).
    pub fn successor_from_fp(&mut self, pred: &State, pred_fp: Fp, fp: Fp) -> EvalResult<Option<StateInfo>> {
        self.begin_expansion(pred, pred_fp);
        let count = self.tool.actions.len();
        for i in 0..count {
            let id = self.tool.actions[i].id();
            let mut sink = NextMatch { want: fp, found: None, generated: 0 };
            match self.next_states_of(pred, id, &mut sink) {
                Ok(()) | Err(Halt::Stop) => {}
                Err(Halt::Eval(e)) => return Err(e),
            }
            // `getNextStates(action, state)`: `action.cm.incInvocations(nss.size())`.
            self.coverage_generated(id, sink.generated);
            if let Some((state, action)) = sink.found {
                return Ok(Some(StateInfo { state, action: Some(action), fp: None }));
            }
        }
        Ok(None)
    }

    /// `getState(TLCState s1, TLCState s)` (`Tool.java:3803-3833`): the first successor that
    /// *equals* `target`, in action split order. TLC matches the last state of a
    /// counterexample this way rather than by fingerprint, so two successors that share a
    /// fingerprint cannot be confused, and a candidate whose comparison throws is skipped.
    pub fn successor_matching(&mut self, pred: &State, pred_fp: Fp, target: &PartialState) -> EvalResult<Option<(PartialState, ActionId)>> {
        self.begin_expansion(pred, pred_fp);
        let count = self.tool.actions.len();
        for i in 0..count {
            let id = self.tool.actions[i].id();
            let mut sink = PartialMatch { want: target, found: None, generated: 0 };
            match self.next_states_of(pred, id, &mut sink) {
                Ok(()) | Err(Halt::Stop) => {}
                Err(Halt::Eval(e)) => return Err(e),
            }
            self.coverage_generated(id, sink.generated);
            if let Some(state) = sink.found.take() {
                return Ok(Some((state, id)));
            }
        }
        Ok(None)
    }

    /// `TLCExt!PickSuccessor`'s action search (`TLCExt.java:131-143`): the first action whose
    /// successors of `s0` contain `s1`. It regenerates every successor of every action, as
    /// TLC's own comment admits, so a `Print` in the next-state relation runs again. The
    /// current state is *not* set again, so the regeneration continues the RNG stream of the
    /// expansion it interrupts.
    pub fn action_of_step(&mut self, s0: &State, s1: &State) -> EvalResult<Option<ActionId>> {
        let target = PartialState::from_state(s1);
        let count = self.tool.actions.len();
        for i in 0..count {
            let id = self.tool.actions[i].id();
            let mut sink = Contains { want: &target, found: false, generated: 0 };
            match self.next_states_of(s0, id, &mut sink) {
                Ok(()) | Err(Halt::Stop) => {}
                Err(Halt::Eval(e)) => return Err(e),
            }
            self.coverage_generated(id, sink.generated);
            if sink.found {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// `RandomEnumerableValues.reset()`: rewind the init-generation stream before replay.
    pub fn reset_init_random(&mut self) {
        let _ = self.locals.effects.reset_random(self.tool.globals.seed, self.tool.random_is_per_state());
    }

    /// `RandomEnumerableValues.reset()`'s return value, which `set` puts back.
    fn random_snapshot(&mut self) -> crate::effects::StateRandom {
        self.locals.effects.random.clone()
    }

    fn restore_random(&mut self, snapshot: crate::effects::StateRandom) {
        self.locals.effects.set_random(snapshot);
    }

    /// `ConcurrentTLCTrace.getTrace(sinfo, records)` (`ConcurrentTLCTrace.java:138-194`):
    /// replay forward taking the first fingerprint match at every step. RandomElement repeats
    /// its choices because each replayed step re-seeds from its predecessor's fingerprint, as
    /// in the search. The RNG is rewound before the replay and put back afterwards, so a
    /// reconstruction that runs inside the search (`TLCExt!Trace`) leaves the draws of the
    /// surrounding expansion where they were. `Ok(None)` = `TLC_FAILED_TO_RECOVER_INIT`.
    pub fn reconstruct_states(&mut self, records: &[crate::state::TraceStep]) -> EvalResult<Option<Vec<StateInfo>>> {
        let saved = self.random_snapshot();
        let result = self.reconstruct_states_impl(records);
        self.restore_random(saved);
        result
    }

    fn reconstruct_states_impl(&mut self, records: &[crate::state::TraceStep]) -> EvalResult<Option<Vec<StateInfo>>> {
        self.reset_init_random();
        let Some((&(first, first_uid), rest)) = records.split_first() else { return Ok(Some(Vec::new())) };
        // `sinfo.state.workerId = ..` with no null check. An initial state that depends on a
        // `RandomElement` is missed when a constant or an assumption had drawn before it.
        let Some(mut init) = self.state_from_fp(first)? else {
            return Err(crate::error::EvalError::null_pointer("Cannot read field \"state\" because \"<local1>\" is null".into()));
        };
        // `sinfo.state.uid = prev.ptr`: a regenerated state carries the record it was written
        // at, so `TLCExt!Trace` answers for it as it did during the search.
        init.state.set_uid(first_uid);
        let mut steps = vec![init];
        let mut pred_fp = first;
        for &(fp, uid) in rest {
            let pred = steps.last().expect("non-empty").state.clone();
            let Some(mut next) = self.successor_from_fp(&pred, pred_fp, fp)? else { return Ok(None) };
            next.state.set_uid(uid);
            steps.push(next);
            pred_fp = fp;
        }
        Ok(Some(steps))
    }
}

/// `StateVec.contains(s1)`: every successor of one action is generated, then compared.
struct Contains<'a> {
    want: &'a PartialState,
    found: bool,
    /// `nss.size()`.
    generated: u64,
}

impl NextSink for Contains<'_> {
    fn add_next(&mut self, ev: &mut Ev<'_>, _s0: &State, _action: ActionId, s1: &PartialState) -> Flow {
        self.generated += 1;
        if !self.found && ev.states_match(s1, self.want) {
            self.found = true;
        }
        Ok(())
    }
}

/// `InitStateSelectorFunctor`: keeps the first match and lets generation finish.
struct InitMatch {
    want: Fp,
    found: Option<State>,
}

impl InitSink for InitMatch {
    fn add_init(&mut self, ev: &mut Ev<'_>, s: &PartialState) -> Flow {
        let Some(state) = ev.complete(s) else { return Ok(()) };
        if self.found.is_none() && ev.fingerprint(&state)? == self.want {
            self.found = Some(state);
        }
        Ok(())
    }
}

/// `TLCStateMut.equals` over the successors of one action. The state is kept as the
/// generator built it, so an incomplete successor matches too.
struct PartialMatch<'a> {
    want: &'a PartialState,
    found: Option<PartialState>,
    /// `nss.size()`.
    generated: u64,
}

impl NextSink for PartialMatch<'_> {
    fn add_next(&mut self, ev: &mut Ev<'_>, _s0: &State, _action: ActionId, s1: &PartialState) -> Flow {
        self.generated += 1;
        if self.found.is_none() && ev.states_match(s1, self.want) {
            self.found = Some(s1.copy());
        }
        Ok(())
    }
}

/// `getState(fp, s)`'s inner loop: the first successor of one action whose fingerprint
/// matches, after which the remaining successors of that action are not generated.
struct NextMatch {
    want: Fp,
    found: Option<(State, ActionId)>,
    /// `nss.size()`.
    generated: u64,
}

impl NextSink for NextMatch {
    fn add_next(&mut self, ev: &mut Ev<'_>, _s0: &State, action: ActionId, s1: &PartialState) -> Flow {
        self.generated += 1;
        let Some(state) = ev.complete(s1) else { return Ok(()) };
        // TLC generates every successor of the action and then picks the first match, so
        // the RandomElement draws of the later successors still happen.
        if self.found.is_none() && ev.fingerprint(&state)? == self.want {
            self.found = Some((state, action));
        }
        Ok(())
    }
}
