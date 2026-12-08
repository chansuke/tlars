//! `RLSimulationWorker` and `RLActionSimulationWorker` (`-simulate sched=rl|rlaction`): the
//! simulator picks the next action by a softmax over Q-values it learns from the
//! behaviours it has generated, instead of uniformly.
//!
//! `q` is TLC's `Map<Action, Map<Long, Double>>`, keyed here by the action's index in
//! `getActions()`. Only lookups and updates reach it, so the iteration order of TLC's hash
//! maps never shows. `sched=rlaction` keys a state by its action's identity hash code, which
//! differs between JVM runs; the spec action's number keys it here, which is as distinct.

use std::collections::BTreeMap;
use tlars_tool::{Ev, EvalError, EvalResult, State};

/// `-simulate sched=`, as the system properties `tlc2.tool.Simulator.rl` and `.rlaction`
/// choose it (`rl` first).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scheduler {
    Random,
    Rl,
    RlAction,
}

impl Scheduler {
    /// `Simulator.getScheduler()`, as `TLCGet("config").sched` reports it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Scheduler::Random => "random",
            Scheduler::Rl => "rl",
            Scheduler::RlAction => "rlaction",
        }
    }
}

/// The class constants `RLSimulationWorker` reads from system properties.
#[derive(Clone, Copy, Debug)]
pub(super) struct Params {
    /// `ALPHA`, the learning rate.
    pub(super) alpha: f64,
    /// `GAMMA`, the discount factor.
    pub(super) gamma: f64,
    /// `REWARD`, the reward of a step without an `_RL_REWARD`.
    pub(super) reward: f64,
}

/// One worker's Q-values and the scheduler they serve.
pub(super) struct Learner {
    scheduler: Scheduler,
    params: Params,
    /// `q.get(action).get(hash)`, by the action's index in `getActions()`.
    q: Vec<BTreeMap<u64, f64>>,
}

impl Learner {
    pub(super) fn new(scheduler: Scheduler, params: Params, actions: usize) -> Self {
        Learner { scheduler, params, q: vec![BTreeMap::new(); actions] }
    }

    /// `getHash(state)`: the fingerprint, or for `rlaction` the state's action.
    fn hash(&self, ev: &mut Ev<'_>, state: &State) -> EvalResult<u64> {
        match self.scheduler {
            Scheduler::RlAction => {
                let action = state.ext().map(|e| e.action).expect("a simulated state carries its action");
                Ok(ev.spec_action_id(action) as u64)
            }
            _ => Ok(ev.fingerprint(state)?.raw()),
        }
    }

    /// `getNextActionIndex(rng, actions, state)` (`RLSimulationWorker.java:107-150`): a
    /// softmax over the Q-values of the state's `count` actions, sampled with `nd`, the
    /// worker generator's next draw (the only one the method makes).
    pub(super) fn next_action_index(&mut self, ev: &mut Ev<'_>, count: usize, state: &State, nd: f64) -> EvalResult<usize> {
        if count == 0 {
            return Err(EvalError::unimplemented("sched=rl over a next-state relation without actions (M5)".into()));
        }
        let s = self.hash(ev, state)?;
        for m in &mut self.q {
            m.entry(s).or_insert(0.0);
        }
        let mut d: Vec<f64> = (0..count).map(|a| self.q[a][&s].exp()).collect();
        let denum: f64 = d.iter().fold(0.0, |acc, x| acc + x);
        // `Pair(index, weight)`, sorted by `Collections.sort` (stable) on descending weight.
        let mut m: Vec<(f64, usize)> = d.iter().enumerate().map(|(i, x)| (x / denum, i)).collect();
        m.sort_by(|a, b| java_double_compare(b.0, a.0));
        for i in 0..d.len() {
            let (key, value) = m[i];
            d[i] = if i == 0 { key } else { d[i - 1] + key };
            if d[i] >= nd {
                return Ok(value);
            }
        }
        Ok(m[d.len() - 1].1)
    }

    /// `getNextActionAltIndex` before it moves on: the action at `index` had no successor
    /// in `state`, so it is never to be taken there.
    ///
    /// `rlaction` first scores it with the learning rate's share of the reward of the step
    /// that reached `state`, then calls `super.getNextActionAltIndex`, which is
    /// `RLSimulationWorker`'s and puts the same key to `-Double.MAX_VALUE`
    /// (`RLActionSimulationWorker.java:42-48`). Only the reward's evaluation, and its
    /// failure, is left of the score.
    pub(super) fn disabled(&mut self, ev: &mut Ev<'_>, action: usize, state: &State) -> EvalResult<()> {
        if self.scheduler == Scheduler::RlAction {
            let key = self.hash(ev, state)?;
            let predecessor = state.ext().and_then(|e| e.predecessor.clone());
            let reward = match predecessor {
                Some(s) => ev.eval_reward(&s, state, self.params.reward)?,
                // `evalReward(null, t, REWARD)`: without an `_RL_REWARD` the fallback, with
                // one an evaluation over no state.
                None if !ev.has_rl_reward() => self.params.reward,
                None => {
                    return Err(EvalError::unimplemented(
                        "the _RL_REWARD of sched=rlaction over an initial state, which TLC evaluates with a null state (M5)".into(),
                    ));
                }
            };
            self.q[action].insert(key, self.params.alpha * reward);
        }
        // `if (!ENABLED_ONLY)`: the property that turns it off is refused up front.
        let key = self.hash(ev, state)?;
        self.q[action].insert(key, -f64::MAX);
        Ok(())
    }

    /// `postTrace(s)` (`RLSimulationWorker.java:152-172`): Q-learning backwards along the
    /// behaviour that ended in `chain[last]`. `chain` is the behaviour as the predecessor
    /// links and the levels left it, `chain[i]` with the action index that reached it.
    /// `past_first`: the walk wants one more state before `chain[0]`, which has none.
    pub(super) fn post_trace(&mut self, ev: &mut Ev<'_>, chain: &[(State, Option<usize>)], past_first: bool) -> EvalResult<()> {
        if self.scheduler != Scheduler::Rl {
            return Ok(());
        }
        let Params { alpha, gamma, .. } = self.params;
        for k in (1..chain.len()).rev() {
            let (s, action) = &chain[k];
            let max_q = self.max_q(self.hash(ev, s)?);
            let p = &chain[k - 1].0;
            let fp = self.hash(ev, p)?;
            let ai = action.expect("a state past the first is reached by a next-state action");
            // `this.q.get(ai).get(fp)`: every state the behaviour passed through has an entry
            // for every action, put there when its next action was chosen.
            let qi = self.q[ai][&fp];
            let r = ev.eval_reward(p, s, self.params.reward)?;
            let q = ((1.0 - alpha) * qi) + (alpha * (r + (gamma * max_q)));
            self.q[ai].insert(fp, q);
        }
        if past_first {
            // `getMaxQ(getHash(s))`, then `getHash(s.getPredecessor())` on `null`.
            self.hash(ev, &chain[0].0)?;
            return Err(EvalError::null_pointer(
                r#"Cannot invoke "tlc2.tool.TLCState.fingerPrint()" because "<parameter1>" is null"#.into(),
            ));
        }
        Ok(())
    }

    /// `getMaxQ(fp)`.
    fn max_q(&self, fp: u64) -> f64 {
        self.q.iter().fold(-f64::MAX, |max, m| java_max(max, m.get(&fp).copied().unwrap_or(-f64::MAX)))
    }
}

/// `Math.max(a, b)` for doubles: NaN wins, and `+0.0` is larger than `-0.0`.
fn java_max(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        return a;
    }
    if a == 0.0 && b == 0.0 && a.is_sign_negative() {
        return b;
    }
    if a >= b { a } else { b }
}

/// `Double.compare(a, b)`: `-0.0` below `+0.0`, and NaN equal to itself and above
/// everything, whatever its bits.
fn java_double_compare(a: f64, b: f64) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if a < b {
        return Ordering::Less;
    }
    if a > b {
        return Ordering::Greater;
    }
    // `doubleToLongBits` collapses every NaN to one value.
    let bits = |x: f64| if x.is_nan() { 0x7ff8_0000_0000_0000_i64 } else { x.to_bits() as i64 };
    bits(a).cmp(&bits(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn double_compare_orders_zeros_and_nan_as_java_does() {
        assert_eq!(java_double_compare(-0.0, 0.0), Ordering::Less);
        assert_eq!(java_double_compare(f64::NAN, f64::INFINITY), Ordering::Greater);
        assert_eq!(java_double_compare(-f64::NAN, f64::NAN), Ordering::Equal);
        assert_eq!(java_double_compare(1.0, 2.0), Ordering::Less);
    }

    #[test]
    fn max_prefers_nan_and_positive_zero() {
        assert!(java_max(f64::NAN, 1.0).is_nan());
        assert!(java_max(-0.0, 0.0).is_sign_positive());
        assert_eq!(java_max(-f64::MAX, 0.0), 0.0);
    }
}
