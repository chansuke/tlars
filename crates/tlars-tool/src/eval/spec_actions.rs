//! `ITool.getSpecActions()`: the initial predicates, then the next-state actions, numbered in
//! one sequence (`Tool.java:236-240`). The simulator's `stats=` action flow graph and its
//! `file=` trace modules read the actions this way.

use super::Ev;
use crate::actions::Action;
use crate::ctx::{Binding, Ctx};
use crate::error::EvalResult;
use crate::state::StepAction;

/// What the action flow graph reads of one spec action.
pub struct SpecAction {
    /// `Action.getNameOfDefault()`: the name, or `toString()` for an unnamed action.
    pub label: String,
    /// `Action.isInitPredicate()`.
    pub is_init: bool,
    /// `Action.getDefinition()`, the predicate's location, as text: two actions share a
    /// definition when they are contexts of the same predicate.
    pub definition: String,
    /// `Action.con.toString()`.
    pub context: String,
}

impl Ev<'_> {
    /// `getSpecActions().size()`.
    pub fn spec_action_count(&self) -> usize {
        self.tool.init_actions.len() + self.tool.actions.len()
    }

    /// `Action.getId()` of the action a simulated state carries.
    pub fn spec_action_id(&self, action: StepAction) -> usize {
        match action {
            StepAction::Init(i) => i,
            StepAction::Next(id) => self.tool.init_actions.len() + id.index(),
        }
    }

    fn spec_action(&self, action: StepAction) -> &Action {
        match action {
            StepAction::Init(i) => &self.tool.init_actions[i],
            StepAction::Next(id) => &self.tool.actions[id.index()],
        }
    }

    /// `Action.getLocation()` of the action a simulated state carries: the name, or the
    /// generic `Action` for an initial predicate as well as a next-state action.
    pub fn spec_action_location(&mut self, action: StepAction) -> String {
        let a = self.spec_action(action);
        let (pred, op_def, ctx) = (a.located_at(), a.op_def, a.ctx.clone());
        let name = a.name.map_or_else(|| "Action".to_string(), |n| self.tool.graph.interner().text(n).to_string());
        self.labelled(&name, pred, op_def, &ctx)
    }

    /// The spec actions in `getSpecActions()` order.
    pub fn spec_actions(&mut self) -> EvalResult<Vec<SpecAction>> {
        let tool = self.tool;
        let all = (0..tool.init_actions.len()).map(StepAction::Init).chain(tool.actions.iter().map(|a| StepAction::Next(a.id)));
        let mut out = Vec::new();
        for step in all {
            let a = self.spec_action(step);
            let (pred, ctx, name, is_init) = (a.located_at(), a.ctx.clone(), a.name, a.is_init);
            let graph = &tool.graph;
            let definition = graph.loc(pred).tlc_text(graph.interner());
            let label = match name {
                Some(n) => graph.interner().text(n).to_string(),
                None => format!("<Action {definition}>"),
            };
            let context = self.context_string(&ctx)?;
            out.push(SpecAction { label, is_init, definition, context });
        }
        Ok(out)
    }

    /// `Context.toString()` (`Context.java:166-192`): `[name->value, ...]`, innermost binding
    /// first. A nameless cell (a branch) ends the comma-separated run, and the cells after it
    /// follow without a separator, as Java's recursion appends them.
    fn context_string(&mut self, ctx: &Ctx) -> EvalResult<String> {
        let mut out = String::from("[");
        let mut first = true;
        for (name, binding) in ctx.cells() {
            let Some(name) = name else {
                first = true;
                continue;
            };
            if !first {
                out.push_str(", ");
            }
            first = false;
            // `ToolGlobals.EXCEPT_AT` is an `OpDefNode` named `@`.
            out.push_str(&name.map_or_else(|| "@".to_string(), |sym| self.symbol_name(sym)));
            out.push_str("->");
            let shown = self.binding_string(binding)?;
            out.push_str(&shown);
        }
        out.push(']');
        Ok(out)
    }

    /// `StringBuffer.append(Object)` of a binding: `Value.toString()`, and for a `LazyValue`
    /// its cached value or `<LAZY expr>` (`LazyValue.java:405-417`).
    fn binding_string(&mut self, binding: &Binding) -> EvalResult<String> {
        match binding {
            Binding::Value(v) | Binding::ExceptAt(v) => v.clone().to_tlc_string(self),
            Binding::Thunk(t) => match t.cached_value() {
                Some(v) => v.to_tlc_string(self),
                None => {
                    let graph = &self.tool.graph;
                    Ok(format!("<LAZY {}>", graph.loc(t.expr).tlc_text(graph.interner())))
                }
            },
            Binding::OpDef(_) | Binding::Native(_) | Binding::OpRcd(_) | Binding::Lambda(_) => {
                Err(crate::error::EvalError::unimplemented("Context.toString of an operator argument in an action's context (M5)".into()))
            }
        }
    }
}
