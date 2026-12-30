//! The module `SpecProcessor.processConfigPossible` (`SpecProcessor.java:1763-1892`) generates
//! for the cfg's `_POSSIBLE` names: it EXTENDS the root module and `_Possible`, and wraps each
//! name in `_Track` and `_CheckName`. It is parsed, analysed and level-checked against the
//! module table of the spec, which first gains `_Possible` and what that depends on.
//!
//! TLC does this after it has checked the names against the cfg's definitions. The graph is
//! frozen before that, so the module is built here without looking at the names, and a
//! failure is kept for `tlars-tool` to report once its checks of the names have passed.

use super::files::FilenameToStream;
use super::generated::{Errors, ExternalModuleTable, Generator, SemanticNodeObj, TLAplusParser};
use super::java::*;
use super::support::{ErrorCode, Location, SanyOutput, System, UniqueString};
use crate::graph::PossibleFailure;

/// The generated module, its operators in the order of the names, and the modules that joined
/// the table for it.
pub(crate) struct Generated {
    pub(crate) module: J<SemanticNodeObj>,
    pub(crate) track: Vec<J<SemanticNodeObj>>,
    pub(crate) check: Vec<J<SemanticNodeObj>>,
    pub(crate) dependencies: Vec<J<SemanticNodeObj>>,
}

pub(crate) fn generate(
    table: &J<ExternalModuleTable>,
    root: &J<SemanticNodeObj>,
    resolver: &J<FilenameToStream>,
    names: &[String],
) -> JResult<Result<Generated, PossibleFailure>> {
    let fixed = |message: &str| Ok(Err(PossibleFailure::Message(format!("_POSSIBLE: {message}"))));
    let root_name = root.getName_0_via_SymbolNode()?.java_string();
    // `generateUnusedName`: see `debugger_expr::process`, the first name is always taken.
    let unused = |prefix: &str| format!("{prefix}{}", System::currentTimeMillis());
    let module_name = unused("_PossibleModule_");
    let track_names: Vec<String> = names.iter().map(|n| unused(&format!("_PossibleAC_{n}_"))).collect();
    let check_names: Vec<String> = names.iter().map(|n| unused(&format!("_PossiblePC_{n}_"))).collect();
    let track_defs: String = names.iter().zip(&track_names).map(|(n, op)| format!("{op} == _Track({n}, \"{n}\")\n\n")).collect();
    let check_defs: String = names.iter().zip(&check_names).map(|(n, op)| format!("{op} == _CheckName(\"{n}\")\n\n")).collect();
    let text = format!("---- MODULE {module_name} ----\nEXTENDS {root_name}, _Possible\n\n{track_defs}{check_defs}\n\n====");
    let parser = TLAplusParser::new_from_bytes(SanyOutput::silent(), text.as_bytes())?;
    let parsed = match parser.parse() {
        Ok(ok) => ok,
        Err(JThrow::ParseException(_)) => false,
        Err(e) => return Err(e),
    };
    let syntax_root = parser.jread(|p| p.ParseTree.clone());
    if !parsed || syntax_root.is_null() {
        return fixed("syntax error in generated module");
    }
    let semantic_log = Errors::new_0()?;
    let mut dependencies = Vec::new();
    let deps = parser.dependencies()?;
    let missing = unresolved(table, &deps)?;
    if let Err(cause) = resolve(table, resolver, &missing, &semantic_log, &mut dependencies)? {
        return Ok(Err(PossibleFailure::Cause(cause)));
    }
    let generator = Generator::new_2(table.clone(), semantic_log.clone())?;
    let module = match generator.generate(syntax_root) {
        Ok(m) => m,
        Err(JThrow::AbortException(a)) => return Ok(Err(PossibleFailure::Cause(a.toString()?.java_string()))),
        Err(e) => return Err(e),
    };
    if module.is_null() || semantic_log.isFailure()? {
        return fixed("semantic analysis of generated module failed");
    }
    let level_log = Errors::new_0()?;
    module.levelCheck_1(level_log.clone())?;
    if level_log.isFailure()? {
        return fixed(&format!("level checking of generated module failed\n{}", level_log.java_string()));
    }
    let ops = |names: &[String]| names.iter().map(|n| module.getOpDef_1_0(JStr::of(n))).collect::<JResult<Vec<_>>>();
    let (track, check) = (ops(&track_names)?, ops(&check_names)?);
    Ok(Ok(Generated { module, track, check, dependencies }))
}

/// `Stream.of(deps).filter(dep -> emt.getModuleNode(dep) == null)`.
fn unresolved(table: &J<ExternalModuleTable>, deps: &JArr<JStr>) -> JResult<Vec<JStr>> {
    let mut missing = Vec::new();
    for i in 0..deps.length() {
        if table.getModuleNode_1_0(deps.at(i))?.is_null() {
            missing.push(deps.at(i));
        }
    }
    Ok(missing)
}

/// `TLCDebuggerExpression.resolveDependencies` (`TLCDebuggerExpression.java:286-321`). The
/// inner `Err` is the message of an exception it throws.
fn resolve(
    table: &J<ExternalModuleTable>,
    resolver: &J<FilenameToStream>,
    names: &[JStr],
    log: &J<Errors>,
    added: &mut Vec<J<SemanticNodeObj>>,
) -> JResult<Result<(), String>> {
    for name in names {
        let source = match resolver.read_module(name) {
            Ok(bytes) => bytes,
            Err(e) => {
                let args = vec![Object::of(name.clone()), Object::of(JStr::of(&e.to_string()))];
                log.addMessage(
                    ErrorCode::of("MODULE_FILE_CANNOT_BE_FOUND"),
                    Location::nullLoc(),
                    JStr::of("IO error while reading module \"%s\": %s"),
                    J::new(args),
                )?;
                continue;
            }
        };
        let parser = TLAplusParser::new_from_bytes(SanyOutput::silent(), &source)?;
        let parsed = match parser.parse() {
            Ok(ok) => ok,
            Err(JThrow::ParseException(_)) => false,
            Err(e) => return Err(e),
        };
        if !parsed || parser.rootNode()?.is_null() {
            let name = name.java_string();
            return Ok(Err(format!("Syntax error while parsing breakpoint expression's dependency \"{name}\"")));
        }
        let deps = parser.dependencies()?;
        for i in 0..deps.length() {
            if table.getModuleNode_1_0(deps.at(i))?.is_null()
                && let Err(cause) = resolve(table, resolver, &[deps.at(i)], log, added)?
            {
                return Ok(Err(cause));
            }
        }
        let generator = Generator::new_2(table.clone(), log.clone())?;
        let module = match generator.generate(parser.rootNode()?) {
            Ok(m) => m,
            Err(JThrow::AbortException(a)) => return Ok(Err(a.toString()?.java_string())),
            Err(e) => return Err(e),
        };
        if log.isFailure()? {
            continue;
        }
        module.levelCheck_1(log.clone())?;
        // `emt.put` ignores a name the table already has, such as one `names` lists after a
        // module that depends on it.
        if table.getModuleNode_1_0(name.clone())?.is_null() {
            added.push(module.clone());
        }
        table.put(UniqueString::of(name.clone()), generator.getSymbolTable()?.getExternalContext()?, module)?;
    }
    Ok(Ok(()))
}
