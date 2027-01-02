//! `tlc2.tool.Worker`. The bodies here are real code, not pseudocode, because their line
//! order *is* TLC's observable behaviour (`Worker.java:92-140, 418-470`).

use super::{ErrState, ModelChecker, is_java_error};
use crate::fpset::{FpSet, Seen};
use crate::liveness::SetOfStates;
use crate::queue::Queued;
use crate::state_writer::{Flags, Node};
use std::sync::atomic::Ordering;
use std::sync::atomic::Ordering::Relaxed;
use tlars_sany::graph::ExprId;
use tlars_tool::{ActionId, Ev, Flow, Halt, NextSink, PartialState, State, WorkerLocals};

pub(super) struct Worker<'a> {
    id: u16,
    mc: &'a ModelChecker<'a>,
    locals: WorkerLocals,
    sink: SinkState,
    /// Which `stats` slot this worker reports into. The call-stack replay runs on a worker
    /// TLC never registers (`new Worker(4223, ...)`), so its counters stay out of the
    /// statistics the summary prints.
    stats: Option<usize>,
}

/// The part of the worker that `addElement` mutates.
struct SinkState {
    generated: u64,
    /// `Worker.unseenSuccessorStates`, reset after each expanded state.
    unseen: u32,
    /// Liveness successor set of the state being expanded, sized `16 * multiplier`.
    live_successors: Option<SetOfStates>,
    /// Grows whenever a successor set outgrew its initial capacity (`Worker.java:235`);
    /// per worker, so liveness slot order depends on which worker expanded a state.
    live_multiplier: u32,
    /// `addElement` already handed its exception to `doNextFailed`, so `Worker.run` must not
    /// report the generation's failure a second time.
    failure_reported: bool,
}

impl<'a> Worker<'a> {
    pub(super) fn new(id: u16, mc: &'a ModelChecker<'a>) -> Self {
        let locals = WorkerLocals::new(id, mc.seed);
        Worker {
            id,
            mc,
            locals,
            sink: SinkState { generated: 0, unseen: 0, live_successors: None, live_multiplier: 1, failure_reported: false },
            stats: Some(id as usize),
        }
    }

    /// `Worker.run`. [`super::threads::run`] does what follows however it ends (`setDone` +
    /// `notify` + `finishAll`, also for an unexpected `Throwable`).
    pub(super) fn run(&mut self) {
        let mc = self.mc;
        while let Some(cur) = mc.queue.dequeue() {
            let _ = self.expand(&cur);
        }
    }

    /// One iteration of `Worker.run`: expand `cur`, check for a deadlock, and record the
    /// counters. The `Flow` is what the next-state generation returned, which the call-stack
    /// replay inspects.
    pub(super) fn expand(&mut self, cur: &Queued) -> Flow {
        let mc = self.mc;
        let cur = cur.clone();
        let outcome;
        {
            if mc.live.is_some() {
                self.sink.live_successors = Some(SetOfStates::with_capacity(16 * self.sink.live_multiplier as usize));
            }
            let generated_before = self.sink.generated;
            let mut ev = mc.tool.ev(&mut self.locals, mc.out);
            let mut sink =
                WorkerSink { mc, worker: self.id, stats: self.stats, cur: &cur, st: &mut self.sink, seen: SharedPut(&*mc.fpset) };
            outcome = ev.next_states(&cur.state, cur.fp, &mut sink);
            if let Err(Halt::Eval(e)) = &outcome
                && !std::mem::take(&mut self.sink.failure_reported)
            {
                mc.next_failed(&mut ev, &cur, None, e.clone());
            }
            // Deadlock = zero addElement calls, even if every successor was out of model.
            // `doNextFailed` does not rethrow, so the check also runs after the next-state
            // relation failed to evaluate; the error is already recorded then, which leaves
            // `Worker.doNextSetErr` with nothing to print but still runs the postconditions.
            if mc.check_deadlock && generated_before == self.sink.generated {
                let first = mc.set_err(&mut ev, ErrState::Deadlock { state: cur.clone() });
                if first {
                    mc.out.error(tlars_msg::Ec::TLC_DEADLOCK_REACHED, &[]);
                    mc.print_trace_and_stop(&mut ev, &cur, None);
                }
                mc.post_condition_trace(&mut ev, &cur, None, false, first);
            }
            if let (Some(live), Some(mut succs)) = (mc.live.as_ref(), self.sink.live_successors.take()) {
                // `doNextCheckLiveness`: the stuttering step goes in last.
                let mut ev = mc.tool.ev(&mut self.locals, mc.out);
                succs.put(&mut ev, cur.fp, cur.state.clone());
                let stuttering = match mc.writer {
                    Some(writer) => writer.write_stuttering(&mut ev, node(&cur)),
                    None => Ok(()),
                };
                if let Err(e) = stuttering {
                    mc.next_failed(&mut ev, &cur, None, e);
                    self.sink.live_successors = None;
                    return Err(Halt::Stop);
                }
                match live.add_next_state(&mut ev, &cur, &succs, &mc.printed_liveness_error_stack) {
                    Err(e) => self.live_failed(&cur, &succs, e),
                    // `printErrorTrace` ends with `mainChecker.stop()`, `setErrState(..,
                    // TLC_INVARIANT_VIOLATED_BEHAVIOR)` and an `InvariantViolatedException`,
                    // which `doNextFailed` reports as nothing because the error is set, except
                    // under `-continue`, where it records and prints it like any exception.
                    Ok(crate::liveness::Added::Violated) => {
                        mc.queue.finish_all();
                        mc.set_err_with(&mut ev, super::ErrState::Liveness, tlars_msg::Ec::TLC_INVARIANT_VIOLATED_BEHAVIOR, false);
                        let kind = tlars_tool::EvalErrorKind::Jvm { class: "tlc2.tool.INextStateFunctor$InvariantViolatedException" };
                        let data = tlars_tool::EvalErrorData {
                            ec: tlars_msg::Ec::GENERAL,
                            message: "Invariant violated".into(),
                            loc: None,
                            kind,
                            params: Vec::new(),
                        };
                        mc.next_failed(&mut ev, &cur, None, tlars_tool::EvalError::from(data));
                    }
                    Ok(crate::liveness::Added::Done) => {
                        if succs.capacity() > 16 * self.sink.live_multiplier as usize {
                            self.sink.live_multiplier += 1;
                        }
                    }
                }
            }
            if let Some(slot) = self.stats {
                // `outDegree.addSample(unseenSuccessorStates)`, with 32 buckets and the last
                // one holding the overflow.
                let bucket = (self.sink.unseen as usize).min(31);
                mc.stats[slot].out_degree.lock()[bucket] += 1;
            }
            self.sink.unseen = 0;
        }
        outcome
    }
}

impl Worker<'_> {
    /// `doNextCheckLiveness`'s `catch (EvalException | TLCRuntimeException)`
    /// (`Worker.java:185-230`): the first worker to fail re-runs `addNextState` under a
    /// `CallStackTool` and prints the nested expressions, before `doNextFailed` reports the
    /// original exception and the trace. A later failure of another worker is dropped.
    fn live_failed(&mut self, cur: &Queued, succs: &SetOfStates, e: tlars_tool::EvalError) {
        let mc = self.mc;
        if !matches!(e.kind, tlars_tool::EvalErrorKind::Eval | tlars_tool::EvalErrorKind::Runtime) {
            mc.next_failed(&mut mc.tool.ev(&mut self.locals, mc.out), cur, None, e);
            return;
        }
        if mc.printed_liveness_error_stack.swap(true, Ordering::SeqCst) {
            return;
        }
        let live = mc.live.as_ref().expect("liveness is checked");
        self.locals.record_call_stack();
        let rerun = {
            let mut ev = mc.tool.ev(&mut self.locals, mc.out);
            live.add_next_state(&mut ev, cur, succs, &mc.printed_liveness_error_stack)
        };
        let stack = self.locals.take_call_stack().expect("recording was switched on");
        let failure = match rerun {
            // `Assert.fail(EC.GENERAL, origExp)`: the re-run should have failed too.
            Ok(_) => tlars_tool::EvalError::runtime(tlars_msg::Ec::GENERAL, e.message.clone()),
            Err(_) => {
                if !stack.is_empty() {
                    mc.out.error(tlars_msg::Ec::TLC_NESTED_EXPRESSION, &[&stack.to_tlc_string(mc.tool)]);
                }
                e
            }
        };
        mc.next_failed(&mut mc.tool.ev(&mut self.locals, mc.out), cur, None, failure);
    }
}

/// How `addElement` learns whether a fingerprint is new (grafted from candidate 3).
///
/// v1 has one implementation, TLC's: insert into the shared FPSet and use the answer.
/// The M6 in-order commit scheduler adds a speculative probe whose "new" answers are
/// re-validated at commit. Both run the same `examine` below, so the per-successor policy
/// (counting, check timing, enqueue rule) has exactly one implementation.
pub(crate) trait SeenOracle {
    fn seen(&mut self, fp: tlars_tool::Fp) -> Seen;
}

/// TLC's `FPSet.put` on the shared set.
struct SharedPut<'s>(&'s dyn FpSet);

impl SeenOracle for SharedPut<'_> {
    fn seen(&mut self, fp: tlars_tool::Fp) -> Seen {
        self.0.put(fp)
    }
}

/// `INextStateFunctor` for one expanded state.
struct WorkerSink<'s, O: SeenOracle> {
    mc: &'s ModelChecker<'s>,
    worker: u16,
    /// Which `stats` slot to publish into; `None` for the call-stack replay's worker.
    stats: Option<usize>,
    cur: &'s Queued,
    st: &'s mut SinkState,
    seen: O,
}

impl<O: SeenOracle> NextSink for WorkerSink<'_, O> {
    /// `Worker.addElement`.
    fn add_next(&mut self, ev: &mut Ev<'_>, s0: &State, action: ActionId, s1: &PartialState) -> Flow {
        // `if (coverage) { action.cm.incInvocations(); }`, ahead of everything else.
        ev.coverage_generated(action, 1);
        self.st.generated += 1; // every call: duplicates and out-of-model successors too
        // `Worker.statesGenerated` is a plain field the main thread reads as it goes, so the
        // count has to be visible before this successor is checked: `TLCGet("generated")` in
        // an invariant already includes it.
        if let Some(slot) = self.stats {
            self.mc.stats[slot].generated.store(self.st.generated, Relaxed);
        }
        let Some(mut succ) = ev.complete(s1) else {
            return Err(self.mc.incomplete(ev, self.cur, action, s1));
        };
        match self.examine(ev, s0, action, &mut succ) {
            Err(Halt::Eval(e)) => {
                // `addElement`'s `catch (Exception e) { throw new WrappingRuntimeException(e,
                // succState); }` (`Worker.java:483-490`) carries the successor up to
                // `Worker.run`. A `java.lang.Error` is not caught there, so it arrives
                // without one and the counterexample ends at the predecessor.
                let carried = (!is_java_error(&e)).then_some(&succ);
                self.mc.next_failed(ev, self.cur, carried, e.clone());
                self.st.failure_reported = true;
                Err(Halt::Eval(e))
            }
            other => other,
        }
    }

    /// `Worker.addUnsatisfiedState`: only a constrained dot dump records it.
    fn add_unsatisfied(&mut self, ev: &mut Ev<'_>, s0: &State, action: ActionId, s1: &PartialState, pred: ExprId) -> Flow {
        let Some(writer) = self.mc.writer.filter(|w| w.is_constrained()) else { return Ok(()) };
        let Some(succ) = ev.complete(s1) else { return Ok(()) };
        let fp = ev.fingerprint(&succ)?;
        let succ_node = Node { state: &succ, fp, level: self.cur.level + 1 };
        let pred = ev.expr_location(pred);
        writer.write_successor(
            ev,
            Node { state: s0, fp: self.cur.fp, level: self.cur.level },
            succ_node,
            Flags::NotInModel,
            Some(action),
            Some(&pred),
        )?;
        Ok(())
    }
}

/// The expanded state as the dump writer sees it.
fn node(cur: &Queued) -> Node<'_> {
    Node { state: &cur.state, fp: cur.fp, level: cur.level }
}

impl<O: SeenOracle> WorkerSink<'_, O> {
    fn examine(&mut self, ev: &mut Ev<'_>, s0: &State, action: ActionId, succ: &mut State) -> Flow {
        let mc = self.mc;
        let in_model = ev.is_in_model(succ)? && ev.is_in_actions(s0, succ)?;
        let succ_level = self.cur.level + 1;
        // `unseen` defaults to true: out-of-model successors are invariant-checked every time.
        let mut unseen = true;
        let mut new_ptr = None;
        let mut new_fp = None;
        if in_model {
            let fp = ev.fingerprint(succ)?;
            unseen = self.seen.seen(fp) == Seen::New;
            if let Some(writer) = mc.writer {
                let flags = if unseen { Flags::Unseen } else { Flags::Seen };
                let succ_node = Node { state: succ, fp, level: succ_level };
                writer.write_successor(ev, node(self.cur), succ_node, flags, Some(action), None)?;
            }
            if unseen {
                // Written before invariants run, so a violation's trace can include it.
                let ptr = mc.traces.append(self.worker, Some(self.cur.ptr), fp);
                // `writeState` also sets `sucState.uid`, which is what makes `TLCExt!Trace`
                // in an invariant find the behaviour ending at this successor.
                succ.set_uid(ptr.to_uid());
                new_ptr = Some(ptr);
                new_fp = Some(fp);
                mc.traces.record_level(self.worker, self.cur.level + 1);
                self.st.unseen += 1;
                // `isSeenState`: `action.cm.incSecondary()` once the state is written.
                ev.coverage_distinct(action);
            }
            if let Some(live) = self.st.live_successors.as_mut() {
                live.put(ev, fp, succ.clone()); // even if seen
            }
        } else if let Some(writer) = mc.writer.filter(|w| w.is_constrained()) {
            // Each constraint the successor fails gets an edge of its own.
            let fp = ev.fingerprint(succ)?;
            let succ_node = Node { state: succ, fp, level: succ_level };
            let (model, actions) = ev.constraint_counts();
            for i in 0..model {
                if !ev.model_constraint_holds(i, succ)? {
                    let pred = ev.model_constraint_location(i);
                    writer.write_successor(ev, node(self.cur), succ_node, Flags::NotInModel, Some(action), Some(&pred))?;
                }
            }
            for i in 0..actions {
                if !ev.action_constraint_holds(i, s0, succ)? {
                    let pred = ev.action_constraint_location(i);
                    writer.write_successor(ev, node(self.cur), succ_node, Flags::NotInModel, Some(action), Some(&pred))?;
                }
            }
        }
        if unseen {
            mc.check_invariants(ev, self.cur, succ, new_ptr.is_some())?;
        }
        // `Worker.writeState` sets the successor's worker id, which is what tells
        // `doPostCondition` whether the state has a trace record of its own.
        mc.check_implied_actions(ev, self.cur, succ, new_ptr.is_some())?; // always, even for seen states
        if let Some(ptr) = new_ptr {
            // in_model && unseen && no violation: other workers may now explore it.
            mc.queue.enqueue(Queued { state: succ.clone(), fp: new_fp.expect("set with ptr"), ptr, level: self.cur.level + 1 });
            // `variableCoverage`: each variable's value in the new state.
            ev.coverage_count_variables(succ)?;
        }
        Ok(())
    }
}
