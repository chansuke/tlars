//! `tlc2.debug.TLCDebuggerExpression.process`, as `ParameterizedSpecObj.RuntimeInvariantTemplate`
//! runs it for `-inv` and `-invlevel`: the expression becomes the body of an operator in a
//! generated module that EXTENDS the root module, which is parsed, analysed and level-checked
//! against the module table of the spec.
//!
//! TLC calls it at the breakpoint location `Location.nullLoc`, which no node of the root
//! module spans, so there are no scoped identifiers: no `LOCAL` stubs for LET definitions and
//! no parameters for the generated operator.

use super::generated::{Errors, ExternalModuleTable, Generator, SemanticNode, SemanticNodeObj, TLAplusParser};
use super::java::*;
use super::support::{ErrorCode, Location, SanyOutput, System};
use crate::graph::DebuggerExpr;

/// What `process` made of one expression: the operator, the generated module that holds it
/// (none where the expression named an operator of the root module), or why it failed.
pub(crate) enum Processed {
    Op {
        op: J<SemanticNodeObj>,
        module: Option<J<SemanticNodeObj>>,
    },
    /// The message of the `ParseException`, `SemanticException` or `AbortException`.
    Failed(String),
    /// `null`, for an expression that is blank.
    Null,
    Unimplemented(String),
}

impl Processed {
    /// The result with the operator left out, for the expressions that failed.
    pub(crate) fn failure(&self) -> Option<DebuggerExpr> {
        match self {
            Processed::Op { .. } => None,
            Processed::Failed(m) => Some(DebuggerExpr::Failed(m.clone())),
            Processed::Null => Some(DebuggerExpr::Null),
            Processed::Unimplemented(m) => Some(DebuggerExpr::Unimplemented(m.clone())),
        }
    }
}

/// `TLCDebuggerExpression.process(processor, semanticRoot, Location.nullLoc, expr)`
/// (`TLCDebuggerExpression.java:80-276`).
pub(crate) fn process(table: &J<ExternalModuleTable>, root: &J<SemanticNodeObj>, expr: &str) -> JResult<Processed> {
    if expr.trim().is_empty() {
        return Ok(Processed::Null);
    }
    // `semanticRoot.getOpDef(conditionExpr)`: an expression that is the name of a definition.
    let existing = root.getOpDef_1_0(JStr::of(expr))?;
    if !existing.is_null() {
        return Ok(Processed::Op { op: existing, module: None });
    }
    let root_name = root.getName_0_via_SymbolNode()?.java_string();
    // `generateUnusedName`: `Context.occurSymbol` is given a `String` and the context is keyed
    // by `UniqueString`, so the first name is always taken.
    let module_name = format!("__DebuggerModule__{}", System::currentTimeMillis());
    let op_name = format!("__DebuggerExpr__{}", System::currentTimeMillis());
    let wrapped = format!("---- MODULE {module_name} ----\nEXTENDS {root_name}\n\n{op_name} == {expr}\n====");
    let parser = TLAplusParser::new_from_bytes(SanyOutput::silent(), wrapped.as_bytes())?;
    let parsed = match parser.parse() {
        Ok(ok) => ok,
        Err(JThrow::ParseException(_)) => false,
        Err(e) => return Err(e),
    };
    let syntax_root = parser.jread(|p| p.ParseTree.clone());
    if !parsed || syntax_root.is_null() {
        return Ok(Processed::Failed(format!("Syntax error while parsing breakpoint expression \"{expr}\"")));
    }
    let deps = parser.dependencies()?;
    for i in 0..deps.length() {
        if table.getModuleNode_1_0(deps.at(i))?.is_null() {
            let what = format!("a -inv expression that needs module {}, which the spec has not loaded", deps.at(i).java_string());
            return Ok(Processed::Unimplemented(what));
        }
    }
    let semantic_log = Errors::new_0()?;
    let generator = Generator::new_2(table.clone(), semantic_log.clone())?;
    let module = match generator.generate(syntax_root) {
        Ok(m) => m,
        Err(JThrow::AbortException(a)) => return Ok(Processed::Failed(a.toString()?.java_string())),
        Err(e) => return Err(e),
    };
    let failed = |log: &J<Errors>, code: &str, format: &str, args: Vec<J<Object>>| -> JResult<Processed> {
        let abort = log.addMessage(ErrorCode::of(code), Location::nullLoc(), JStr::of(format), J::new(args))?;
        Ok(Processed::Failed(abort.toString()?.java_string()))
    };
    let shown = || vec![Object::of(JStr::of(expr))];
    if module.is_null() || semantic_log.isFailure()? {
        return failed(&semantic_log, "GENERAL", "Semantic error while parsing breakpoint expression \"%s\"", shown());
    }
    let level_log = Errors::new_0()?;
    let level_ok = module.levelCheck_1(level_log.clone())?;
    if !level_ok || level_log.isFailure()? || !module.jread(|m| *m.LevelNode_levelCorrect()) {
        return failed(&level_log, "GENERAL", "Level-checking error while parsing breakpoint expression \"%s\"", shown());
    }
    let op = module.getOpDef_1_0(JStr::of(&op_name))?;
    if op.is_null() {
        return failed(&semantic_log, "GENERAL", "Unable to find debugger expression op %s", vec![Object::of(JStr::of(&op_name))]);
    }
    let level = op.getLevel_0_via_AnyDefNode()?;
    if level > 2 {
        let shown_level = vec![Object::of(SemanticNode::levelToString(level)?)];
        return failed(
            &semantic_log,
            "OPERATOR_LEVEL_CONSTRAINTS_EXCEEDED",
            "Debug expressions must be action-level or below; actual level: %s",
            shown_level,
        );
    }
    Ok(Processed::Op { op, module: Some(module) })
}
