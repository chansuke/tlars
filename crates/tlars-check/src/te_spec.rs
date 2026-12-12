//! `tlc2.TraceExplorationSpec` and the parts of `SpecTraceExpressionWriter` it uses: after a
//! run that printed an error trace, the trace is written as a TLA+ spec (plus its cfg, in the
//! same file) that replays it. The text is TLC's character for character, which is why the
//! module lists keep the order of the `HashSet`s TLC collects them in.

use std::path::Path;
use tlars_java::JavaHashMap;
use tlars_msg::{Ec, Report};
use tlars_tool::{Ev, EvalResult, McError, McState, PostCondition};

/// `TLAConstants`.
const INDENT: &str = "    ";
const SEP: &str = "----";
const CLOSING_SEP: &str = "\n----\n";
const INDENTED_CONJUNCTIVE: &str = "    /\\ ";
const COMMENT: &str = "\\* ";

/// Where the spec goes and what it is called, as `handleParameters` set it up.
pub(crate) struct TeSpec {
    /// `outputPath`, as `Path.toString()` prints it.
    output: String,
    /// `teSpecModuleName`.
    module: String,
    /// `originalModuleName`.
    original: String,
}

/// `Paths.get(path).toString()`: repeated and trailing separators dropped.
fn java_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let joined = path.split('/').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("/");
    if absolute { format!("/{joined}") } else { joined }
}

/// `path.resolve(name).toString()`.
fn resolve(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else if path.ends_with('/') {
        format!("{path}{name}")
    } else {
        format!("{path}/{name}")
    }
}

/// `Path.getParent()`, `None` for a single name.
fn parent(path: &str) -> Option<String> {
    let p = java_path(path);
    match p.rfind('/') {
        Some(0) => Some("/".to_string()),
        Some(i) => Some(p[..i].to_string()),
        None => None,
    }
}

impl TeSpec {
    /// The `TraceExplorationSpec` constructors (`TLC.java:1229-1251`). `spec` is the main file
    /// with `.tla` stripped, `out` the `-teSpecOutDir`.
    pub(crate) fn new(spec: &str, out: Option<&str>, start_millis: i64) -> TeSpec {
        let original = spec.rsplit('/').next().unwrap_or(spec).to_string();
        // `deriveTESpecModuleName`: the seconds since the epoch of the start time.
        let derived = format!("{original}_TTrace_{}", start_millis.div_euclid(1000));
        match out {
            None => TeSpec { output: parent(spec).unwrap_or_else(|| ".".to_string()), module: derived, original },
            Some(out) if out.to_lowercase().ends_with(".tla") => {
                let path = java_path(out);
                let file = path.rsplit('/').next().unwrap_or(&path).to_string();
                // `replaceFirst(".tla$", "")`, which is case-sensitive although the test above
                // is not.
                let module = file.strip_suffix(".tla").map_or(file.clone(), str::to_string);
                TeSpec { output: parent(&path).unwrap_or_else(|| ".".to_string()), module, original }
            }
            Some(out) => TeSpec { output: java_path(out), module: derived, original },
        }
    }

    /// The postcondition the constructor adds so the trace is also written in binary:
    /// `_TLCTrace!_TLCTraceSilent` with `_TLCTraceFile` set to `<output>/<module>.bin`.
    pub(crate) fn binary_trace(&self) -> PostCondition {
        PostCondition {
            module: "_TLCTrace".into(),
            operator: "_TLCTraceSilent".into(),
            constant: Some(("_TLCTraceFile".into(), resolve(&self.output, &format!("{}.bin", self.module)))),
        }
    }

    /// `generate(tool)`: nothing without a recorded trace of at least two states; otherwise
    /// the spec, then 2501 with its path, or 2502 when it cannot be written.
    pub(crate) fn generate(
        &self,
        ev: &mut Ev<'_>,
        out: &dyn Report,
        raw_constants: &[String],
        cwd: &Path,
        uncommented_json: bool,
        now_millis: i64,
    ) -> EvalResult<()> {
        let Some(trace) = ev.tool().error_trace() else { return Ok(()) };
        if trace.states.len() <= 1 {
            return Ok(());
        }
        let _ = std::fs::create_dir_all(cwd.join(&self.output));
        let path = resolve(&self.output, &format!("{}.tla", self.module));
        let text = self.write(ev, &trace, raw_constants, uncommented_json, now_millis)?;
        match std::fs::write(cwd.join(&path), text) {
            Ok(()) => out.message(Ec::TLC_TE_SPEC_GENERATION_COMPLETE, &[&path]),
            Err(e) => {
                let message = tlars_tool::io_message(&ev.tool().globals().locale, &path, &e);
                out.message(Ec::TLC_TE_SPEC_GENERATION_ERROR, &[&message]);
            }
        }
        Ok(())
    }

    /// `writeSpecTEStreams`: the module, then the cfg.
    fn write(
        &self,
        ev: &mut Ev<'_>,
        error: &McError,
        raw_constants: &[String],
        uncommented_json: bool,
        now_millis: i64,
    ) -> EvalResult<String> {
        let tool = ev.tool();
        let trace = &error.states;
        let original = self.original.as_str();
        let variables = tool.var_names();
        let mut w = Writer::default();

        let mut indented_constants: Vec<String> = Vec::new();
        for pair in constants_as_list(raw_constants) {
            if pair.len() > 1 {
                indented_constants.push(indent_string(&format!("{} = {}", pair[0], pair[1]), 1));
            } else {
                indented_constants.push(indent_string(pair[0], 1));
            }
        }
        // `new HashSet<ModelValue>(Arrays.asList(ModelValue.mvs))`, hashed by fingerprint.
        let model_values = ev.model_values_with_hash()?;
        let mut reified: JavaHashMap<String, ()> = JavaHashMap::new();
        for (name, hash) in &model_values {
            reified.put(name.clone(), *hash, (), |a, b| a == b);
        }
        for (mv, _) in reified.iter() {
            indented_constants.push(indent_string(&format!("{mv} = {mv}"), 1));
        }
        if error.is_lasso() {
            let last = trace.last().expect("a lasso has states");
            indented_constants.push(format!("_TTraceLassoStart = {}", last.number));
            indented_constants.push(format!("_TTraceLassoEnd = {}", trace.len() - 1));
        }
        w.add_constants(&indented_constants);

        let tool = ev.tool();
        let mut mod_constants: Vec<String> = model_values.iter().map(|(n, _)| n.clone()).filter(|n| !tool.defines(n)).collect();
        if error.is_lasso() {
            mod_constants.push("_TTraceLassoStart".into());
            mod_constants.push("_TTraceLassoEnd".into());
        }
        let te_constant_spec = format!("{original}_TEConstants");
        let mut te_constant_modules = StringSet::default();
        te_constant_modules.add("TLC");
        let model_values_as_constants = if mod_constants.is_empty() {
            String::new()
        } else {
            te_constant_modules.add(&te_constant_spec);
            format!("CONSTANTS {}\n", mod_constants.join(", "))
        };
        let mut spec_te_extended = StringSet::default();
        for m in ["Toolbox", "TLCExt", "Naturals", "Sequences"] {
            spec_te_extended.add(m);
        }
        spec_te_extended.add_all(&te_constant_modules);
        w.add_primer(&self.module, original, &mut spec_te_extended);
        let te_expression = format!("{original}_TEExpression");
        w.add_trace_expression_instance(&te_expression);
        let te_trace = format!("{original}_TETrace");
        w.add_trace_function_instance(&te_trace);
        w.add_properties(trace);
        w.add_init_next_trace_function(trace, &self.module, &variables, uncommented_json);
        if error.is_lasso_with_duplicates(ev)? {
            w.add_view(&variables.join(", "));
        }
        w.add_footer();
        w.tla.push('\n');

        let mut te = Writer::default();
        te.tla.push('\n');
        w.tla.push_str(&format!(" Note that you can extract this module `{te_expression}`\n"));
        w.tla.push_str("  to a dedicated file to reuse `expression` (the module in the \n");
        w.tla.push_str(&format!("  dedicated `{te_expression}.tla` file takes precedence \n"));
        w.tla.push_str(&format!("  over the module `{te_expression}` below)."));
        te.add_primer(&te_expression, original, &mut spec_te_extended);
        te.add_trace_expression_stub(original, "expression", &variables);
        te.add_footer();
        w.tla.push_str(&format!("\n{}\n\n", te.tla));
        w.tla.push('\n');
        w.tla.push_str("Parsing and semantic processing can take forever if the trace below is long.\n");
        w.tla.push_str(" In this case, it is advised to uncomment the module below to deserialize the\n");
        w.tla.push_str(" trace from a generated binary file.\n");
        let mut with_io_utils = StringSet::default();
        with_io_utils.add("IOUtils");
        with_io_utils.add_all(&te_constant_modules);
        let mut deserialize = Writer::default();
        deserialize.tla.push('\n');
        deserialize.add_primer(&te_trace, original, &mut with_io_utils);
        deserialize.tla.push_str(&format!("trace == IODeserialize(\"{}.bin\", TRUE)\n\n", self.module));
        deserialize.add_footer();
        w.tla.push_str(&format!("\n{}\n\n", deserialize.comment()));
        let mut te_trace_extended = StringSet::default();
        te_trace_extended.add_all(&te_constant_modules);
        w.add_primer(&te_trace, original, &mut te_trace_extended);
        w.add_trace_function(trace, "trace", "_trace");
        w.add_alias_to_cfg("_expression");
        if !model_values_as_constants.is_empty() {
            w.add_footer();
            w.tla.push('\n');
            let mut just_original = StringSet::default();
            w.add_primer(&te_constant_spec, original, &mut just_original);
            w.tla.push_str(&model_values_as_constants);
            w.tla.push('\n');
        }
        w.wrap_config(&self.module);
        Ok(w.into_streams(now_millis))
    }
}

/// `ModelConfig.getConstantsAsList()`: every line of the raw CONSTANT sections, trimmed, the
/// keywords left out, split at ` = `.
fn constants_as_list(raw_constants: &[String]) -> Vec<Vec<&str>> {
    raw_constants
        .iter()
        .flat_map(|raw| java_split(raw, "\n"))
        .map(java_trim)
        .filter(|s| *s != "CONSTANT" && *s != "CONSTANTS")
        .map(|s| java_split(s, " = "))
        .collect()
}

/// `String.split(regex)` for a literal: trailing empty strings are dropped, and a string
/// without the separator is returned whole.
fn java_split<'a>(s: &'a str, sep: &str) -> Vec<&'a str> {
    if !s.contains(sep) {
        return vec![s];
    }
    let mut parts: Vec<&str> = s.split(sep).collect();
    while parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

/// `String.trim()`.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

/// `SpecTraceExpressionWriter.indentString(s, n)`.
fn indent_string(s: &str, n: usize) -> String {
    let indent = INDENT.repeat(n);
    format!("{indent}{}", java_split(s, "\n").join(&format!("\n{indent}")))
}

/// A `HashSet<String>`, iterated in Java's order.
#[derive(Default)]
struct StringSet(JavaHashMap<String, ()>);

impl StringSet {
    fn add(&mut self, s: &str) {
        let hash = tlars_java::string_hash_code(s);
        if self.0.get(&s.to_string(), hash, |a, b| a == b).is_none() {
            self.0.put(s.to_string(), hash, (), |a, b| a == b);
        }
    }
    fn add_all(&mut self, other: &StringSet) {
        for (s, _) in other.0.iter() {
            self.add(s);
        }
    }
    fn names(&self) -> Vec<String> {
        self.0.iter().map(|(s, _)| s.clone()).collect()
    }
}

/// `SpecTraceExpressionWriter`: the module text and the cfg text.
#[derive(Default)]
struct Writer {
    tla: String,
    cfg: String,
}

/// `getTLAModuleClosingTag()`: 77 `=`.
fn closing_tag() -> String {
    format!("{}\n", "=".repeat(77))
}

impl Writer {
    /// `addConstants(List<String>)`.
    fn add_constants(&mut self, constants: &[String]) {
        if constants.is_empty() {
            return;
        }
        self.cfg.push_str("CONSTANTS\n");
        for c in constants {
            self.cfg.push_str(c);
            self.cfg.push('\n');
        }
    }

    /// `addPrimer(module, extended, extra)`: `extended` joins the set, which TLC changes in
    /// place, then `---- MODULE m ----` and EXTENDS in the set's order.
    fn add_primer(&mut self, module: &str, extended: &str, extra: &mut StringSet) {
        extra.add(extended);
        // `getModuleNameChecked(moduleFilename, false)`: the name up to its last dot.
        let name = module.rfind('.').map_or(module, |i| &module[..i]);
        self.tla.push_str(&format!("{SEP} MODULE {name} {SEP}\n"));
        let names = extra.names();
        if !names.is_empty() {
            self.tla.push_str(&format!("EXTENDS {}\n\n", names.join(", ")));
        }
    }

    fn add_footer(&mut self) {
        self.tla.push_str(&closing_tag());
    }

    /// `addTraceExpressionInstance(moduleName)`.
    fn add_trace_expression_instance(&mut self, module: &str) {
        self.tla.push_str(&format!("_expression ==\n{INDENT}LET {module} == INSTANCE {module}\n{INDENT}IN {module}!expression\n----\n\n"));
    }

    /// `addTraceFunctionInstance(moduleName)`.
    fn add_trace_function_instance(&mut self, module: &str) {
        self.tla.push_str(&format!("_trace ==\n{INDENT}LET {module} == INSTANCE {module}\n{INDENT}IN {module}!trace\n----\n"));
    }

    /// `addProperties(trace, specName)`: an invariant that the last state is not reached, or
    /// for a liveness trace a property that the lasso does not happen, then deadlock checking
    /// turned off.
    fn add_properties(&mut self, trace: &[McState]) {
        let last = trace.last().expect("a trace has states");
        if last.stuttering {
            self.cfg.push_str("\nPROPERTY\n    _prop\n");
            self.tla.push_str("\n_prop ==\n");
            self.tla.push_str("    ~<>[](\n");
            self.tla.push_str(&state_conjunction(&trace[trace.len() - 2], None));
            self.tla.push_str("\n    )");
        } else if last.back_to_state {
            self.cfg.push_str("\nPROPERTY\n    _prop\n");
            self.tla.push_str("\n_prop ==\n");
            let final_state = &trace[trace.len() - 2];
            let back = &trace[last.number as usize - 1];
            let local = format!("~(([]<>(\n{}\n))/\\([]<>(\n{}\n)))", state_conjunction(final_state, None), state_conjunction(back, None));
            self.tla.push_str(&indent_string(&local, 1));
        } else {
            self.cfg.push_str("\nINVARIANT\n    _inv\n");
            self.tla.push_str("\n_inv ==\n");
            self.tla.push_str("    ~(\n");
            self.tla.push_str(&state_conjunction(last, Some("TLCGet(\"level\") = Len(_TETrace)")));
            self.tla.push('\n');
            self.tla.push_str("    )");
        }
        self.tla.push_str(CLOSING_SEP);
        self.tla.push('\n');
        self.cfg.push_str("\nCHECK_DEADLOCK\n");
        self.cfg.push_str("    \\* CHECK_DEADLOCK off because of PROPERTY or INVARIANT above.\n");
        self.cfg.push_str("    FALSE");
    }

    /// `addInitNextTraceFunction(trace, teSpecModuleName, vars, modelConfig)`.
    fn add_init_next_trace_function(&mut self, trace: &[McState], module: &str, vars: &[String], uncommented_json: bool) {
        self.cfg.push_str("\n\nINIT\n    _init\n");
        self.tla.push_str("_init ==\n");
        for var in vars {
            self.tla.push_str(&format!("{INDENTED_CONJUNCTIVE}{var} = _TETrace[1].{var}\n"));
        }
        self.tla.push_str(&format!("{SEP}\n\n"));
        let last = trace.last().expect("a trace has states");
        self.cfg.push_str("\nNEXT\n    _next\n");
        self.tla.push_str("_next ==\n");
        if trace.len() == 1 {
            self.tla.push_str(&format!("{INDENT}{INDENTED_CONJUNCTIVE}FALSE\n"));
        } else {
            self.tla.push_str(&format!("{INDENTED_CONJUNCTIVE}\\E i,j \\in DOMAIN _TETrace:\n"));
            self.tla.push_str(&format!("{INDENT}{INDENTED_CONJUNCTIVE}\\/ /\\ j = i + 1\n"));
            self.tla.push_str(&format!("{INDENT}{INDENT}  {INDENTED_CONJUNCTIVE}i = TLCGet(\"level\")\n"));
            if last.back_to_state {
                self.tla.push_str(&format!("{INDENT}{INDENT}   \\/ /\\ i = _TTraceLassoEnd\n"));
                self.tla.push_str(&format!("{INDENT}{INDENT}  {INDENTED_CONJUNCTIVE}j = _TTraceLassoStart\n"));
            }
            for var in vars {
                self.tla.push_str(&format!("{INDENT}{INDENTED_CONJUNCTIVE}{var}  = _TETrace[i].{var}\n"));
                self.tla.push_str(&format!("{INDENT}{INDENTED_CONJUNCTIVE}{var}' = _TETrace[j].{var}\n"));
            }
        }
        let json_comment = if uncommented_json { String::new() } else { format!("{INDENT}{COMMENT}") };
        self.tla.push_str(&format!("\n{COMMENT}Uncomment the ASSUME below to write the states of the error trace\n"));
        self.tla.push_str(&format!("{COMMENT}to the given file in Json format. Note that you can pass any tuple\n"));
        self.tla.push_str(&format!("{COMMENT}to `JsonSerialize`. For example, a sub-sequence of _TETrace.\n"));
        self.tla.push_str(&format!("{json_comment}ASSUME\n"));
        self.tla.push_str(&format!("{json_comment}{INDENT}LET J == INSTANCE Json\n"));
        self.tla.push_str(&format!("{json_comment}{INDENT}{INDENT}IN J!JsonSerialize(\"{module}.json\", _TETrace)\n"));
        self.tla.push('\n');
    }

    /// `addView(vars)`.
    fn add_view(&mut self, vars: &str) {
        self.cfg.push_str("\nVIEW\n    _view\n");
        self.tla.push_str("\n_view ==\n");
        self.tla.push_str(&format!(
            "{INDENT}<<{vars}, IF TLCGet(\"level\") = _TTraceLassoEnd + 1 THEN _TTraceLassoStart ELSE TLCGet(\"level\")>>\n"
        ));
    }

    /// `addTraceExpressionStub(moduleName, teName, variables)`.
    fn add_trace_expression_stub(&mut self, module: &str, te_name: &str, variables: &[String]) {
        self.tla.push_str(&format!("{te_name} == \n"));
        self.tla.push_str(&format!("{INDENT}[\n"));
        let mut local = String::new();
        local.push_str(&format!("{COMMENT}To hide variables of the `{module}` spec from the error trace,\n"));
        local.push_str(&format!("{COMMENT}remove the variables below.  The trace will be written in the order\n"));
        local.push_str(&format!("{COMMENT}of the fields of this record.\n"));
        local.push_str(&variables.iter().map(|v| format!("{v} |-> {v}")).collect::<Vec<_>>().join("\n,"));
        local.push_str("\n\n");
        local.push_str(&format!("{COMMENT}Put additional constant-, state-, and action-level expressions here:\n"));
        local.push_str(&format!("{COMMENT},_stateNumber |-> _TEPosition\n"));
        if let Some(some) = variables.first() {
            local.push_str(&format!("{COMMENT},_{some}Unchanged |-> {some} = {some}'\n\n"));
            local.push_str(&format!("{COMMENT}Format the `{some}` variable as Json value.\n"));
            local.push_str(&format!("{COMMENT},_{some}Json |->\n"));
            local.push_str(&format!("{COMMENT}{INDENT}LET J == INSTANCE Json\n"));
            local.push_str(&format!("{COMMENT}{INDENT}IN J!ToJson({some})\n\n"));
            local.push_str(&format!("{COMMENT}Lastly, you may build expressions over arbitrary sets of states by\n"));
            local.push_str(&format!("{COMMENT}leveraging the _TETrace operator.  For example, this is how to\n"));
            local.push_str(&format!("{COMMENT}count the number of times a spec variable changed up to the current\n"));
            local.push_str(&format!("{COMMENT}state in the trace.\n"));
            local.push_str(&format!("{COMMENT},_{some}ModCount |->\n"));
            local.push_str(&format!("{COMMENT}{INDENT}LET F[s \\in DOMAIN _TETrace] ==\n"));
            local.push_str(&format!("{COMMENT}{INDENT}{INDENT}IF s = 1 THEN 0\n"));
            local.push_str(&format!("{COMMENT}{INDENT}{INDENT}ELSE IF _TETrace[s].{some} # _TETrace[s-1].{some}\n"));
            local.push_str(&format!("{COMMENT}{INDENT}{INDENT}{INDENT}THEN 1 + F[s-1] ELSE F[s-1]\n"));
            local.push_str(&format!("{COMMENT}{INDENT}IN F[_TEPosition - 1]\n"));
        }
        self.tla.push_str(&indent_string(&local, 2));
        self.tla.push_str(&format!("\n{INDENT}]\n\n"));
    }

    /// `addTraceFunction(trace, id, configId)`: the states as a tuple of records, without
    /// the stuttering and back-to-state copies, assigned to `_TETrace` in the cfg.
    fn add_trace_function(&mut self, input: &[McState], id: &str, config_id: &str) {
        let trace: Vec<&McState> = input.iter().filter(|s| !s.back_to_state && !s.stuttering).collect();
        let right = if trace.is_empty() {
            "<<>>".to_string()
        } else {
            let mut def = format!("{INDENT}<<\n");
            let records: Vec<String> = trace.iter().map(|s| format!("{INDENT}({})", simple_record(s))).collect();
            def.push_str(&records.join(",\n"));
            def.push_str(&format!("\n{INDENT}>>"));
            def.push_str(CLOSING_SEP);
            def.push('\n');
            def
        };
        // `addArrowAssignmentIdToBuffers`.
        self.tla.push_str(&format!("{id} == \n{right}\n"));
        self.cfg.push_str(&format!("\nCONSTANT\n{INDENT}_TETrace <- {config_id}\n"));
    }

    /// `addAliasToCfg(aliasName)`.
    fn add_alias_to_cfg(&mut self, alias: &str) {
        self.cfg.push_str(&format!("\nALIAS\n{INDENT}{alias}\n"));
    }

    /// `wrapConfig(moduleFilename)`.
    fn wrap_config(&mut self, module: &str) {
        self.cfg.insert_str(0, &format!("\n{SEP} CONFIG {module} {SEP}\n"));
        self.cfg.push_str(&closing_tag());
    }

    /// `getComment()`: every line commented out.
    fn comment(&self) -> String {
        format!("\\*{}", self.tla.replace('\n', "\n\\*"))
    }

    /// `writeStreams(tla, tla)`: the module with its closing tag, then the cfg with the
    /// time it was generated (`new Date()`).
    fn into_streams(mut self, now_millis: i64) -> String {
        self.tla.push_str(&closing_tag());
        // In UTC, as `MP.now()` formats the system clock, where TLC uses the default zone.
        let date = tlars_java::time::format(tlars_java::time::Pattern::DateToString, now_millis, 0);
        self.cfg.push_str(&format!("\\* Generated on {date}"));
        self.tla + &self.cfg
    }
}

/// `MCState.asSimpleRecord()`.
fn simple_record(state: &McState) -> String {
    let fields: Vec<String> = state.variables.iter().map(|v| format!("{} |-> {}", v.name, v.value)).collect();
    format!("[{}]", fields.join(","))
}

/// `getStateConjunction(state, prefixConjunct)`, indented twice.
fn state_conjunction(state: &McState, prefix: Option<&str>) -> String {
    let mut formula = String::new();
    if let Some(prefix) = prefix {
        formula.push_str(&format!("{prefix}\n/\\\n"));
    }
    let parts: Vec<String> = state.variables.iter().map(|v| format!("{} = ({})", v.name, v.value)).collect();
    formula.push_str(&parts.join("\n/\\\n"));
    indent_string(&formula, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_split_drops_trailing_empty_strings() {
        assert_eq!(java_split("a\nb\n\n", "\n"), vec!["a", "b"]);
        assert_eq!(java_split("", "\n"), vec![""]);
        assert_eq!(java_split("\n", "\n"), Vec::<&str>::new());
        assert_eq!(java_split("N = 3", " = "), vec!["N", "3"]);
    }

    #[test]
    fn output_paths_follow_the_constructors() {
        let te = TeSpec::new("dir/Spec", Some("made/here/te_out.tla"), 0);
        assert_eq!((te.output.as_str(), te.module.as_str(), te.original.as_str()), ("made/here", "te_out", "Spec"));
        let te = TeSpec::new("Spec", Some("te_out.tla"), 0);
        assert_eq!((te.output.as_str(), te.module.as_str()), (".", "te_out"));
        let te = TeSpec::new("Spec", None, 1_700_000_123_456);
        assert_eq!((te.output.as_str(), te.module.as_str()), (".", "Spec_TTrace_1700000123"));
        let te = TeSpec::new("Spec", Some("out/"), 0);
        assert_eq!((te.output.as_str(), te.module.as_str()), ("out", "Spec_TTrace_0"));
        assert_eq!(resolve(".", "te_out.tla"), "./te_out.tla");
    }
}
