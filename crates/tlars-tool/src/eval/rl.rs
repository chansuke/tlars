//! What the simulator's `sched=rl` and `sched=rlaction` schedulers and its progress thread
//! evaluate: the cfg's `_RL_REWARD` and `_PERIODIC`.

use super::{Ev, EvalControl};
use crate::ctx::Ctx;
use crate::error::{EvalError, EvalResult};
use crate::state::{State, StateRef};
use crate::value::Value;
use tlars_msg::Ec;

impl Ev<'_> {
    /// Whether the cfg names an `_RL_REWARD`.
    pub fn has_rl_reward(&self) -> bool {
        self.tool.rl_reward.is_some()
    }

    /// `Tool.evalReward(s1, s2, fallback)` (`Tool.java:2935-2945`): the reward of the step
    /// from `s1` to `s2`, which must be an integer, or `fallback` without an `_RL_REWARD`.
    pub fn eval_reward(&mut self, s1: &State, s2: &State, fallback: f64) -> EvalResult<f64> {
        let Some(expr) = self.tool.rl_reward else { return Ok(fallback) };
        let v = self.eval(expr, &Ctx::EMPTY, StateRef::Full(s1), StateRef::Full(s2), EvalControl::CLEAR)?;
        let Value::Int(n) = v else {
            // `Assert.fail(TLC_EXPECTED_VALUE, {"integer", constrs.toString()}, constrs)`.
            let graph = &self.tool.graph;
            let params = vec!["integer".to_string(), graph.expr_tlc_text(expr)];
            let message = self.out().text(Ec::TLC_EXPECTED_VALUE, &[&params[0], &params[1]]);
            return Err(EvalError::runtime_with_params(Ec::TLC_EXPECTED_VALUE, message, params).with_loc(Some(graph.loc(expr))));
        };
        Ok(f64::from(n))
    }

    /// `tool.noDebug().eval(periodic)` after a progress report: `periodic.toString()`,
    /// which TLC prints with `TLC_ASSUMPTION_FALSE`, when the value is `FALSE`, and `None`
    /// for any other value or without a `_PERIODIC`.
    pub fn periodic_is_false(&mut self) -> EvalResult<Option<String>> {
        let Some(expr) = self.tool.periodic else { return Ok(None) };
        let v = self.eval(expr, &Ctx::EMPTY, StateRef::Empty, StateRef::Empty, EvalControl::CLEAR)?;
        Ok(matches!(v, Value::Bool(false)).then(|| self.tool.graph.expr_tlc_text(expr)))
    }
}
