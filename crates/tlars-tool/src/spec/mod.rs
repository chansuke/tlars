//! `SpecProcessor` + the `Tool` constructor: bind the frozen SANY graph and the cfg into a
//! frozen [`Tool`]. This module is the only writer of [`Bindings`] (TLC's tool objects).
//!
//! Order of work mirrors `SpecProcessor.processSpec` (`:410` onwards): TLC_STARTING;
//! `vars[]` from `ModuleNode::variable_decls` (Hashtable order); `processConstants`
//! (numerals → Int, 2^31-1 check, decimals rejected, strings); cfg constants (root, then
//! `[Mod]`); Java-module overrides (`modules::REGISTRY`); cfg `<-` overrides with arity
//! checks (TLC_CONFIG_*, exit 151); `processConstantDefns` (fold 0-arity constant-level
//! defs only in modules with `!is_instantiated || parameter_free`, errors swallowed,
//! `C <- R` checked but not cached unless aggressiveConstantCaching); `processConfig`;
//! action splitting.

mod bindings;

pub(crate) use bindings::{Bindings, DeclBinding, OpBinding};

use crate::ctx::Ctx;
use crate::error::{EvalError, EvalErrorKind};
use crate::eval::expr::Builtin;
use crate::eval::{EvalControl, WorkerLocals};
use crate::globals::TlcGlobals;
use crate::state::{StateRef, VarTable};
use crate::tool::{CounterExampleDef, NamedCheck, PossibleCheck, Tool};
use crate::value::Value;
use tlars_msg::{Ec, Report};
use tlars_sany::Atom;
use tlars_sany::cfg::{CfgConstant, CfgValue, ModelConfig};
use tlars_sany::graph::{ExprId, ExprNode, ExprOrOpArg, Level, ModuleNode, OpDefId, OpDefKind, PossibleFailure, SemanticGraph, SymbolRef};

/// Command-line additions that `ParameterizedSpecObj` folds into the spec.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliSpecExtras {
    /// `-inv EXPR` and `-invlevel N` (`RuntimeInvariantTemplate`), in argument order.
    pub invariants: Vec<RuntimeInvariant>,
    /// `-postCondition Mod!Op`, `-dumpTrace` and the trace-spec binary trace
    /// (`ParameterizedSpecObj.POST_CONDITIONS`).
    pub postconditions: Vec<PostCondition>,
    /// `-loadTrace` (`ParameterizedSpecObj.CONSTRAINTS`).
    pub constraints: Vec<TraceConstraint>,
    /// `-loadTrace`'s VIEW (`ParameterizedSpecObj.VIEW`, first one wins).
    pub view: Option<(String, String)>,
}

/// An invariant given on the command line: the modules its `INSTANCE`s name (extended into
/// the root module) and its source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeInvariant {
    pub modules: Vec<String>,
    pub expr: String,
}

/// `ParameterizedSpecObj.PostCondition`: `module!operator`, optionally with a constant bound
/// to a file name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostCondition {
    pub module: String,
    pub operator: String,
    pub constant: Option<(String, String)>,
}

/// `ParameterizedSpecObj.Constraint`: `module!operator` with a constant bound to a file name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceConstraint {
    pub module: String,
    pub operator: String,
    pub constant: (String, String),
}

pub struct ToolInput<'a> {
    pub graph: SemanticGraph,
    pub config: ModelConfig,
    pub globals: TlcGlobals,
    pub extras: CliSpecExtras,
    /// `System.in`, which `TLCSet("pause", TRUE)` waits on.
    pub stdin: Box<dyn std::io::Read + Send>,
    pub out: &'a dyn Report,
}

/// A config/binding failure: printed by the caller with `ec.exit_status()` (151 family).
#[derive(Debug)]
pub enum SpecError {
    /// `Assert.fail(ec, params)`: printed by `printTLCRuntimeException`, suppressible.
    Config { ec: Ec, params: Vec<String> },
    /// `Assert.fail(ec)`: no parameters, so `printTLCRuntimeException` falls back to
    /// `printError(ec, exception)`, which `-suppressMessages` does not hide.
    Failure { ec: Ec },
    /// `Assert.fail(ec, cause)`: the same, with `MP.getMessage(ec, cause.getMessage())` as
    /// the exception's message.
    FailureWithCause { ec: Ec, cause: String },
    /// User `<Mod>.class` override found; v1 warns and falls back (not an error), kept here
    /// for `-messagesAsErrors`.
    UnsupportedJavaOverride { module: String },
    /// `TLC.process`'s `catch (Throwable)` (`TLC.java:1424-1445`): an exception nobody meant
    /// to raise, printed by `MP.printError(EC.GENERAL, cause)` and never suppressed.
    Unexpected { class: &'static str, message: String },
}

/// `SpecProcessor` from the root-module lookup on (`SpecProcessor.java:468`); the SANY
/// checks and TLC_STARTING before it are the caller's.
pub fn build_tool(input: ToolInput<'_>) -> Result<Tool, SpecError> {
    let ToolInput { graph, config, globals, extras, stdin, out } = input;
    let root = graph.module(graph.root());
    let vars = VarTable { decls: root.variable_decls.clone(), names: root.variable_decls.iter().map(|&d| graph.decl(d).name).collect() };
    let mut constants = ConstantPass {
        graph: &graph,
        op_defs: (0..graph.op_def_count()).map(|_| None).collect(),
        literals: (0..graph.expr_count()).map(|_| None).collect(),
        processed: vec![false; graph.op_def_count()],
    };
    for (_, m) in graph.modules() {
        constants.module(m)?;
    }
    let ConstantPass { op_defs, literals, .. } = constants;
    let model_values = model_values(&config, &graph);
    let mut binder = CfgBind {
        graph: &graph,
        defns: Default::default(),
        decls: (0..graph.decl_count()).map(|_| None).collect(),
        op_defs,
        bodies: (0..graph.expr_count()).map(|_| None).collect(),
    };
    binder.bind(&config, &model_values)?;
    let CfgBind { defns, decls, op_defs, bodies, .. } = binder;
    let dfid = matches!(globals.run_mode, crate::globals::RunMode::Dfid);
    let mut tool = Tool {
        bindings: Bindings { op_defs: op_defs.into(), bodies: bodies.into(), decls: decls.into(), literals: literals.into() },
        builtins: crate::eval::expr::Builtin::table(&graph),
        graph: std::sync::Arc::new(graph),
        vars,
        init_actions: Box::new([]),
        actions: Box::new([]),
        invariants: Box::new([]),
        implied_inits: Box::new([]),
        implied_actions: Box::new([]),
        model_constraints: Box::new([]),
        action_constraints: Box::new([]),
        view: None,
        rl_reward: None,
        periodic: None,
        alias: None,
        postconditions: Box::new([]),
        cli_postconditions: Box::new([]),
        possible: Box::new([]),
        postcondition_error: None,
        counter_example: CounterExampleDef::Absent,
        symmetry: Box::new([]),
        symmetry_keeps_shapes: false,
        temporal: crate::tool::Temporal { fairness: Box::new([]), properties: Box::new([]), spec: None },
        fp64: crate::fp64::Fp64::new(globals.fp_index),
        string_extensions: std::sync::OnceLock::new(),
        tlc_caches: tlars_java::sync::Mutex::new(Default::default()),
        model_values,
        added_model_values: tlars_java::sync::Mutex::new(Vec::new()),
        globals,
        registers: tlars_java::sync::Mutex::new(crate::effects::Registers::default()),
        dfid_no_worker: std::sync::atomic::AtomicBool::new(dfid),
        tlc_eval_values: tlars_java::sync::Mutex::new(std::collections::BTreeMap::new()),
        set_properties: tlars_java::sync::Mutex::new(Vec::new()),
        stdin: tlars_java::sync::Mutex::new(stdin),
        main_checker: std::sync::OnceLock::new(),
        simulator: std::sync::OnceLock::new(),
        next_state_spec: None,
        coverage: None,
        defined_names: Box::new([]),
        error_trace: Default::default(),
    };
    let mut defns = defns;
    // `SpecProcessor.snapshot`, taken before `processConstantDefns` and reached through
    // `Spec.unprocessedDefns`: SYMMETRY resolves against it.
    let unprocessed = defns.clone();
    cli_constants(&extras, &mut tool, &mut defns)?;
    fold_constant_defns(&mut tool, &mut defns, out)?;
    process_config(&config, &extras, &mut tool, &defns, &unprocessed, out)?;
    // A `BTreeMap` iterates its keys in order, so the names come out sorted.
    tool.defined_names = defns.iter().filter(|(_, v)| v.is_some()).map(|(&k, _)| k).collect();
    Ok(tool)
}

/// `ExternalModuleTable.getModuleNode(name)`.
fn module_named<'g>(graph: &'g SemanticGraph, name: &str) -> Option<&'g ModuleNode> {
    let atom = graph.interner().interned(name)?;
    graph.spec_modules().map(|(_, m)| m).find(|m| m.name == atom)
}

/// `moduleNode.getOpDef(name)` in a module the command line named, with the
/// `Assert.check(.., EC.GENERAL, ..)`s of `ParameterizedSpecObj` as the error. `Err` holds
/// the message.
fn cli_op_def(graph: &SemanticGraph, module: &str, operator: &str) -> Result<OpDefId, String> {
    let m = module_named(graph, module).ok_or_else(|| format!("Could not find module: {module}"))?;
    let name = graph.interner().interned(operator);
    m.op_defs
        .iter()
        .copied()
        .find(|&d| Some(graph.op_def(d).name) == name)
        .ok_or_else(|| format!("Could not find operator: {operator} in module: {module}"))
}

/// `Assert.check(false, EC.GENERAL, message)`, a `TLCRuntimeException` with the message as
/// its one parameter.
fn general_failure(message: String) -> SpecError {
    SpecError::Config { ec: Ec::GENERAL, params: vec![message] }
}

/// `ParameterizedSpecObj.processConstantDefns` (`ParameterizedSpecObj.java:127-190`): the
/// constants `-loadTrace` and `-dumpTrace` bind to a file name, as strings, for the
/// constraints, then the postconditions, then the invariants' modules, then the VIEW.
fn cli_constants(extras: &CliSpecExtras, tool: &mut Tool, defns: &mut Defns) -> Result<(), SpecError> {
    let graph = tool.graph.clone();
    let mut modules: Vec<(&str, Option<&(String, String)>)> = Vec::new();
    modules.extend(extras.constraints.iter().map(|c| (c.module.as_str(), Some(&c.constant))));
    modules.extend(extras.postconditions.iter().map(|p| (p.module.as_str(), p.constant.as_ref())));
    modules.extend(extras.invariants.iter().flat_map(|i| i.modules.iter().map(|m| (m.as_str(), None))));
    // `View` binds no constant (`TLC.java:752, 759`).
    if let Some((module, _)) = &extras.view {
        modules.push((module.as_str(), None));
    }
    for (module, constant) in modules {
        let m = module_named(&graph, module).ok_or_else(|| general_failure(format!("Could not find module: {module}")))?;
        let Some((name, value)) = constant else { continue };
        for &d in m.constant_decls.iter() {
            if *graph.interner().text(graph.decl(d).name) == **name {
                let value = Value::Str(graph.interner().intern(value));
                tool.bindings.decls[d.index()] = Some(DeclBinding::Value(value.clone()));
                defns.insert(graph.decl(d).name, Some(OpBinding::Value(value)));
            }
        }
    }
    Ok(())
}

/// `ModelValue.mvs` after `ModelValue.setValues()` (`Spec.java:101`): one instance per cfg
/// model value, indexed by its creation order, which is the order the cfg parse met them.
fn model_values(config: &ModelConfig, graph: &SemanticGraph) -> Box<[crate::value::ModelValue]> {
    config
        .model_values
        .iter()
        .enumerate()
        .map(|(i, &name)| {
            let index = u16::try_from(i).expect("ModelValue refuses more than Short.MAX_VALUE + 1 model values");
            crate::value::ModelValue::new(name, index, &graph.interner().text(name))
        })
        .collect()
}

/// `SpecProcessor.java:551-776`: the cfg's constants and `<-` overrides applied to the
/// root module's declarations and definitions.
///
/// TLC writes four tables here, and the order of the writes is what decides which binding
/// wins: the three side tables indexed by graph id, plus `defns`, the name-keyed table that
/// is the only thing an override's right-hand side resolves against.
struct CfgBind<'g> {
    graph: &'g SemanticGraph,
    /// `this.defns`. An entry TLC `put` with a `null` value shadows an earlier binding
    /// instead of leaving it in place, so the value is an `Option`.
    defns: std::collections::BTreeMap<Atom, Option<OpBinding>>,
    decls: Vec<Option<DeclBinding>>,
    op_defs: Vec<Option<OpBinding>>,
    bodies: Vec<Option<OpBinding>>,
}

impl CfgBind<'_> {
    fn bind(&mut self, config: &ModelConfig, mvs: &[crate::value::ModelValue]) -> Result<(), SpecError> {
        let graph = self.graph;
        let root = graph.module(graph.root());
        // `:503-526`: the predefined names, before `processConstants` snapshots `defns`.
        for name in ["TRUE", "FALSE", "BOOLEAN", "STRING"] {
            let value = predefined(name).expect("a predefined name has a value");
            self.defns.insert(graph.interner().intern(name), Some(OpBinding::Value(value)));
        }
        let constants = constant_table(&config.constants, mvs)?;
        // `:556-569`: every root constant needs a cfg value or an override.
        for &d in root.constant_decls.iter() {
            let name = graph.decl(d).name;
            let text = graph.interner().text(name);
            let val = constants.get(&*text);
            if val.is_none() && config.overrides.get(&text.to_string(), java_hash(&text)).is_none() {
                return Err(SpecError::Config { ec: Ec::TLC_CONFIG_VALUE_NOT_ASSIGNED_TO_CONSTANT_PARAM, params: vec![text.to_string()] });
            }
            self.decls[d.index()] = val.map(decl_binding);
            self.defns.insert(name, val.cloned());
        }
        // `:572-585`: a cfg value on a definition replaces it; without one the definition
        // itself goes into `defns`.
        for &d in root.op_defs.iter() {
            let name = graph.op_def(d).name;
            match constants.get(&*graph.interner().text(name)) {
                None => {
                    self.defns.insert(name, Some(OpBinding::Replaced(d)));
                }
                Some(val) => {
                    self.op_defs[d.index()] = Some(val.clone());
                    self.defns.insert(name, Some(val.clone()));
                }
            }
        }
        self.mod_constants(config, mvs)?;
        self.module_overrides();
        self.overrides(config)?;
        Ok(())
    }

    /// `:589-606`: `C = [Mod] v` binds the *body* of `Mod`'s definition, not the definition,
    /// and TLC does not allow it on a constant declaration.
    fn mod_constants(&mut self, config: &ModelConfig, mvs: &[crate::value::ModelValue]) -> Result<(), SpecError> {
        let graph = self.graph;
        for (_, m) in graph.spec_modules() {
            let module = graph.interner().text(m.name).to_string();
            let Some(lines) = config.mod_constants.get(&module, java_hash(&module)) else { continue };
            let constants = constant_table(lines, mvs)?;
            for &d in m.op_defs.iter() {
                let def = graph.op_def(d);
                let Some(body) = def.body else { continue };
                if let Some(val) = constants.get(&*graph.interner().text(def.name)) {
                    self.bodies[body.index()] = Some(val.clone());
                }
            }
        }
        Ok(())
    }

    /// `processModuleOverrides` (`SpecProcessor.java:2119-2330`): each definition that has a
    /// Java override gets its body bound to that method, and the method also lands in `defns`
    /// under the definition's name. A later module rebinds a shared definition. Methods tlars
    /// does not implement yet stay unimplemented natives. Which definitions those are is
    /// `modules::JAVA_OVERRIDES`, read out of the pinned Java; a definition of `_Possible` or
    /// `TLCExt` that has no Java method behind it is an ordinary TLA+ definition.
    fn module_overrides(&mut self) {
        let graph = self.graph;
        // `TLCBuiltInOverrides.get()` hands over class *literals*, and reading a method's
        // annotations does not initialise its class, so `TLCGetSet`'s own `UniqueString`s are
        // not interned here: they wait for the first read of one of its statics, which is the
        // checker's `createConfig()` or an evaluated `TLCGet`/`TLCSet`.
        // `tlc2.tool.Action` does load here (measured against TLC, see
        // `fidelity::class_statics`), and tlars has no earlier step that builds an action.
        graph.interner().ensure(tlars_sany::JavaClass::Action);
        java_overrides(graph, graph.spec_modules().map(|(_, m)| m), &mut self.bodies, &mut self.defns);
    }

    /// `:608-776`: the `<-` overrides. The right-hand side is looked up in `defns` by its
    /// cfg spelling, which interns it (`Defns.get(String)`).
    fn overrides(&mut self, config: &ModelConfig) -> Result<(), SpecError> {
        let graph = self.graph;
        let root = graph.module(graph.root());
        let mut overridden: Vec<String> = Vec::new();
        // `:610-630`: constant declarations first, with no arity check here.
        for &d in root.constant_decls.iter() {
            let lhs = graph.decl(d).name;
            let Some(val) = self.rhs_of(config, lhs)? else { continue };
            self.decls[d.index()] = Some(match &val {
                OpBinding::Replaced(op) => DeclBinding::Op(*op),
                OpBinding::Table(lines) => DeclBinding::Table(lines.clone()),
                OpBinding::Value(v) => DeclBinding::Value(v.clone()),
                OpBinding::Native(id) => DeclBinding::Native(*id),
                OpBinding::Unimplemented { .. } => return Err(unimplemented("a constant overridden with an unimplemented Java method")),
            });
            self.defns.insert(lhs, Some(val));
            overridden.push(graph.interner().text(lhs).to_string());
        }
        // `:647-736`: definitions, where a definition on the right must have the same arity.
        for &d in root.op_defs.iter() {
            let lhs = graph.op_def(d).name;
            let Some(val) = self.rhs_of(config, lhs)? else { continue };
            if let OpBinding::Replaced(op) = val
                && graph.op_def(d).params.len() != graph.op_def(op).params.len()
            {
                let rhs = graph.interner().text(graph.op_def(op).name).to_string();
                return Err(SpecError::Config {
                    ec: Ec::TLC_CONFIG_WRONG_SUBSTITUTION_NUMBER_OF_ARGS,
                    params: vec![graph.interner().text(lhs).to_string(), rhs],
                });
            }
            self.op_defs[d.index()] = Some(val.clone());
            self.defns.insert(lhs, Some(val));
            overridden.push(graph.interner().text(lhs).to_string());
        }
        // `:738-747`: every left-hand side must have matched something in the root module.
        for (key, _) in config.overrides.elements() {
            if !overridden.contains(key) {
                return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_DOES_NOT_APPEAR_IN_SPEC, params: vec![key.clone()] });
            }
        }
        self.mod_overrides(config)
    }

    /// `:750-800`: `C <- [Mod] Op` binds `Mod`'s definition body; the right-hand side still
    /// comes from the root module's `defns`.
    fn mod_overrides(&mut self, config: &ModelConfig) -> Result<(), SpecError> {
        let graph = self.graph;
        for (_, m) in graph.spec_modules() {
            let module = graph.interner().text(m.name).to_string();
            let Some(defs) = config.mod_overrides.get(&module, java_hash(&module)) else { continue };
            let mut overridden: Vec<String> = Vec::new();
            for &d in m.op_defs.iter() {
                let def = graph.op_def(d);
                let Some(body) = def.body else { continue };
                let lhs = graph.interner().text(def.name).to_string();
                let Some(rhs) = defs.get(&lhs, java_hash(&lhs)) else { continue };
                if defs.get(rhs, java_hash(rhs)).is_some() {
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_RHS_ID_APPEARED_AFTER_LHS_ID, params: vec![rhs.clone()] });
                }
                let Some(val) = self.defn_of(rhs) else {
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_WRONG_SUBSTITUTION, params: vec![lhs, rhs.clone()] });
                };
                if let OpBinding::Replaced(op) = val
                    && def.params.len() != graph.op_def(op).params.len()
                {
                    let rhs = graph.interner().text(graph.op_def(op).name).to_string();
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_WRONG_SUBSTITUTION_NUMBER_OF_ARGS, params: vec![lhs, rhs] });
                }
                self.bodies[body.index()] = Some(val);
                overridden.push(lhs);
            }
            for (key, _) in defs.elements() {
                if !overridden.contains(key) {
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_DOES_NOT_APPEAR_IN_SPEC, params: vec![key.clone()] });
                }
            }
        }
        // `:802-811`: the cfg named a module the spec does not have.
        for (module, _) in config.mod_overrides.elements() {
            if graph.spec_modules().all(|(_, m)| &*graph.interner().text(m.name) != module) {
                return Err(SpecError::Config { ec: Ec::TLC_NO_MODULES, params: vec![module.clone()] });
            }
        }
        Ok(())
    }

    /// One `lhs <- rhs` line: the checks TLC runs on both override loops and the `defns`
    /// lookup of `rhs`. `None` when the cfg overrides nothing under this name.
    fn rhs_of(&self, config: &ModelConfig, lhs: Atom) -> Result<Option<OpBinding>, SpecError> {
        let text = self.graph.interner().text(lhs).to_string();
        let Some(rhs) = config.overrides.get(&text, java_hash(&text)) else { return Ok(None) };
        if config.overrides.get(rhs, java_hash(rhs)).is_some() {
            return Err(SpecError::Config { ec: Ec::TLC_CONFIG_RHS_ID_APPEARED_AFTER_LHS_ID, params: vec![rhs.clone()] });
        }
        match self.defn_of(rhs) {
            Some(val) => Ok(Some(val)),
            None => Err(SpecError::Config { ec: Ec::TLC_CONFIG_WRONG_SUBSTITUTION, params: vec![text, rhs.clone()] }),
        }
    }

    /// `this.defns.get(rhs)`: interns the cfg identifier, as `Defns.get(String)` does.
    fn defn_of(&self, rhs: &str) -> Option<OpBinding> {
        let name = self.graph.interner().intern(rhs);
        self.defns.get(&name).cloned().flatten()
    }
}

/// The binding of every definition in `modules` that has a Java override, for
/// `processModuleOverrides`.
fn java_overrides<'g>(
    graph: &SemanticGraph,
    modules: impl Iterator<Item = &'g ModuleNode>,
    bodies: &mut [Option<OpBinding>],
    defns: &mut Defns,
) {
    for m in modules {
        let module = graph.interner().text(m.name);
        for &d in m.op_defs.iter() {
            let def = graph.op_def(d);
            let Some(body) = def.body else { continue };
            let name = graph.interner().text(def.name);
            let Some(java) = crate::modules::java_override(&module, &name) else { continue };
            let binding = match crate::modules::NativeId::of_module(&module, &name) {
                Some(id) => OpBinding::Native(id),
                None => OpBinding::Unimplemented { min_level: java.min_level },
            };
            bodies[body.index()] = Some(binding.clone());
            defns.insert(def.name, Some(binding));
        }
    }
}

/// `rootConsts[i].setToolObject(toolId, val)` for a cfg value.
fn decl_binding(val: &OpBinding) -> DeclBinding {
    match val {
        OpBinding::Value(v) => DeclBinding::Value(v.clone()),
        OpBinding::Table(lines) => DeclBinding::Table(lines.clone()),
        OpBinding::Native(_) | OpBinding::Replaced(_) | OpBinding::Unimplemented { .. } => {
            unreachable!("a cfg constant table holds only values and operator records")
        }
    }
}

/// `initializeConstants` + `makeConstantTable` (`SpecProcessor.java:2355-2410`): the cfg's
/// `CONSTANT` lines as a name → tool-object table. A line without arguments holds the value
/// itself and replaces whatever the name had; lines with arguments accumulate into one
/// `OpRcdValue` whose arity every later line must match.
fn constant_table(
    lines: &[CfgConstant],
    mvs: &[crate::value::ModelValue],
) -> Result<std::collections::BTreeMap<String, OpBinding>, SpecError> {
    let mut table: std::collections::BTreeMap<String, OpBinding> = Default::default();
    for line in lines {
        let value = cfg_value(&line.value, mvs);
        if line.args.is_empty() {
            table.insert(line.lhs.clone(), OpBinding::Value(value));
            continue;
        }
        let args: Box<[Value]> = line.args.iter().map(|a| cfg_value(a, mvs)).collect();
        match table.get_mut(&line.lhs) {
            None => {
                table.insert(line.lhs.clone(), OpBinding::Table(std::sync::Arc::from(vec![(args, value)])));
            }
            Some(OpBinding::Table(rcd)) => {
                if rcd[0].0.len() != args.len() {
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_ARITY_INCONSISTENT, params: vec![line.lhs.clone()] });
                }
                let mut rows = rcd.to_vec();
                rows.push((args, value));
                *rcd = std::sync::Arc::from(rows);
            }
            // `(OpRcdValue) val` on a plain value: TLC throws a ClassCastException that
            // nothing catches, which is the top-level handler's business (exit 255).
            Some(_) => return Err(unimplemented("a cfg constant given both with and without arguments")),
        }
    }
    Ok(table)
}

/// `ModelConfig.parseValue`'s result as a [`Value`]: a `{...}` set stays as written
/// (`new SetEnumValue(elems, false)`), and a model value is the instance the cfg parse
/// created.
fn cfg_value(value: &CfgValue, mvs: &[crate::value::ModelValue]) -> Value {
    match value {
        CfgValue::Int(n) => Value::Int(*n),
        CfgValue::Str(a) => Value::Str(*a),
        CfgValue::Bool(b) => Value::Bool(*b),
        CfgValue::ModelValue(a) => {
            let mv = mvs.iter().find(|m| m.name == *a).expect("the cfg parse recorded every model value it made");
            Value::Model(*mv)
        }
        CfgValue::Set(elems) => Value::set_enum(elems.iter().map(|e| cfg_value(e, mvs)).collect()),
    }
}

fn java_hash(s: &str) -> i32 {
    tlars_java::string_hash_code(s)
}

/// A failure nothing in `processSpec` catches, so `TLC.process`'s `catch (Throwable)` sees
/// it. `Assert.fail(reason)` builds a `TLCRuntimeException` without parameters, which TLC
/// reports under its parent class.
fn uncaught(e: crate::error::EvalError) -> SpecError {
    let e = e.into_data();
    match e.kind {
        EvalErrorKind::Runtime if e.ec == Ec::GENERAL => SpecError::Unexpected { class: "java.lang.RuntimeException", message: e.message },
        EvalErrorKind::Eval => SpecError::Unexpected { class: "tlc2.tool.EvalException", message: e.message },
        EvalErrorKind::Jvm { class } => SpecError::Unexpected { class, message: e.message },
        // The message already names the construct.
        EvalErrorKind::Unimplemented => SpecError::Config { ec: Ec::GENERAL, params: vec![e.message] },
        _ => unimplemented(&format!("a cfg constant whose value fails to normalise with: {}", e.message)),
    }
}

/// A spec-processing path tlars does not mirror yet. It travels as `Assert.fail`'s generic
/// code so the caller prints it and stops, instead of guessing TLC's output.
fn unimplemented(what: &str) -> SpecError {
    SpecError::Config { ec: Ec::GENERAL, params: vec![format!("tlars does not implement {what} yet")] }
}

/// `processConstants` (`SpecProcessor.java:1950-2091`): literal values for numerals and
/// strings, and the predefined `TRUE`/`FALSE`/`BOOLEAN`.
struct ConstantPass<'g> {
    graph: &'g SemanticGraph,
    op_defs: Vec<Option<OpBinding>>,
    literals: Vec<Option<Value>>,
    /// `processedDefs`: definitions already walked through an operator argument.
    processed: Vec<bool>,
}

impl ConstantPass<'_> {
    fn module(&mut self, m: &ModuleNode) -> Result<(), SpecError> {
        for &d in m.op_defs.iter() {
            if let Some(body) = self.graph.op_def(d).body {
                self.expr(body)?;
            }
        }
        for &inner in m.inner_modules.iter() {
            self.module(self.graph.module(inner))?;
        }
        for a in m.assumptions.iter() {
            self.expr(a.expr)?;
        }
        for &t in m.theorems.iter() {
            self.expr(t)?;
        }
        Ok(())
    }

    fn expr(&mut self, e: ExprId) -> Result<(), SpecError> {
        let graph = self.graph;
        match graph.expr(e) {
            ExprNode::OpAppl { op, args, bound, .. } => {
                // `defns` holds only the predefined names at this point; an operator found
                // there gets its value and its arguments are not visited.
                if let SymbolRef::OpDef(id) = *op
                    && let Some(v) = predefined(&graph.interner().text(graph.op_def(id).name))
                {
                    self.op_defs[id.index()] = Some(OpBinding::Value(v));
                    return Ok(());
                }
                for a in args.iter() {
                    match *a {
                        ExprOrOpArg::Expr(x) => self.expr(x)?,
                        ExprOrOpArg::OpArg(sym) => self.op_arg(sym)?,
                        ExprOrOpArg::Absent => {}
                    }
                }
                for b in bound.iter().flat_map(|b| b.lists.iter()) {
                    self.expr(b.domain)?;
                }
                Ok(())
            }
            ExprNode::LetIn { defs, body, .. } => {
                for &d in defs.iter() {
                    if let Some(b) = graph.op_def(d).body {
                        self.expr(b)?;
                    }
                }
                self.expr(*body)
            }
            ExprNode::SubstIn { substs, body, .. } | ExprNode::APSubstIn { substs, body, .. } => {
                for s in substs.iter() {
                    match s.expr {
                        ExprOrOpArg::Expr(x) => self.expr(x)?,
                        ExprOrOpArg::OpArg(sym) => self.op_arg(sym)?,
                        ExprOrOpArg::Absent => {}
                    }
                }
                self.expr(*body)
            }
            ExprNode::Label { body, .. } => self.expr(*body),
            ExprNode::At { .. } => Ok(()),
            ExprNode::Numeral { digits, .. } => match numeral_value(digits) {
                Some(v) => {
                    self.literals[e.index()] = Some(Value::Int(v));
                    Ok(())
                }
                None => Err(SpecError::Config { ec: Ec::TLC_INTEGER_TOO_BIG, params: vec![digits.to_string()] }),
            },
            ExprNode::Decimal { text, .. } => {
                Err(SpecError::Config { ec: Ec::TLC_CANT_HANDLE_REAL_NUMBERS, params: vec![text.to_string()] })
            }
            ExprNode::String { value, .. } => {
                self.literals[e.index()] = Some(Value::Str(*value));
                Ok(())
            }
        }
    }

    /// `OpArgKind`: a user definition passed as an argument has its body walked once.
    fn op_arg(&mut self, sym: SymbolRef) -> Result<(), SpecError> {
        if let SymbolRef::OpDef(id) = sym {
            let def = self.graph.op_def(id);
            if def.kind == OpDefKind::User && !self.processed[id.index()] {
                self.processed[id.index()] = true;
                if let Some(b) = def.body {
                    self.expr(b)?;
                }
            }
        }
        Ok(())
    }
}

/// The values `processSpec` puts into `defns` before `processConstants` (`:503-509`).
/// `Strings`' Java methods are added there too.
fn predefined(name: &str) -> Option<Value> {
    match name {
        "TRUE" => Some(Value::Bool(true)),
        "FALSE" => Some(Value::Bool(false)),
        "BOOLEAN" => Some(Value::set_enum_normalized(vec![Value::Bool(false), Value::Bool(true)])),
        // `Strings.STRING()`, the one method of `tlc2.module.Strings` (`:503-526`).
        "STRING" => Some(Value::User(std::sync::Arc::new(crate::value::UserValue::String))),
        _ => None,
    }
}

/// `NumeralNode`'s `Integer.parseInt(digits, radix)`; `None` where SANY kept a `BigInteger`.
fn numeral_value(image: &str) -> Option<i32> {
    let lower = image.to_ascii_lowercase();
    let (radix, digits) = match lower.strip_prefix('\\') {
        Some(rest) => match rest.as_bytes().first() {
            Some(b'b') => (2, &rest[1..]),
            Some(b'o') => (8, &rest[1..]),
            Some(b'h') => (16, &rest[1..]),
            _ => unreachable!("SANY rejects other numeral prefixes"),
        },
        None => (10, lower.as_str()),
    };
    i32::from_str_radix(digits, radix).ok()
}

/// `processConstantDefns` (`SpecProcessor.java:226-357`): 0-arity constant-level definitions
/// are evaluated once and replaced by their value. Every failure is swallowed (`catch
/// (Throwable swallow)`), so the error resurfaces where the definition is used.
fn fold_constant_defns(tool: &mut Tool, defns: &mut Defns, out: &dyn Report) -> Result<(), SpecError> {
    let graph = tool.graph.clone();
    for (_, m) in graph.spec_modules() {
        if !m.is_instantiated || m.parameter_free {
            fold_module(tool, defns, &graph, m, out)?;
        }
    }
    Ok(())
}

fn fold_module(tool: &mut Tool, defns: &mut Defns, graph: &SemanticGraph, m: &ModuleNode, out: &dyn Report) -> Result<(), SpecError> {
    fold_constant_decls(tool, graph, m, out)?;
    for &d in m.op_defs.iter() {
        let def = graph.op_def(d);
        let home = graph.module(def.module);
        let evaluate = !home.is_instantiated || home.parameter_free;
        if !evaluate || !def.params.is_empty() || def.kind != OpDefKind::User {
            continue;
        }
        // `lookup(opDef)`: a definition already bound to a value is not an OpDefNode.
        let target = match tool.bindings.op_def(d) {
            None => d,
            Some(OpBinding::Replaced(r)) => *r,
            Some(_) => continue,
        };
        let Some(body) = graph.op_def(target).body else { continue };
        // A Java override on the body makes `lookup` return it instead of the definition.
        if tool.bindings.body_chain(graph, body).is_some() {
            continue;
        }
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        // `getLevelBound(body, Context.Empty)`, not SANY's own level (`:355`). The two differ
        // where SANY's rule drops an argument the body never uses: `PrintT(ENABLED A)` is
        // constant to SANY, because `PrintT(out) == TRUE` ignores `out`, while `getLevelBound`
        // walks the arguments and finds the ENABLED.
        if { tool.ev(&mut locals, out).level_bound(body, &Ctx::EMPTY) }.map_err(uncaught)? != 0 {
            continue;
        }
        let folded = {
            let mut ev = tool.ev(&mut locals, out);
            ev.eval(body, &Ctx::EMPTY, StateRef::Empty, StateRef::Empty, EvalControl::CLEAR)
                .and_then(|v| v.deep_normalize(&mut ev).map(|()| v))
        };
        if let Ok(v) = folded {
            tool.bindings.op_defs[target.index()] = Some(OpBinding::Value(v.clone()));
            // `:367-370`: the name-keyed table takes the value too, but only where it still
            // holds this very definition. That is why `INVARIANT Inv` on `Inv == TRUE`
            // reaches `processConfigInvariants` as a boolean and warns (2149).
            let name = graph.op_def(target).name;
            if matches!(defns.get(&name), Some(Some(OpBinding::Replaced(d))) if *d == target) {
                defns.insert(name, Some(OpBinding::Value(v)));
            }
        }
    }
    for &inner in m.inner_modules.iter() {
        fold_module(tool, defns, graph, graph.module(inner), out)?;
    }
    Ok(())
}

/// `processConstantDefns`' first loop (`SpecProcessor.java:261-341`): a cfg value bound to a
/// constant declaration is fully initialised, and a definition bound to one must have the
/// declaration's arity and, when it takes no argument, is evaluated once up front.
fn fold_constant_decls(tool: &mut Tool, graph: &SemanticGraph, m: &ModuleNode, out: &dyn Report) -> Result<(), SpecError> {
    for &d in m.constant_decls.iter() {
        match tool.bindings.decls[d.index()].clone() {
            // `IValue.initialize()`: deep normalisation plus a fingerprint whose only other
            // effect is `convertAndCache` on a lazy class, which no cfg value can be.
            Some(DeclBinding::Value(v)) => {
                let mut locals = WorkerLocals::new(0, tool.globals.seed);
                let mut ev = tool.ev(&mut locals, out);
                v.deep_normalize(&mut ev).map_err(uncaught)?;
            }
            Some(DeclBinding::Table(lines)) => {
                let mut locals = WorkerLocals::new(0, tool.globals.seed);
                let mut ev = tool.ev(&mut locals, out);
                for (args, value) in lines.iter() {
                    for v in args.iter().chain(std::iter::once(value)) {
                        v.deep_normalize(&mut ev).map_err(uncaught)?;
                    }
                }
            }
            Some(DeclBinding::Op(op)) => fold_substituted_constant(tool, graph, d, op, out)?,
            // `MethodValue.initialize` skips the fingerprint and normalises nothing.
            Some(DeclBinding::Native(_)) | None => {}
        }
    }
    Ok(())
}

/// The `C <- Op` half of that loop. TLC caches the value on `Op`, not on `C`, so a
/// non-deterministic definition is re-evaluated at every use of `C` (issue 648).
fn fold_substituted_constant(
    tool: &mut Tool,
    graph: &SemanticGraph,
    decl: tlars_sany::graph::DeclId,
    op: OpDefId,
    out: &dyn Report,
) -> Result<(), SpecError> {
    let names = || {
        let c = graph.interner().text(graph.decl(decl).name).to_string();
        let o = graph.interner().text(graph.op_def(op).name).to_string();
        (c, o)
    };
    if graph.op_def(op).params.len() as i32 != graph.decl(decl).arity {
        let (c, o) = names();
        return Err(SpecError::Config { ec: Ec::TLC_CONFIG_WRONG_SUBSTITUTION_NUMBER_OF_ARGS, params: vec![c, o] });
    }
    if !graph.op_def(op).params.is_empty() {
        return Ok(());
    }
    let body = graph.op_def(op).body.expect("a user definition has a body");
    let mut locals = WorkerLocals::new(0, tool.globals.seed);
    let evaluated = {
        let mut ev = tool.ev(&mut locals, out);
        ev.eval(body, &Ctx::EMPTY, StateRef::Empty, StateRef::Empty, EvalControl::CLEAR).and_then(|v| v.deep_normalize(&mut ev).map(|()| v))
    };
    match evaluated {
        Ok(v) => {
            tool.bindings.op_defs[op.index()] = Some(OpBinding::Value(v));
            Ok(())
        }
        // `catch (Assert.TLCRuntimeException | EvalException e)`: only a genuinely
        // non-constant definition is reported; any other failure resurfaces at the use site
        // (issue 1109). The addendum is the exception's own message, which for
        // `Assert.fail(ec, params)` is the framed message.
        Err(e) => {
            if !matches!(e.kind, EvalErrorKind::Runtime | EvalErrorKind::Eval) {
                return Err(unimplemented(&format!("a constant substitution that fails with: {}", e.message)));
            }
            // `getLevelBound(body, Context.Empty)`, not SANY's own level (`:330`), for the same
            // reason as `fold_module`: SANY's rule drops an argument the body never uses, so
            // `PrintT(ENABLED A)` is constant to SANY while `getLevelBound` finds the ENABLED.
            if { tool.ev(&mut locals, out).level_bound(body, &Ctx::EMPTY) }.map_err(uncaught)? == 0 {
                return Ok(());
            }
            let addendum = match e.kind {
                EvalErrorKind::Eval => String::new(),
                _ => format!(" - specifically: {}", e.message),
            };
            let (c, o) = names();
            Err(SpecError::Config { ec: Ec::TLC_CONFIG_SUBSTITUTION_NON_CONSTANT, params: vec![c, o, addendum] })
        }
    }
}

/// What `defns` holds after `CfgBind`: the name-keyed table every cfg identifier resolves
/// against (`Defns`). A `None` entry is one TLC `put` with a `null` value.
type Defns = std::collections::BTreeMap<Atom, Option<OpBinding>>;

/// One predicate the cfg named: its expression, the context splitting it needs, and the
/// definition it came from (absent for a conjunct of SPECIFICATION).
struct Pred {
    expr: ExprId,
    ctx: Ctx,
    op_def: Option<OpDefId>,
    /// The `SubstInNode`s `Specs.addSubsts` wraps the predicate in, outermost first.
    wraps: Box<[ExprId]>,
}

/// `processConfig` (`SpecProcessor.java:782-955`): INIT/NEXT/SPECIFICATION and the named
/// checks. An empty cfg binds nothing, but a spec with variables still needs an INIT.
fn process_config(
    config: &ModelConfig,
    extras: &CliSpecExtras,
    tool: &mut Tool,
    defns: &Defns,
    unprocessed: &Defns,
    out: &dyn Report,
) -> Result<(), SpecError> {
    let graph = tool.graph.clone();
    let mut pass = ConfigPass {
        init_preds: Vec::new(),
        next_pred: None,
        invariants: Vec::new(),
        implied_inits: Vec::new(),
        implied_actions: Vec::new(),
        implied_temporals: Vec::new(),
        temporals: Vec::new(),
        temporal_tags: Vec::new(),
        property_names: config.properties.clone(),
        under_property: Vec::new(),
        wraps: Vec::new(),
    };
    pass.invariants(config, tool, defns, out)?;
    let mut spec_def = None;
    match config.specification.as_deref().filter(|s| !s.is_empty()) {
        None => pass.init_and_next(config, tool, defns)?,
        Some(spec) => {
            if config.init.as_deref().is_some_and(|s| !s.is_empty()) || config.next.as_deref().is_some_and(|s| !s.is_empty()) {
                return Err(SpecError::Failure { ec: Ec::TLC_CONFIG_NOT_BOTH_SPEC_AND_INIT });
            }
            match defn_of(defns, &graph, spec) {
                Some(OpBinding::Replaced(d)) => {
                    if !graph.op_def(d).params.is_empty() {
                        return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG, params: vec![spec.to_string()] });
                    }
                    let body = graph.op_def(d).body.expect("a user definition has a body");
                    spec_def = Some((spec.to_string(), graph.op_def(d).loc.tlc_text(graph.interner())));
                    pass.config_spec(body, &Ctx::EMPTY, false, tool, out)?;
                }
                None => {
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED,
                        params: vec!["name".to_string(), spec.to_string()],
                    });
                }
                Some(other) => {
                    let shown = binding_string(tool, &other, out)?;
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_ID_HAS_VALUE,
                        params: vec!["value".to_string(), spec.to_string(), shown],
                    });
                }
            }
        }
    }
    pass.properties(config, tool, defns, out)?;
    // `:891-902`: the two completeness checks, in TLC's order.
    let has_checks = !pass.implied_actions.is_empty() || !pass.invariants.is_empty() || !pass.implied_temporals.is_empty();
    if pass.init_preds.is_empty() && (!pass.implied_inits.is_empty() || has_checks || tool.var_count() != 0) {
        return Err(SpecError::Failure { ec: Ec::TLC_CONFIG_MISSING_INIT });
    }
    if pass.next_pred.is_none() && has_checks {
        return Err(SpecError::Failure { ec: Ec::TLC_CONFIG_MISSING_NEXT });
    }
    // `:904-916`: a lone PROPERTY whose formula every fairness conjunct of SPECIFICATION
    // came from is implied by the specification, which TLC warns about.
    if let Some((spec_name, spec_loc)) = &spec_def
        && config.properties.len() == 1
        && !pass.temporals.is_empty()
        && pass.temporal_tags.iter().all(|&t| t)
    {
        let live_name = &config.properties[0];
        if let Some(OpBinding::Replaced(d)) = defn_of(defns, &graph, live_name) {
            let live_loc = graph.op_def(d).loc.tlc_text(graph.interner());
            out.warning(Ec::TLC_LIVE_FORMULA_AND_FAIRNESS_TAUTOLOGY, &[live_name, &live_loc, spec_name, spec_loc])
                .map_err(warning_as_error)?;
        }
    }
    // `specObj.getInvariants(this)` (`SpecProcessor.java:919-940`): the `-inv` expressions,
    // after the cfg's invariants, each under its operator's name.
    let mut cli_invariants = Vec::new();
    let mut with_cli = defns.clone();
    for e in graph.debugger_exprs() {
        match e {
            tlars_sany::graph::DebuggerExpr::Op(d) => {
                let def = graph.op_def(*d);
                // `processModuleOverrides(bpModule, emt)`, as in `config_possible`.
                if graph.is_late(def.module) {
                    java_overrides(&graph, graph.modules().map(|(_, m)| m), &mut tool.bindings.bodies, &mut with_cli);
                }
                let name = graph.interner().text(def.name).to_string();
                cli_invariants.push(NamedCheck {
                    name: def.name,
                    shown: name.into(),
                    expr: def.body.expect("a user definition has a body"),
                    ctx: Ctx::EMPTY,
                    op_def: Some(*d),
                    internal: true,
                    wraps: Box::new([]),
                });
            }
            tlars_sany::graph::DebuggerExpr::Failed(cause) => {
                return Err(SpecError::FailureWithCause { ec: Ec::TLC_PARSING_FAILED2, cause: cause.clone() });
            }
            // `new Action(opDef.getBody(), ..)`; the pinned TLC has no local variable names.
            tlars_sany::graph::DebuggerExpr::Null => {
                return Err(SpecError::Unexpected {
                    class: "java.lang.NullPointerException",
                    message: "Cannot invoke \"tla2sany.semantic.OpDefNode.getBody()\" because \"<local2>\" is null".to_string(),
                });
            }
            tlars_sany::graph::DebuggerExpr::Unimplemented(what) => return Err(unimplemented(what)),
        }
    }
    // `processModelConstraints`: the command line's constraints go into `defns` under their
    // names and after the cfg's in the list (`SpecProcessor.java:1898-1903`).
    let mut constraint_names = config.constraints.clone();
    for c in &extras.constraints {
        let d = cli_op_def(&graph, &c.module, &c.operator).map_err(general_failure)?;
        with_cli.insert(graph.op_def(d).name, Some(OpBinding::Replaced(d)));
        constraint_names.push(graph.interner().text(graph.op_def(d).name).to_string());
    }
    let mut model_constraints = named_checks(&constraint_names, tool, &with_cli, out, "constraint")?;
    let mut action_constraints = named_checks(&config.action_constraints, tool, &with_cli, out, "action constraint")?;
    tool.rl_reward = config_rl_reward(config, tool, unprocessed)?;
    tool.periodic = config_periodic(config, tool, unprocessed)?;
    config_possible(config, tool, &mut with_cli, &mut model_constraints, &mut action_constraints)?;
    let defns = &with_cli;
    let alias = config_alias(config, tool, defns, out);
    let view = match config_view(config, tool, defns)? {
        None => cli_view(extras, tool)?,
        view => view,
    };
    let symmetry = config_symmetry(config, tool, unprocessed, out)?;
    let (postconditions, postcondition_error) = config_postconditions(config, tool, defns, out);
    let (cli_postconditions, cli_postcondition_error) = cli_postconditions(extras, tool, out);
    let postcondition_error = cli_postcondition_error.or(postcondition_error);
    let counter_example = config_counter_example(tool, defns);

    // `deadlock = deadlock && tool.getModelConfig().getCheckDeadlock()` (`TLC.java:1408`).
    tool.globals.check_deadlock = tool.globals.check_deadlock && config.check_deadlock.unwrap_or(true);
    let ConfigPass { init_preds, next_pred, invariants, implied_inits, implied_actions, implied_temporals, temporals, .. } = pass;
    tool.invariants = invariants.into_iter().map(PassCheck::into_named).chain(cli_invariants).collect();
    tool.implied_inits = implied_inits.into_iter().map(PassCheck::into_named).collect();
    tool.implied_actions = implied_actions.into_iter().map(PassCheck::into_named).collect();
    tool.model_constraints = model_constraints.into();
    tool.action_constraints = action_constraints.into();
    tool.view = view;
    tool.alias = alias;
    tool.symmetry_keeps_shapes = crate::symmetry::moves_only_untyped(&symmetry, &tool.model_values);
    tool.symmetry = symmetry;
    tool.postconditions = postconditions;
    tool.cli_postconditions = cli_postconditions;
    tool.postcondition_error = postcondition_error;
    tool.counter_example = counter_example;
    tool.temporal = crate::tool::Temporal {
        fairness: temporals.into_iter().map(|p| (p.expr, p.ctx)).collect(),
        properties: implied_temporals
            .into_iter()
            .map(|c| crate::tool::TemporalCheck { name: c.name, shown: c.shown.into(), expr: c.pred.expr, ctx: c.pred.ctx })
            .collect(),
        spec: spec_def,
    };
    // The `Tool` constructor's splitting (`Tool.java:224-240`). Only the next-state
    // relation is split; `getInitStateSpec()` hands the initial predicates over as they are,
    // so an init predicate that is not a boolean fails during generation, not here.
    let mut actions = Vec::new();
    {
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        let mut ev = tool.ev(&mut locals, out);
        if let Some(next) = &next_pred {
            crate::actions::split_wrapped_next(&mut ev, next.expr, &next.ctx, next.op_def, &next.wraps, &mut actions).map_err(uncaught)?;
        }
    }
    tool.init_actions =
        init_preds.iter().enumerate().map(|(i, p)| crate::actions::init_action(&graph, i, p.expr, &p.ctx, p.op_def, &p.wraps)).collect();
    tool.actions = actions.into();
    tool.next_state_spec = next_pred.map(|p| (p.expr, p.ctx));
    // `AbstractChecker`'s constructor: `CostModelCreator.create(tool)` before the search.
    if tool.globals.coverage.is_some() {
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        let mut ev = tool.ev(&mut locals, out);
        let model = crate::coverage::create(&mut ev).map_err(uncaught)?;
        tool.coverage = Some(model);
    }
    Ok(())
}

/// What `processConfig` collects before the completeness checks.
struct ConfigPass {
    init_preds: Vec<Pred>,
    next_pred: Option<Pred>,
    invariants: Vec<PassCheck>,
    implied_inits: Vec<PassCheck>,
    implied_actions: Vec<PassCheck>,
    implied_temporals: Vec<PassCheck>,
    temporals: Vec<Pred>,
    /// Per entry of `temporals`, whether a PROPERTY name was on the way to it (the
    /// `PROPERTY` auxiliary `processConfigSpec` tags the `Action` with).
    temporal_tags: Vec<bool>,
    /// The cfg's PROPERTY names, which that tagging compares the walk's names with.
    property_names: Vec<String>,
    /// `processConfigSpec`'s `stack` of `OpApplNode`s: whether one of the names on the
    /// way down is a PROPERTY name.
    under_property: Vec<bool>,
    /// The `SubstInNode`s the walk is under, outermost first: the `subs` list
    /// `Specs.addSubsts` wraps a predicate in, in wrapping order reversed.
    wraps: Vec<ExprId>,
}

/// A check `processConfigInvariants` or `processConfigProps` collects: the `Action`'s name
/// (the cfg name), the name its violation message prints, and the predicate.
struct PassCheck {
    name: Atom,
    shown: String,
    pred: Pred,
}

impl PassCheck {
    fn into_named(self) -> NamedCheck {
        NamedCheck {
            name: self.name,
            shown: self.shown.into(),
            expr: self.pred.expr,
            ctx: self.pred.ctx,
            op_def: self.pred.op_def,
            internal: false,
            wraps: self.pred.wraps,
        }
    }
}

impl ConfigPass {
    /// The context a predicate found under `self.wraps` is evaluated in: the wrappers'
    /// substitutions, outermost first, each bound over the context so far, as
    /// `getNextStates` binds them on its way through the `Specs.addSubsts` wrappers. TLC's
    /// walk itself resolves names and levels without them.
    fn bound(&self, c: &Ctx, tool: &Tool, out: &dyn Report) -> Ctx {
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        let mut ev = tool.ev(&mut locals, out);
        let mut c1 = c.clone();
        for &w in &self.wraps {
            let (ExprNode::SubstIn { substs, .. } | ExprNode::APSubstIn { substs, .. }) = tool.graph.expr(w) else {
                unreachable!("the walk pushes substitution nodes only")
            };
            c1 = ev.subst_context(substs, &c1, crate::cost::CmId::DO_NOT_RECORD, false, false);
        }
        c1
    }

    /// `processConfigInvariants` (`SpecProcessor.java:1004-1045`).
    fn invariants(&mut self, config: &ModelConfig, tool: &Tool, defns: &Defns, out: &dyn Report) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        for name in &config.invariants {
            match defn_of(defns, &graph, name) {
                Some(OpBinding::Replaced(d)) => {
                    if !graph.op_def(d).params.is_empty() {
                        return Err(SpecError::Config {
                            ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG,
                            params: vec!["invariant".to_string(), name.clone()],
                        });
                    }
                    // An invariant must be a state predicate. TLC adds a note about its own
                    // level-checking bug when the body has level parameters; the graph does
                    // not carry `levelParams` yet, so the note is never added.
                    if graph.op_level(d) >= Level::Action {
                        let shown = graph.interner().text(graph.op_def(d).name).to_string();
                        return Err(SpecError::Config { ec: Ec::TLC_INVARIANT_VIOLATED_LEVEL, params: vec![shown] });
                    }
                    let body = graph.op_def(d).body.expect("a user definition has a body");
                    let atom = graph.interner().intern(name);
                    self.invariants.push(PassCheck {
                        name: atom,
                        shown: name.clone(),
                        pred: Pred { expr: body, ctx: Ctx::EMPTY, op_def: Some(d), wraps: Box::new([]) },
                    });
                }
                None => {
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED,
                        params: vec!["invariant".to_string(), name.clone()],
                    });
                }
                Some(OpBinding::Value(Value::Bool(true))) => {
                    out.warning(Ec::TLC_INVARIANT_CONSTANT_LEVEL, &[name, "TRUE"]).map_err(warning_as_error)?;
                }
                Some(other) => {
                    let shown = binding_string(tool, &other, out)?;
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_ID_HAS_VALUE,
                        params: vec!["invariant".to_string(), name.clone(), shown],
                    });
                }
            }
        }
        Ok(())
    }

    /// The PROPERTY loop of `processConfig` (`SpecProcessor.java:815-838`).
    fn properties(&mut self, config: &ModelConfig, tool: &Tool, defns: &Defns, out: &dyn Report) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        for name in &config.properties {
            match defn_of(defns, &graph, name) {
                Some(OpBinding::Replaced(d)) => {
                    if !graph.op_def(d).params.is_empty() {
                        return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG, params: vec![name.clone()] });
                    }
                    if graph.op_level(d) == Level::State {
                        out.warning(Ec::TLC_LIVE_FORMULA_STATE_LEVEL, &[name]).map_err(warning_as_error)?;
                    }
                    let body = graph.op_def(d).body.expect("a user definition has a body");
                    // `new Action(..., configName)` interns the cfg name, which the
                    // definition has interned already.
                    let config_name = graph.interner().intern(name);
                    self.config_props(name.clone(), config_name, body, &Ctx::EMPTY, false, tool, out)?;
                }
                None => {
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED,
                        params: vec!["property".to_string(), name.clone()],
                    });
                }
                Some(OpBinding::Value(Value::Bool(true))) => {}
                Some(other) => {
                    let shown = binding_string(tool, &other, out)?;
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_ID_HAS_VALUE,
                        params: vec!["property".to_string(), name.clone(), shown],
                    });
                }
            }
        }
        Ok(())
    }

    /// `processConfigProps` (`SpecProcessor.java:1398-1607`): split a PROPERTY into implied
    /// initial predicates, invariants (`[]P` for a state predicate `P`), implied actions
    /// (`[][A]_v`) and implied temporal formulas. `name` is what a violation prints and
    /// changes as the walk goes down; `config_name` stays the cfg's name.
    ///
    /// As in [`ConfigPass::config_spec`], a substitution is pushed onto the context instead
    /// of wrapping the expression (`Specs.addSubsts`); `substituted` stands for `subs` not
    /// being empty.
    #[expect(clippy::too_many_arguments, reason = "the parameters of TLC's processConfigProps (name, pred, context, subs) and the tool")]
    fn config_props(
        &mut self,
        name: String,
        config_name: Atom,
        pred: ExprId,
        c: &Ctx,
        substituted: bool,
        tool: &Tool,
        out: &dyn Report,
    ) -> Result<(), SpecError> {
        use crate::ctx::Binding;
        use crate::eval::expr::Resolved;
        let graph = tool.graph.clone();
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        match graph.expr(pred) {
            ExprNode::SubstIn { body, .. } | ExprNode::APSubstIn { body, .. } => {
                let body = *body;
                // `subs.cons(pred1)`, with the context left as it is (see `config_spec`).
                self.wraps.push(pred);
                let r = self.config_props(name, config_name, body, c, true, tool, out);
                self.wraps.pop();
                return r;
            }
            ExprNode::LetIn { body, .. } => return self.config_props(name, config_name, *body, c, substituted, tool, out),
            _ => {}
        }
        if let ExprNode::OpAppl { op, args, bound, .. } = graph.expr(pred) {
            let (op, args) = (*op, args.clone());
            let (code, resolved, op_name) = {
                let mut ev = tool.ev(&mut locals, out);
                (ev.opcode(op), ev.lookup(op, c, StateRef::Empty, false), ev.symbol_name(op))
            };
            let is_variable = matches!(op, tlars_sany::graph::SymbolRef::Decl(d)
                if matches!(graph.decl(d).kind, tlars_sany::graph::DeclKind::Variable | tlars_sany::graph::DeclKind::NewVariable));
            if args.is_empty() && !is_variable {
                return match resolved {
                    Resolved::UserOp(d) | Resolved::Binding(Binding::OpDef(d)) => {
                        if !graph.op_def(d).params.is_empty() {
                            return Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_NO_ARGS, params: vec![op_name] });
                        }
                        let body = graph.op_def(d).body.expect("a user definition has a body");
                        self.config_props(op_name, config_name, body, c, substituted, tool, out)
                    }
                    // `val instanceof LazyValue`: an operator argument reached through the
                    // parameterised instantiation below; go on with the argument itself.
                    Resolved::Binding(Binding::Thunk(t)) => {
                        let (e, tc) = (t.expr, t.ctx.clone());
                        self.config_props(name, config_name, e, &tc, substituted, tool, out)
                    }
                    Resolved::Value(Value::Bool(true)) | Resolved::Binding(Binding::Value(Value::Bool(true))) => Ok(()),
                    Resolved::Value(Value::Bool(false)) | Resolved::Binding(Binding::Value(Value::Bool(false))) => {
                        Err(SpecError::Config { ec: Ec::TLC_CONFIG_SPEC_IS_TRIVIAL, params: vec![op_name] })
                    }
                    Resolved::Value(Value::Undef) | Resolved::Binding(Binding::Value(Value::Undef)) => {
                        Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_NOT_IN_SPEC, params: vec![op_name] })
                    }
                    Resolved::Value(v) | Resolved::Binding(Binding::Value(v)) => {
                        let shown = value_string(tool, &v, out)?;
                        Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_IS_EQUAL, params: vec![op_name, shown, "property".to_string()] })
                    }
                    _ => Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_NOT_IN_SPEC, params: vec![op_name] }),
                };
            }
            // Parameterised instantiation (`iwx4yrb9`), not under a substitution.
            if let Resolved::UserOp(d) | Resolved::Binding(Binding::OpDef(d)) = resolved
                && graph.op_def(d).body.is_some()
                && !graph.op_def(d).recursive
                && graph.op_def(d).params.len() == args.len()
                && !substituted
            {
                let body = graph.op_def(d).body.expect("just checked");
                let c1 = tool.ev(&mut locals, out).op_context(d, &args, c, false, crate::cost::CmId::DO_NOT_RECORD);
                return self.config_props(op_name, config_name, body, &c1, substituted, tool, out);
            }
            match code {
                Some(Builtin::BoundedForall) => {
                    let bound = bound.as_deref().expect("a bounded quantifier has bounds");
                    // A domain that is not constant, or fails to evaluate, leaves the
                    // quantifier to the level-based handling below.
                    let contexts = tool.ev(&mut locals, out).contexts(bound, c, StateRef::Empty, StateRef::Empty, EvalControl::CONST);
                    if let Ok(mut contexts) = contexts {
                        let body = args[0].expect_expr();
                        let shown = graph.expr_tlc_text(body);
                        let mut any = false;
                        while let Some(c1) = contexts.next(&mut tool.ev(&mut locals, out)).map_err(uncaught)? {
                            any = true;
                            self.config_props(shown.clone(), config_name, body, &c1, substituted, tool, out)?;
                        }
                        if !any {
                            return Err(SpecError::Failure { ec: Ec::TLC_LIVE_FORMULA_TAUTOLOGY });
                        }
                        return Ok(());
                    }
                }
                Some(Builtin::ConjList | Builtin::Land) => {
                    for a in args.iter() {
                        let conj = a.expect_expr();
                        self.config_props(graph.expr_tlc_text(conj), config_name, conj, c, substituted, tool, out)?;
                    }
                    return Ok(());
                }
                Some(Builtin::Box) => return self.config_props_box(name, config_name, pred, args[0].expect_expr(), c, tool, out),
                Some(Builtin::Nop) => return self.config_props(name, config_name, args[0].expect_expr(), c, substituted, tool, out),
                _ => {}
            }
        }
        let level = tool.ev(&mut locals, out).level_bound(pred, c).map_err(uncaught)?;
        let check = |shown: String| PassCheck {
            name: config_name,
            shown,
            pred: Pred { expr: pred, ctx: self.bound(c, tool, out), op_def: None, wraps: self.wraps.clone().into() },
        };
        match level {
            0 | 1 => self.implied_inits.push(check(name)),
            3 => self.implied_temporals.push(check(name)),
            2 => {
                let code = match graph.expr(pred) {
                    ExprNode::OpAppl { op, .. } => tool.ev(&mut locals, out).opcode(*op),
                    _ => None,
                };
                let ec = match code {
                    Some(Builtin::SquareAct) => Ec::TLC_CONFIG_PROPERTY_ACTION_LEVEL_SQUARE_A_SUB_V,
                    Some(Builtin::AngleAct) => Ec::TLC_CONFIG_PROPERTY_ACTION_LEVEL_ANGLE_A_SUB_V,
                    _ => Ec::TLC_CONFIG_PROPERTY_ACTION_LEVEL,
                };
                let loc = graph.loc(pred).tlc_text(graph.interner());
                return Err(SpecError::Config { ec, params: vec![name, loc] });
            }
            _ => return Err(SpecError::Config { ec: Ec::TLC_CONFIG_PROPERTY_NOT_CORRECTLY_DEFINED, params: vec![name] }),
        }
        Ok(())
    }

    /// The `[]` case of `processConfigProps`: `[][A]_v` is an implied action, `[]P` of
    /// state level an invariant, anything else an implied temporal formula.
    #[expect(clippy::too_many_arguments, reason = "the parameters of TLC's processConfigProps (name, pred, context, subs) and the tool")]
    fn config_props_box(
        &mut self,
        name: String,
        config_name: Atom,
        pred: ExprId,
        box_arg: ExprId,
        c: &Ctx,
        tool: &Tool,
        out: &dyn Report,
    ) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        let mut ev = tool.ev(&mut locals, out);
        let applied = match graph.expr(box_arg) {
            ExprNode::OpAppl { op, args, .. } => Some((*op, args.is_empty())),
            _ => None,
        };
        let check = |shown: String, expr: ExprId| PassCheck {
            name: config_name,
            shown,
            pred: Pred { expr, ctx: self.bound(c, tool, out), op_def: None, wraps: self.wraps.clone().into() },
        };
        if let Some((op, _)) = applied
            && ev.opcode(op) == Some(Builtin::SquareAct)
        {
            // `boxArg1.getArgs().length == 0` never holds for `[A]_v`, so the name stays.
            self.implied_actions.push(check(name, box_arg));
        } else if ev.level_bound(box_arg, c).map_err(uncaught)? < 2 {
            let shown = match applied {
                Some((op, true)) => ev.symbol_name(op),
                _ => name,
            };
            self.invariants.push(check(shown, box_arg));
        } else {
            self.implied_temporals.push(check(name, pred));
        }
        Ok(())
    }

    /// `processConfigInitAndNext` (`SpecProcessor.java:957-1002`).
    fn init_and_next(&mut self, config: &ModelConfig, tool: &Tool, defns: &Defns) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        let one = |name: &str, what: &str| -> Result<Pred, SpecError> {
            match defn_of(defns, &graph, name) {
                None => {
                    Err(SpecError::Config { ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED, params: vec![what.to_string(), name.to_string()] })
                }
                Some(OpBinding::Replaced(d)) => {
                    if !graph.op_def(d).params.is_empty() {
                        return Err(SpecError::Config {
                            ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG,
                            params: vec![what.to_string(), name.to_string()],
                        });
                    }
                    let body = graph.op_def(d).body.expect("a user definition has a body");
                    Ok(Pred { expr: body, ctx: Ctx::EMPTY, op_def: Some(d), wraps: Box::new([]) })
                }
                Some(_) => {
                    Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_MUST_NOT_BE_CONSTANT, params: vec![what.to_string(), name.to_string()] })
                }
            }
        };
        if let Some(name) = config.init.as_deref().filter(|s| !s.is_empty()) {
            self.init_preds.push(one(name, "initial predicate")?);
        }
        if let Some(name) = config.next.as_deref().filter(|s| !s.is_empty()) {
            self.next_pred = Some(one(name, "next state action")?);
        }
        Ok(())
    }

    /// `processConfigSpec` (`SpecProcessor.java:1047-1394`): the structural decomposition of
    /// SPECIFICATION into an initial predicate, one `[][Next]_v` and temporal formulas.
    ///
    /// A substitution is pushed onto the context here instead of wrapping the expression in
    /// a fresh `SubstInNode` (`Specs.addSubsts`); the bindings it makes are the same ones
    /// `getNextStates` would push at generation time, and they are not cachable either way.
    fn config_spec(&mut self, pred: ExprId, c: &Ctx, substituted: bool, tool: &Tool, out: &dyn Report) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        match graph.expr(pred) {
            ExprNode::SubstIn { body, .. } | ExprNode::APSubstIn { body, .. } => {
                let body = *body;
                // `subs.cons(pred1)`: from here on the formula is under a substitution. The
                // context stays as it is, so names and levels below resolve without it.
                self.wraps.push(pred);
                let r = self.config_spec(body, c, true, tool, out);
                self.wraps.pop();
                return r;
            }
            ExprNode::LetIn { body, .. } => return self.config_spec(*body, c, substituted, tool, out),
            ExprNode::OpAppl { .. } => {}
            _ => {}
        }
        if let ExprNode::OpAppl { op, args, .. } = graph.expr(pred) {
            let (op, args) = (*op, args.clone());
            let mut locals = WorkerLocals::new(0, tool.globals.seed);
            let (code, resolved) = {
                let mut ev = tool.ev(&mut locals, out);
                (ev.opcode(op), ev.lookup(op, c, StateRef::Empty, false))
            };
            // `stack.add(pred1)`. TLC compares the node's syntax image with the PROPERTY
            // names; only a bare name can be equal to one, and its image is its name.
            let named = args.is_empty() && {
                let shown = tool.ev(&mut locals, out).symbol_name(op);
                self.property_names.contains(&shown)
            };
            self.under_property.push(named);
            let r = self.config_spec_appl(pred, op, &args, code, resolved, c, substituted, tool, out);
            self.under_property.pop();
            return r;
        }
        self.config_spec_level(pred, c, tool, out)
    }

    /// The `OpApplNode` branch of `processConfigSpec`, with the node on the stack.
    #[expect(clippy::too_many_arguments, reason = "the state of SpecProcessor.processConfigSpec's recursion")]
    fn config_spec_appl(
        &mut self,
        pred: ExprId,
        op: tlars_sany::graph::SymbolRef,
        args: &[ExprOrOpArg],
        code: Option<Builtin>,
        resolved: crate::eval::expr::Resolved,
        c: &Ctx,
        substituted: bool,
        tool: &Tool,
        out: &dyn Report,
    ) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        {
            if args.is_empty() {
                return self.config_spec_name(pred, op, c, substituted, tool, out, resolved);
            }
            // Parameterised instantiation: `Spec == R(42)` where `R(c) == INSTANCE ...`.
            // `subs.isEmpty()` (`SpecProcessor.java:1160`): TLC refuses to expand a
            // parameterised operator inside a substitution rather than walk the body in a
            // context that does not match it.
            if let crate::eval::expr::Resolved::UserOp(d) | crate::eval::expr::Resolved::Binding(crate::ctx::Binding::OpDef(d)) = resolved
                && graph.op_def(d).body.is_some()
                && !graph.op_def(d).recursive
                && graph.op_def(d).params.len() == args.len()
                && !substituted
            {
                let body = graph.op_def(d).body.expect("just checked");
                let mut locals = WorkerLocals::new(0, tool.globals.seed);
                let c1 = {
                    let mut ev = tool.ev(&mut locals, out);
                    ev.op_context(d, args, c, false, crate::cost::CmId::DO_NOT_RECORD)
                };
                return self.config_spec(body, &c1, substituted, tool, out);
            }
            match code {
                Some(Builtin::TemporalExists | Builtin::TemporalForall) => {
                    return Err(SpecError::Failure { ec: Ec::TLC_SPECIFICATION_FEATURES_TEMPORAL_QUANTIFIER });
                }
                Some(Builtin::ConjList | Builtin::Land) => {
                    for a in args.iter() {
                        self.config_spec(a.expect_expr(), c, substituted, tool, out)?;
                    }
                    return Ok(());
                }
                Some(Builtin::Box) => return self.config_spec_box(pred, args, c, tool, out),
                Some(Builtin::Nop) => return self.config_spec(args[0].expect_expr(), c, substituted, tool, out),
                _ => {}
            }
        }
        self.config_spec_level(pred, c, tool, out)
    }

    /// The `args.length == 0` branch: a name that stands for another formula.
    #[expect(clippy::too_many_arguments, reason = "the state of SpecProcessor.processConfigSpec's recursion")]
    fn config_spec_name(
        &mut self,
        pred: ExprId,
        op: tlars_sany::graph::SymbolRef,
        c: &Ctx,
        substituted: bool,
        tool: &Tool,
        out: &dyn Report,
        resolved: crate::eval::expr::Resolved,
    ) -> Result<(), SpecError> {
        use crate::eval::expr::Resolved;
        let graph = tool.graph.clone();
        let name = || {
            let mut locals = WorkerLocals::new(0, tool.globals.seed);
            tool.ev(&mut locals, out).symbol_name(op)
        };
        match resolved {
            Resolved::UserOp(d) | Resolved::Binding(crate::ctx::Binding::OpDef(d)) => {
                if !graph.op_def(d).params.is_empty() {
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_NO_ARGS, params: vec![name()] });
                }
                let body = graph.op_def(d).body.expect("a user definition has a body");
                let mut locals = WorkerLocals::new(0, tool.globals.seed);
                let level = {
                    let mut ev = tool.ev(&mut locals, out);
                    ev.level_bound(body, c).map_err(uncaught)?
                };
                if level == 1 {
                    self.init_preds.push(Pred {
                        expr: body,
                        ctx: self.bound(c, tool, out),
                        op_def: Some(d),
                        wraps: self.wraps.clone().into(),
                    });
                    return Ok(());
                }
                self.config_spec(body, c, substituted, tool, out)
            }
            Resolved::Binding(crate::ctx::Binding::Thunk(t)) => {
                let (e, tc) = (t.expr, t.ctx.clone());
                // `stack.remove(stack.size() - 1)`: the formal parameter's reference is not
                // a name the PROPERTY tagging should see.
                let removed = self.under_property.pop();
                let r = self.config_spec(e, &tc, substituted, tool, out);
                if let Some(b) = removed {
                    self.under_property.push(b);
                }
                r
            }
            Resolved::Value(Value::Bool(true)) | Resolved::Binding(crate::ctx::Binding::Value(Value::Bool(true))) => Ok(()),
            Resolved::Value(Value::Bool(false)) | Resolved::Binding(crate::ctx::Binding::Value(Value::Bool(false))) => {
                Err(SpecError::Config { ec: Ec::TLC_CONFIG_SPEC_IS_TRIVIAL, params: vec![name()] })
            }
            Resolved::Value(Value::Undef) | Resolved::Binding(crate::ctx::Binding::Value(Value::Undef)) => {
                Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_NOT_IN_SPEC, params: vec![name()] })
            }
            Resolved::Value(v) | Resolved::Binding(crate::ctx::Binding::Value(v)) => {
                let shown = value_string(tool, &v, out)?;
                Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_IS_EQUAL, params: vec![name(), shown, "spec".to_string()] })
            }
            _ => {
                let _ = pred;
                Err(SpecError::Config { ec: Ec::TLC_CONFIG_OP_NOT_IN_SPEC, params: vec![name()] })
            }
        }
    }

    /// `[]A`: `[][Next]_v` is the next-state relation, anything else a temporal formula.
    fn config_spec_box(&mut self, pred: ExprId, args: &[ExprOrOpArg], c: &Ctx, tool: &Tool, out: &dyn Report) -> Result<(), SpecError> {
        let graph = tool.graph.clone();
        let box_arg = args[0].expect_expr();
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        if let ExprNode::OpAppl { op, args: inner, .. } = graph.expr(box_arg) {
            let (op, inner) = (*op, inner.clone());
            // TLC cannot handle `[]S` for a constant- or state-level formula.
            if graph.level(box_arg) <= Level::State {
                let shown = graph.expr_tlc_text(box_arg);
                return Err(SpecError::Config { ec: Ec::TLC_LIVE_CANNOT_HANDLE_FORMULA, params: vec![shown] });
            }
            let code = tool.ev(&mut locals, out).opcode(op);
            if code == Some(Builtin::SquareAct) {
                let action = inner[0].expect_expr();
                let subscript = inner[1].expect_expr();
                // The collector binds the substitutions of `subs` over the context first.
                check_subscript(tool, subscript, &self.bound(c, tool, out), out)?;
                if self.next_pred.is_some() {
                    return Err(SpecError::Failure { ec: Ec::TLC_CANT_HANDLE_TOO_MANY_NEXT_STATE_RELS });
                }
                self.next_pred = Some(Pred { expr: action, ctx: self.bound(c, tool, out), op_def: None, wraps: self.wraps.clone().into() });
                return Ok(());
            }
        }
        self.temporals.push(Pred { expr: pred, ctx: self.bound(c, tool, out), op_def: None, wraps: self.wraps.clone().into() });
        self.temporal_tags.push(false);
        Ok(())
    }

    /// The level-based tail of `processConfigSpec`.
    fn config_spec_level(&mut self, pred: ExprId, c: &Ctx, tool: &Tool, out: &dyn Report) -> Result<(), SpecError> {
        let mut locals = WorkerLocals::new(0, tool.globals.seed);
        let level = {
            let mut ev = tool.ev(&mut locals, out);
            ev.level_bound(pred, c).map_err(uncaught)?
        };
        match level {
            0 | 1 => {
                self.init_preds.push(Pred { expr: pred, ctx: self.bound(c, tool, out), op_def: None, wraps: self.wraps.clone().into() });
                Ok(())
            }
            3 => {
                self.temporals.push(Pred { expr: pred, ctx: self.bound(c, tool, out), op_def: None, wraps: self.wraps.clone().into() });
                self.temporal_tags.push(self.under_property.iter().any(|&b| b));
                Ok(())
            }
            _ => {
                let shown = tool.graph.expr_tlc_text(pred);
                Err(SpecError::Config { ec: Ec::TLC_CANT_HANDLE_CONJUNCT, params: vec![shown] })
            }
        }
    }
}

/// `SubscriptCollector` (`SpecProcessor.java:1180-1344`): the variables a `[][Next]_v`
/// subscript mentions, and the warning per variable it leaves out.
fn check_subscript(tool: &Tool, subscript: ExprId, c: &Ctx, out: &dyn Report) -> Result<(), SpecError> {
    let mut found = Vec::new();
    let mut locals = WorkerLocals::new(0, tool.globals.seed);
    let collected = {
        let mut ev = tool.ev(&mut locals, out);
        collect_subscript(&mut ev, subscript, c, &mut found)
    };
    if collected.is_err() {
        out.warning(Ec::TLC_COULD_NOT_DETERMINE_SUBSCRIPT, &[]).map_err(warning_as_error)?;
        return Ok(());
    }
    for (i, &name) in tool.vars.names.iter().enumerate() {
        if !found.contains(&tool.vars.slot(i)) {
            let text = tool.graph.interner().text(name).to_string();
            out.warning(Ec::TLC_SUBSCRIPT_CONTAIN_NO_STATE_VAR, &[&text]).map_err(warning_as_error)?;
        }
    }
    Ok(())
}

/// `SubscriptCollector.enter`. The `Assert.fail(TLC_CANT_HANDLE_SUBSCRIPT, ...)` it raises on
/// an expression it cannot walk is caught by the caller as "could not determine".
fn collect_subscript(ev: &mut crate::eval::Ev<'_>, subscript: ExprId, c: &Ctx, found: &mut Vec<crate::state::VarSlot>) -> Result<(), ()> {
    if let Some(slot) = ev.get_var_slot(subscript, c, false) {
        found.push(slot);
        return Ok(());
    }
    let graph = ev.tool().graph.clone();
    match graph.expr(subscript) {
        ExprNode::OpAppl { op, args, .. } => {
            let (op, args) = (*op, args.clone());
            match ev.opcode(op) {
                Some(Builtin::Tuple) => {
                    for a in args.iter() {
                        collect_subscript(ev, a.expect_expr(), c, found)?;
                    }
                    Ok(())
                }
                // Any other built-in operator is ignored.
                Some(_) => Ok(()),
                None => match ev.lookup(op, c, StateRef::Empty, false) {
                    crate::eval::expr::Resolved::UserOp(d) | crate::eval::expr::Resolved::Binding(crate::ctx::Binding::OpDef(d)) => {
                        let Some(body) = graph.op_def(d).body else { return Ok(()) };
                        let c1 = ev.op_context(d, &args, c, false, crate::cost::CmId::DO_NOT_RECORD);
                        collect_subscript(ev, body, &c1, found)
                    }
                    crate::eval::expr::Resolved::Binding(crate::ctx::Binding::Thunk(t)) => {
                        let (e, tc) = (t.expr, t.ctx.clone());
                        collect_subscript(ev, e, &tc, found)
                    }
                    // An overridden operator is ignored.
                    _ => Ok(()),
                },
            }
        }
        ExprNode::SubstIn { substs, body, .. } | ExprNode::APSubstIn { substs, body, .. } => {
            let body = *body;
            let c1 = ev.subst_context(substs, c, crate::cost::CmId::DO_NOT_RECORD, false, false);
            collect_subscript(ev, body, &c1, found)
        }
        ExprNode::LetIn { body, .. } | ExprNode::Label { body, .. } => collect_subscript(ev, *body, c, found),
        _ => Err(()),
    }
}

/// `processModelConstraints` / `processActionConstraints` (`SpecProcessor.java:2196-2260`):
/// each name must be a 0-arity definition.
fn named_checks(names: &[String], tool: &Tool, defns: &Defns, out: &dyn Report, what: &str) -> Result<Vec<NamedCheck>, SpecError> {
    let graph = tool.graph.clone();
    let mut checks = Vec::new();
    for name in names {
        match defn_of(defns, &graph, name) {
            Some(OpBinding::Replaced(d)) => {
                if !graph.op_def(d).params.is_empty() {
                    return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG, params: vec![what.to_string(), name.clone()] });
                }
                let body = graph.op_def(d).body.expect("a user definition has a body");
                checks.push(NamedCheck {
                    name: graph.interner().intern(name),
                    shown: name.as_str().into(),
                    expr: body,
                    ctx: Ctx::EMPTY,
                    op_def: Some(d),
                    internal: false,
                    wraps: Box::new([]),
                });
            }
            None => {
                return Err(SpecError::Config { ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED, params: vec![what.to_string(), name.clone()] });
            }
            // A constraint that folded to TRUE is accepted and contributes nothing; any
            // other value is rejected (`SpecProcessor.java:1684-1692`).
            Some(OpBinding::Value(Value::Bool(true))) => {}
            Some(other) => {
                let shown = binding_string(tool, &other, out)?;
                return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_HAS_VALUE, params: vec![what.to_string(), name.clone(), shown] });
            }
        }
    }
    Ok(checks)
}

/// `processConfigPossible` (`SpecProcessor.java:1763-1892`). Every name must be a 0-arity,
/// non-temporal definition.
///
/// The module TLC then generates, which wraps each name in `_Possible!_Track` and
/// `_Possible!_CheckName`, is in the graph already ([`SemanticGraph::possible`]). Its `_Track`
/// definitions become constraints and its `_CheckName` definitions post-conditions. It is
/// built with the spec, so the strings of `_Possible` and its dependencies are interned before
/// those the constant definitions make, and not after them as in TLC.
fn config_possible(
    config: &ModelConfig,
    tool: &mut Tool,
    defns: &mut Defns,
    model_constraints: &mut Vec<NamedCheck>,
    action_constraints: &mut Vec<NamedCheck>,
) -> Result<(), SpecError> {
    let graph = tool.graph.clone();
    let Some(generated) = graph.possible() else { return Ok(()) };
    let mut predicates = Vec::new();
    for name in &config.possible {
        let fail = |ec: Ec| SpecError::Config { ec, params: vec!["possible".to_string(), name.clone()] };
        match defn_of(defns, &graph, name) {
            None => return Err(fail(Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED)),
            Some(OpBinding::Replaced(d)) => {
                if !graph.op_def(d).params.is_empty() {
                    return Err(fail(Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG));
                }
                // https://github.com/tlaplus/tlaplus/issues/827
                if graph.op_level(d) >= Level::Temporal {
                    return Err(SpecError::Config {
                        ec: Ec::TLC_CONFIG_ID_HAS_VALUE,
                        params: vec![
                            "possible".to_string(),
                            name.clone(),
                            "a temporal formula; only state- and action-level predicates are supported".to_string(),
                        ],
                    });
                }
                predicates.push(d);
            }
            Some(_) => return Err(fail(Ec::TLC_CONFIG_ID_MUST_NOT_BE_CONSTANT)),
        }
    }
    let ops = match generated {
        Ok(ops) => ops,
        Err(PossibleFailure::Message(m)) => {
            return Err(SpecError::Config { ec: Ec::TLC_PARSING_FAILED2, params: vec![m.clone()] });
        }
        Err(PossibleFailure::Cause(cause)) => {
            return Err(SpecError::FailureWithCause { ec: Ec::TLC_PARSING_FAILED2, cause: cause.clone() });
        }
    };
    // `processModuleOverrides(module, emt)` binds the methods of every module again, so a
    // cfg's `lhs <- [Mod] rhs` on a definition that has one is lost here.
    java_overrides(&graph, graph.modules().map(|(_, m)| m), &mut tool.bindings.bodies, defns);
    let body = |d: OpDefId| graph.op_def(d).body.expect("a user definition has a body");
    let mut checks = Vec::new();
    for (&predicate, op) in predicates.iter().zip(ops.iter()) {
        // State-level predicates are tracked per state, so that a state with no successor
        // counts; the others per transition.
        let list = if graph.op_level(predicate) <= Level::State { &mut *model_constraints } else { &mut *action_constraints };
        let name = graph.op_def(op.track).name;
        list.push(NamedCheck {
            name,
            shown: graph.interner().text(name).to_string().into(),
            expr: body(op.track),
            ctx: Ctx::EMPTY,
            op_def: Some(op.track),
            internal: false,
            wraps: Box::new([]),
        });
        checks.push(PossibleCheck { name: graph.op_def(predicate).name, predicate: body(predicate), check: body(op.check) });
    }
    tool.possible = checks.into();
    Ok(())
}

/// `processRLReward` (`SpecProcessor.java:1610-1637`). The name resolves against the
/// snapshot taken before `processConstantDefns`, so a constant-level definition is still a
/// definition here and is accepted.
fn config_rl_reward(config: &ModelConfig, tool: &Tool, unprocessed: &Defns) -> Result<Option<ExprId>, SpecError> {
    let Some(name) = config.rl_reward.as_deref().filter(|s| !s.is_empty()) else { return Ok(None) };
    let graph = tool.graph.clone();
    let fail = |ec: Ec| SpecError::Config { ec, params: vec!["rlreward".to_string(), name.to_string()] };
    match defn_of(unprocessed, &graph, name) {
        None => Err(fail(Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED)),
        Some(OpBinding::Replaced(d)) if !graph.op_def(d).params.is_empty() => Err(fail(Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG)),
        Some(OpBinding::Replaced(d)) => Ok(graph.op_def(d).body),
        Some(_) => Err(fail(Ec::TLC_CONFIG_ID_MUST_NOT_BE_CONSTANT)),
    }
}

/// `processPeriodic` (`SpecProcessor.java:1639-1656`), which casts what the snapshot holds
/// to an `OpDefNode` without asking.
fn config_periodic(config: &ModelConfig, tool: &Tool, unprocessed: &Defns) -> Result<Option<ExprId>, SpecError> {
    let Some(name) = config.periodic.as_deref().filter(|s| !s.is_empty()) else { return Ok(None) };
    let graph = tool.graph.clone();
    let fail = |ec: Ec| SpecError::Config { ec, params: vec!["periodic".to_string(), name.to_string()] };
    match defn_of(unprocessed, &graph, name) {
        None => Err(fail(Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED)),
        Some(OpBinding::Replaced(d)) if !graph.op_def(d).params.is_empty() => Err(fail(Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG)),
        Some(OpBinding::Replaced(d)) => Ok(graph.op_def(d).body),
        Some(_) => Err(unimplemented("the ClassCastException of a _PERIODIC that names an overridden definition (M5)")),
    }
}

/// `Spec.hasAlias` + `Spec.getAliasSpec` (`Spec.java:274-304`). TLC calls `getAliasSpec`
/// once per printed trace state, so the lookup's failure is carried instead of raised: the
/// name resolves against `defns`, which means a constant-level ALIAS has been folded to a
/// value and fails as a constant.
fn config_alias(config: &ModelConfig, tool: &Tool, defns: &Defns, out: &dyn Report) -> Option<crate::tool::AliasSpec> {
    let name = config.alias.as_deref().filter(|s| !s.is_empty())?;
    let graph = tool.graph.clone();
    let fail = |ec: Ec| Err(out.text(ec, &["alias", name]));
    let body = match defn_of(defns, &graph, name) {
        None => fail(Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED),
        Some(OpBinding::Replaced(d)) if !graph.op_def(d).params.is_empty() => fail(Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG),
        Some(OpBinding::Replaced(d)) => Ok(graph.op_def(d).body.expect("a user definition has a body")),
        Some(_) => fail(Ec::TLC_CONFIG_ID_MUST_NOT_BE_CONSTANT),
    };
    Some(crate::tool::AliasSpec { body, trace_symbol: trace_symbol(&graph) })
}

/// `emt.getContext("TLCExt").getSymbol("Trace")`: the symbol `evalAlias` binds the printed
/// prefix to, or `None` when the module is not in scope and `Trace` cannot appear.
fn trace_symbol(graph: &SemanticGraph) -> Option<SymbolRef> {
    let (_, module) = graph.modules().find(|(_, m)| &*graph.interner().text(m.name) == "TLCExt")?;
    let d = *module.op_defs.iter().find(|&&d| &*graph.interner().text(graph.op_def(d).name) == "Trace")?;
    Some(SymbolRef::OpDef(d))
}

/// `Spec.getPostConditionSpecs` (`Spec.java:406-435`), which `checkPostCondition` calls
/// when the search is over. Every name must be a 0-arity definition of `defns`; the first
/// one that is not raises an `Assert.fail` that escapes `checkPostCondition`, so TLC then
/// checks nothing at all. The lookups are pure, so they run here and the message waits.
fn config_postconditions(config: &ModelConfig, tool: &Tool, defns: &Defns, out: &dyn Report) -> (Box<[NamedCheck]>, Option<EvalError>) {
    let graph = tool.graph.clone();
    let mut checks = Vec::new();
    for name in &config.postconditions {
        // `Assert.fail(ec, new String[] { "post condition", name })`: the exception keeps its
        // parameters, which `printTLCRuntimeException` prints them from.
        let fail = |ec: Ec| {
            let params = ["post condition", name.as_str()];
            Some(EvalError::runtime_with_params(ec, out.text(ec, &params), params.iter().map(|p| p.to_string()).collect()))
        };
        match defn_of(defns, &graph, name) {
            None => return (Box::new([]), fail(Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED)),
            Some(OpBinding::Replaced(d)) => {
                if !graph.op_def(d).params.is_empty() {
                    return (Box::new([]), fail(Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG));
                }
                let body = graph.op_def(d).body.expect("a user definition has a body");
                checks.push(NamedCheck {
                    name: graph.interner().intern(name),
                    shown: name.as_str().into(),
                    expr: body,
                    ctx: Ctx::EMPTY,
                    op_def: Some(d),
                    internal: false,
                    wraps: Box::new([]),
                });
            }
            // `processModuleOverrides` puts a `defns` entry only for a definition that has a
            // matching Java method; tlars binds every definition of a `tlc2.module` class,
            // so a name that lands here may well be an ordinary definition for TLC.
            Some(OpBinding::Unimplemented { .. }) => {
                let what = format!("the Java override of the POSTCONDITION {name} (M3 unit 6)");
                return (Box::new([]), Some(EvalError::unimplemented(what)));
            }
            Some(_) => return (Box::new([]), fail(Ec::TLC_CONFIG_ID_MUST_NOT_BE_CONSTANT)),
        }
    }
    (checks.into(), None)
}

/// `ParameterizedSpecObj.getPostConditionSpecs` (`:192-209`), which TLC calls when it checks
/// the postconditions, so a lookup that fails is an exception of that check. Each one is the
/// operator's body under its own name.
fn cli_postconditions(extras: &CliSpecExtras, tool: &Tool, out: &dyn Report) -> (Box<[NamedCheck]>, Option<EvalError>) {
    let graph = tool.graph.clone();
    let mut checks = Vec::new();
    for pc in &extras.postconditions {
        match cli_op_def(&graph, &pc.module, &pc.operator) {
            Ok(d) => checks.push(NamedCheck {
                name: graph.op_def(d).name,
                shown: pc.operator.as_str().into(),
                expr: graph.op_def(d).body.expect("a user definition has a body"),
                ctx: Ctx::EMPTY,
                op_def: Some(d),
                internal: false,
                wraps: Box::new([]),
            }),
            Err(message) => {
                let text = out.text(Ec::GENERAL, &[&message]);
                return (Box::new([]), Some(EvalError::runtime_with_params(Ec::GENERAL, text, vec![message])));
            }
        }
    }
    (checks.into(), None)
}

/// `getViewSpec()` with no VIEW in the cfg: the one `-loadTrace` gave (`Spec.java:244-256`).
fn cli_view(extras: &CliSpecExtras, tool: &Tool) -> Result<Option<NamedCheck>, SpecError> {
    let Some((module, operator)) = &extras.view else { return Ok(None) };
    let graph = tool.graph.clone();
    let d = cli_op_def(&graph, module, operator).map_err(general_failure)?;
    let def = graph.op_def(d);
    if !def.params.is_empty() {
        let name = graph.interner().text(def.name).to_string();
        return Err(SpecError::Config { ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG, params: vec!["view function".to_string(), name] });
    }
    Ok(Some(NamedCheck {
        name: def.name,
        shown: operator.as_str().into(),
        expr: def.body.expect("a user definition has a body"),
        ctx: Ctx::EMPTY,
        op_def: Some(d),
        internal: false,
        wraps: Box::new([]),
    }))
}

/// `Spec.getCounterExampleDef()` (`Spec.java:337-356`). `processModuleOverrides` leaves an
/// `EvaluatingValue` under the name only for `TLCExt!CounterExample`'s Java method, so a
/// definition of the spec's own fails the check whatever the cfg asks for.
///
/// TLC asks this only once the search is over, so the lookup must not intern the name: a
/// token handed out here would shift every string the run interns afterwards.
fn config_counter_example(tool: &Tool, defns: &Defns) -> CounterExampleDef {
    let Some(name) = tool.graph.interner().interned("CounterExample") else { return CounterExampleDef::Absent };
    match defns.get(&name).cloned().flatten() {
        None => CounterExampleDef::Absent,
        Some(OpBinding::Native(_) | OpBinding::Unimplemented { .. }) => match override_def(&tool.graph, name) {
            Some(d) => CounterExampleDef::Evaluating(d),
            // Unreachable: the entry is there because a module with a Java class has a
            // definition of that name.
            None => CounterExampleDef::NotEvaluating,
        },
        Some(_) => CounterExampleDef::NotEvaluating,
    }
}

/// `((EvaluatingValue) defns.get(name)).getOpDef()`: the definition `processModuleOverrides`
/// bound the method to. It walks the modules in the same order, so a name several modules
/// with a Java class define resolves to the last binding, as `defns` does.
fn override_def(graph: &SemanticGraph, name: Atom) -> Option<OpDefId> {
    let mut found = None;
    for (id, m) in graph.modules() {
        let module = graph.interner().text(m.name);
        if crate::modules::java_override(&module, &graph.interner().text(name)).is_none() {
            continue;
        }
        if let Some(d) = graph.module_op_def(id, name) {
            found = Some(d);
        }
    }
    found
}

/// `Tool.getSymmetryPerms` (`Tool.java:3836-3943`), the other half of what
/// `TLCStateMut.setTool` computes. The name resolves against `unprocessedDefns`, the
/// snapshot taken *before* `processConstantDefns`, so a constant-level symmetry definition
/// is still a definition here — unlike VIEW and ALIAS.
fn config_symmetry(
    config: &ModelConfig,
    tool: &Tool,
    unprocessed: &Defns,
    out: &dyn Report,
) -> Result<Box<[crate::symmetry::MvPerm]>, SpecError> {
    let Some(name) = config.symmetry.as_deref().filter(|s| !s.is_empty()) else { return Ok(Box::new([])) };
    let graph = tool.graph.clone();
    let d = match defn_of(unprocessed, &graph, name) {
        None => {
            return Err(SpecError::Config {
                ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED,
                params: vec!["symmetry function".to_string(), name.to_string()],
            });
        }
        Some(OpBinding::Replaced(d)) => d,
        // `Assert.fail(String)`: an exception nobody meant to raise, so `TLC.process`
        // reports it as a `java.lang.RuntimeException`.
        Some(_) => {
            return Err(SpecError::Unexpected {
                class: "java.lang.RuntimeException",
                message: format!("The symmetry function {name} must specify a set of permutations."),
            });
        }
    };
    let body = graph.op_def(d).body.expect("a user definition has a body");
    let mut locals = WorkerLocals::new(0, tool.globals.seed);
    let mut ev = tool.ev(&mut locals, out);
    let fcns = ev.eval(body, &Ctx::EMPTY, StateRef::Empty, StateRef::Empty, EvalControl::CLEAR).map_err(uncaught)?;
    // `!(fcns instanceof Enumerable) || !(fcns instanceof SetEnumValue)`.
    let Value::SetEnum(set) = &fcns else {
        return Err(SpecError::Unexpected {
            class: "java.lang.RuntimeException",
            message: "The symmetry operator must specify a set of functions.".to_string(),
        });
    };
    // `((SetEnumValue) fcns).elements().all()`: `SetEnumValue.Enumerator` normalises in its
    // constructor, so the count compared below is of distinct permutations.
    let values: Vec<Value> = crate::value::order::normalized(&mut ev, set).map_err(uncaught)?.to_vec();
    for v in &values {
        if !matches!(v, Value::FcnRcd(_)) {
            return Err(SpecError::Unexpected {
                class: "java.lang.RuntimeException",
                message: "The symmetry values must be function records.".to_string(),
            });
        }
    }
    let args: Vec<ExprOrOpArg> = match graph.expr(body) {
        ExprNode::OpAppl { args, .. } => args.to_vec(),
        // `(OpApplNode) opDef.getBody()` on another node kind.
        _ => return Err(unimplemented("a SYMMETRY whose definition body is not an operator application")),
    };
    // `argNodes.length >= values.size()`: as many permuted sets as permutations means every
    // symmetry set holds at most one element, and TLC then warns and uses no symmetry at all.
    let mut offenders = SymmetrySetList::default();
    if args.len() >= values.len() {
        for arg in &args {
            offenders.add(config, &graph, arg)?;
        }
        offenders.warn(out)?;
        return Ok(Box::new([]));
    }
    // `MVPerms.permutationSubgroup((Enumerable) fcns)`, which reads the domain/range pairs
    // off each function record. The check that both are model values lives there, so it is
    // only reached once TLC has decided there are permutations to compute at all.
    let mut generators = Vec::with_capacity(values.len());
    for v in &values {
        let Value::FcnRcd(fcn) = v else { unreachable!("every value was checked to be a function record") };
        let (domain, images) = fcn.snapshot();
        let Some(domain) = domain else {
            return Err(unimplemented("a SYMMETRY function whose domain is an interval (TLC raises a NullPointerException)"));
        };
        let mut pairs = Vec::with_capacity(images.len());
        for (dval, rval) in domain.iter().zip(images.iter()) {
            match (dval, rval) {
                (Value::Model(a), Value::Model(b)) => pairs.push((*a, *b)),
                _ => {
                    return Err(SpecError::Unexpected {
                        class: "java.lang.RuntimeException",
                        message: "Symmetry function must have model values as domain and range.".to_string(),
                    });
                }
            }
        }
        generators.push(crate::symmetry::Generator { pairs });
    }
    let subgroup = crate::symmetry::permutation_group(&mut ev, &generators, &tool.model_values).map_err(uncaught)?;
    // A set none of whose elements the subgroup permutes is an offender too, and this time
    // TLC keeps the subgroup it computed and only warns.
    let members: Vec<Atom> = subgroup.iter().flat_map(|p| p.images()).map(|mv| mv.name).collect();
    for (arg, set) in permutation_set_args(tool, body) {
        let elems = set.snapshot().to_vec();
        let found = elems.iter().any(|e| matches!(e, Value::Model(mv) if members.contains(&mv.name)));
        if !found {
            offenders.add(config, &graph, &arg)?;
        }
    }
    offenders.warn(out)?;
    Ok(subgroup.into())
}

/// `cardinalityOneSetList` and `offenderCount` of `getSymmetryPerms` (`Tool.java:3861-3917`):
/// the names warning 2300 lists, and how many there are, which also picks its plurals.
#[derive(Default)]
struct SymmetrySetList {
    names: Vec<String>,
}

impl SymmetrySetList {
    /// `addToSubTwoSizedSymmetrySetList` (`Tool.java:3923-3942`): the argument's token image,
    /// unwrapped from `Permutations(..)`, then mapped back through the cfg's overrides so a
    /// `CONSTANT S <- T` prints the name the spec uses.
    fn add(&mut self, config: &ModelConfig, graph: &SemanticGraph, arg: &ExprOrOpArg) -> Result<(), SpecError> {
        let ExprOrOpArg::Expr(node) = arg else { return Ok(()) };
        let Some(image) = graph.human_readable_image(*node) else {
            return Err(unimplemented("warning 2300 for a symmetry set whose token image was not kept (M3)"));
        };
        const PERMUTATIONS: &str = "Permutations";
        // `image.substring(PERMUTATIONS.length() + 1, image.length() - 1)`, which drops the
        // opening parenthesis and the closing one. TLC does not check that they are there,
        // so an image that merely starts with the name and is too short to hold both — a
        // `CONSTANT Permutations1` passed to the symmetry definition — asks for a range
        // ending before it begins, and the JDK's exception escapes `getSymmetryPerms`.
        let alias: String = if image.starts_with(PERMUTATIONS) {
            let units = image.encode_utf16().count() as i64;
            tlars_java::substring(image, PERMUTATIONS.encode_utf16().count() as i64 + 1, units - 1)
                .map_err(|message| SpecError::Unexpected { class: "java.lang.StringIndexOutOfBoundsException", message })?
        } else {
            image.to_string()
        };
        let alias = alias.as_str();
        let shown = config.overrides_reverse.get(&alias.to_string(), java_hash(alias)).cloned().unwrap_or_else(|| alias.to_string());
        self.names.push(shown);
        Ok(())
    }

    /// The `offenderCount > 0` warning, whose four parameters are the plurals TLC picks from
    /// the count (`Tool.java:3909-3916`).
    fn warn(&self, out: &dyn Report) -> Result<(), SpecError> {
        if self.names.is_empty() {
            return Ok(());
        }
        let many = self.names.len() > 1;
        let (plurality, anti_plurality, to_have) = if many { ("s", "", "have") } else { ("", "s", "has") };
        let list = self.names.join(", and ");
        out.warning(Ec::TLC_SYMMETRY_SET_TOO_SMALL, &[plurality, &list, to_have, anti_plurality]).map_err(warning_as_error)
    }
}

/// `getSetEnumValueFromArgumentNode` over every argument of the symmetry definition's body
/// (`Tool.java:3944-3971`): the set a `Permutations(S)` argument permutes, but only where
/// `S` is a name whose tool object is a `SetEnumValue`, which is what a cfg `S = {..}`
/// leaves behind. An inline `Permutations({A, B})` yields nothing.
fn permutation_set_args(tool: &Tool, body: ExprId) -> Vec<(ExprOrOpArg, std::sync::Arc<crate::value::SetEnumValue>)> {
    let graph = &tool.graph;
    let ExprNode::OpAppl { args, .. } = graph.expr(body) else { return Vec::new() };
    let mut sets = Vec::new();
    for arg in args.iter() {
        let ExprOrOpArg::Expr(node) = arg else { continue };
        let ExprNode::OpAppl { op, args: operands, .. } = graph.expr(*node) else { continue };
        let SymbolRef::OpDef(outer) = op else { continue };
        if &*graph.interner().text(graph.op_def(*outer).name) != "Permutations" || operands.len() != 1 {
            continue;
        }
        let ExprOrOpArg::Expr(inner) = &operands[0] else { continue };
        let ExprNode::OpAppl { op: inner_op, .. } = graph.expr(*inner) else { continue };
        let bound = match inner_op {
            SymbolRef::Decl(dec) => match &tool.bindings.decls[dec.index()] {
                Some(DeclBinding::Value(v)) => Some(v.clone()),
                _ => None,
            },
            SymbolRef::OpDef(d) => match tool.bindings.op_def(*d) {
                Some(OpBinding::Value(v)) => Some(v.clone()),
                _ => None,
            },
            _ => None,
        };
        if let Some(Value::SetEnum(set)) = bound {
            sets.push((*arg, set));
        }
    }
    sets
}

/// `Spec.getViewSpec` (`Spec.java:243-272`), which `TLCStateMut.setTool` calls from the
/// `Tool` constructor: after `processConfig` and before the next-state relation is split.
/// The name resolves against `defns`, so a VIEW whose definition `processConstantDefns`
/// folded to a value is "not a definition" and fails as a constant.
fn config_view(config: &ModelConfig, tool: &Tool, defns: &Defns) -> Result<Option<NamedCheck>, SpecError> {
    let Some(name) = config.view.as_deref().filter(|s| !s.is_empty()) else { return Ok(None) };
    let graph = tool.graph.clone();
    match defn_of(defns, &graph, name) {
        None => {
            Err(SpecError::Config { ec: Ec::TLC_CONFIG_SPECIFIED_NOT_DEFINED, params: vec!["view function".to_string(), name.to_string()] })
        }
        Some(OpBinding::Replaced(d)) => {
            if !graph.op_def(d).params.is_empty() {
                return Err(SpecError::Config {
                    ec: Ec::TLC_CONFIG_ID_REQUIRES_NO_ARG,
                    params: vec!["view function".to_string(), name.to_string()],
                });
            }
            let body = graph.op_def(d).body.expect("a user definition has a body");
            Ok(Some(NamedCheck {
                name: graph.interner().intern(name),
                shown: name.into(),
                expr: body,
                ctx: Ctx::EMPTY,
                op_def: Some(d),
                internal: false,
                wraps: Box::new([]),
            }))
        }
        Some(_) => Err(SpecError::Config {
            ec: Ec::TLC_CONFIG_ID_MUST_NOT_BE_CONSTANT,
            params: vec!["view function".to_string(), name.to_string()],
        }),
    }
}

/// `this.defns.get(name)`, which interns the cfg identifier.
fn defn_of(defns: &Defns, graph: &SemanticGraph, name: &str) -> Option<OpBinding> {
    defns.get(&graph.interner().intern(name)).cloned().flatten()
}

/// `val.toString()` of whatever `defns` held, as the `%3%` of `TLC_CONFIG_ID_HAS_VALUE`.
fn binding_string(tool: &Tool, binding: &OpBinding, out: &dyn Report) -> Result<String, SpecError> {
    match binding {
        OpBinding::Value(v) => value_string(tool, v, out),
        OpBinding::Table(lines) => {
            let mut locals = WorkerLocals::new(0, tool.globals.seed);
            let mut ev = tool.ev(&mut locals, out);
            crate::value::print::op_rcd_string(&mut ev, lines).map_err(uncaught)
        }
        OpBinding::Native(id) => Ok(format!("<Java Method: {}>", id.op().signature)),
        OpBinding::Replaced(_) | OpBinding::Unimplemented { .. } => Err(unimplemented("the printed form of this cfg binding")),
    }
}

fn value_string(tool: &Tool, v: &Value, out: &dyn Report) -> Result<String, SpecError> {
    let mut locals = WorkerLocals::new(0, tool.globals.seed);
    let mut ev = tool.ev(&mut locals, out);
    v.to_tlc_string(&mut ev).map_err(uncaught)
}

/// `-messagesAsErrors` turns a warning into `Assert.fail(code, params)`, which
/// `printTLCRuntimeException` prints with the warning's own parameters.
fn warning_as_error(e: tlars_msg::WarningAsError) -> SpecError {
    SpecError::Config { ec: e.ec, params: e.params }
}
