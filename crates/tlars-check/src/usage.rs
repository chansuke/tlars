//! `-help` / `-h`: `TLC.printUsage` (`TLC.java:1746-1955`) through `util.UsageGenerator`.

/// `UsageGenerator.Argument`.
#[derive(Clone)]
struct Argument {
    name: &'static str,
    sample: Option<&'static str>,
    description: &'static str,
    optional: bool,
    sub_options: Option<&'static str>,
}

impl Argument {
    fn expects_value(&self) -> bool {
        self.sample.is_some()
    }
    fn is_dash_dash(&self) -> bool {
        self.name.starts_with("--")
    }
    fn is_dash(&self) -> bool {
        self.name.starts_with('-') && !self.is_dash_dash()
    }
    fn is_short(&self) -> bool {
        (self.is_dash() && self.name.len() == 2) || self.name.len() == 1
    }
    fn dashless(&self) -> &'static str {
        if self.is_dash() { &self.name[1..] } else { self.name }
    }
}

/// `new Argument(key, description, isOptional)`.
const fn flag(name: &'static str, description: &'static str, optional: bool) -> Argument {
    Argument { name, sample: None, description, optional, sub_options: None }
}

/// `new Argument(key, exampleValue, description, isOptional)`.
const fn valued(name: &'static str, sample: &'static str, description: &'static str, optional: bool) -> Argument {
    Argument { name, sample: Some(sample), description, optional, sub_options: None }
}

const BOLD: &str = "\u{1b}[1m";
const ITALIC: &str = "\u{1b}[3m";
const RESET: &str = "\u{1b}[0m";

fn markup(word: &str, bold: bool) -> String {
    format!("{}{word}{RESET}", if bold { BOLD } else { ITALIC })
}

fn section(title: &str) -> String {
    format!("{}\n", markup(title, true))
}

/// The arguments both variants share, in `printUsage`'s order.
fn shared_arguments() -> Vec<Argument> {
    vec![
        valued("-checkpoint", "minutes", "interval between check point; defaults to 30", true),
        flag("-cleanup", "clean up the states directory", true),
        valued("-config", "file", "provide the configuration file; defaults to SPEC.cfg", true),
        flag("-continue", "continue running even when an invariant is violated; default\nbehavior is to halt on first violation", true),
        valued(
            "-coverage",
            "minutes",
            "interval between the collection of coverage information;\nif not specified, no coverage will be collected",
            true,
        ),
        flag(
            "-deadlock",
            "if specified DO NOT CHECK FOR DEADLOCK. Setting the flag is\nthe same as setting CHECK_DEADLOCK to FALSE in config\nfile. When -deadlock is specified, config entry is\nignored; default behavior is to check for deadlocks",
            true,
        ),
        valued(
            "-postCondition",
            "mod!oper",
            "evaluate the given (constant-level) operator oper in the TLA+\nmodule mod at the end of model-checking.",
            true,
        ),
        flag(
            "-difftrace",
            "show only the differences between successive states when\nprinting trace information; defaults to printing\nfull state descriptions",
            true,
        ),
        valued(
            "-dumpTrace",
            "format file",
            "in case of a property violation, formats the TLA+ error trace\nas the given format and dumps the output to the specified\nfile.  The file is relative to the same directory as the\nmain spec. The formats are \"json\", \"tlc\", \"tla\",\n\"tlcplain\", \"tlcTESpec\", \"tlcaction\", \"dot\", and \"cbor\".\nAll but \"json\" and \"tlc\" require the CommunityModules\n(https://github.com/tlaplus/CommunityModules) on the\nclasspath.  To dump to multiple formats, the -dumpTrace\nparameter may appear multiple times.\nThe git commits 1eb815620 and 386eaa19f show that adding new\nformats is easy.\n",
            true,
        ),
        valued("-inv", "expr", "evaluate the given (state-level) TLA+ formula expr as an invariant", true),
        valued(
            "-invlevel",
            "n",
            "with n \\in Nat, evaluate the invariant TLCGet(\"level\") < n,\nwhere TLCGet(\"level\") represents the distance of the current\nstate to some initial state. In other words, TLC will print the\nfirst trace it encounters with length n. After that, TLC will\nstop, unless the '-continue' parameter is specified.",
            true,
        ),
        flag("-debug", "print various debugging information - not for production use\n", true),
        valued(
            "-dump",
            "format file",
            "dump all states into the specified file.\nThe format parameter can be omitted, or it can be a comma-separated\nlist beginning with 'dot' that may also contain a subset of\nthe items 'colorize', 'actionlabels', and 'constrained'. If format is\nomitted, TLC writes a list of all reachable states, described by TLA+\nformulas, on file. Otherwise, TLC writes the state graph in dot format,\nthe input format of the GraphViz program for displaying graphs. \nThe parameter 'colorize' indicates that state transitions should be \ncolored according to the action generating the transition,  \nand 'actionlabels' indicates that they should be labeled with \nthe name of the action. The parameter 'constrained' causes TLC to include\nstates in the dot file that are excluded from the model via a state or\naction constraint.",
            true,
        ),
        valued("-fp", "N", "use the Nth irreducible polynomial from the list stored\nin the class FP64", true),
        valued("-fpbits", "num", "the number of MSB used by MultiFPSet to create nested\nFPSets; defaults to 1", true),
        valued(
            "-fpmem",
            "num",
            "a value in (0.0,1.0) representing the ratio of total\nphysical memory to devote to storing the fingerprints\nof found states; defaults to 0.25",
            true,
        ),
        flag(
            "-noGenerateSpecTE",
            "Whether to skip generating a trace exploration (TE) spec in\nthe event of TLC finding a state or behavior that does\nnot satisfy the invariants; TLC's default behavior is to\ngenerate this spec.",
            true,
        ),
        valued(
            "-teSpecOutDir",
            "some-dir-name",
            "Directory to which to output the TE spec if TLC generates\nan error trace. Can be a relative (to root spec dir)\nor absolute path. By default the TE spec is output\nto the same directory as the main spec.",
            true,
        ),
        flag("-gzip", "control if gzip is applied to value input/output streams;\ndefaults to 'off'", true),
        flag("-h", "display these help instructions", true),
        valued(
            "-loadTrace",
            "format file",
            "load a trace from the specified file in the given format\nto use as a constraint. The file is relative to the same\ndirectory as the main spec. At the time of writing, TLC\nsupports the \"tlc\" and the \"json\" formats.\nNote: -loadTrace is not supported in simulation mode.\n",
            true,
        ),
        valued("-maxSetSize", "num", "the size of the largest set which TLC will enumerate; defaults\nto 1000000 (10^6)", true),
        valued(
            "-metadir",
            "path",
            "specify the directory in which to store metadata; defaults to\nSPEC-directory/states if not specified",
            true,
        ),
        flag("-nowarning", "disable all warnings; defaults to reporting warnings", true),
        valued(
            "-suppressMessages",
            "codes",
            "suppress specific messages; comma-separated list of\nmessage codes; cannot be combined with -nowarning\nSANY message codes can be found in https://github.com/tlaplus/tlaplus/blob/master/tlatools/org.lamport.tlatools/src/tla2sany/semantic/ErrorCode.java#L38\nTLC message codes can be found in https://github.com/tlaplus/tlaplus/blob/master/tlatools/org.lamport.tlatools/src/tlc2/output/EC.java#L19",
            true,
        ),
        valued(
            "-messagesAsErrors",
            "codes",
            "treat specific messages as errors; comma-separated list of\nmessage codes\nSANY message codes can be found in https://github.com/tlaplus/tlaplus/blob/master/tlatools/org.lamport.tlatools/src/tla2sany/semantic/ErrorCode.java#L38\nTLC message codes can be found in https://github.com/tlaplus/tlaplus/blob/master/tlatools/org.lamport.tlatools/src/tlc2/output/EC.java#L19",
            true,
        ),
        valued("-recover", "id", "recover from the checkpoint with the specified id", true),
        flag("-terse", "do not expand values in Print statements; defaults to\nexpanding values", true),
        flag(
            "-tool",
            "run in 'tool' mode, surrounding output with message codes;\nif '-generateSpecTE' is specified, this is enabled\nautomatically",
            true,
        ),
        valued(
            "-userFile",
            "file",
            "an absolute path to a file in which to log user output (for\nexample, that which is produced by Print)",
            true,
        ),
        valued(
            "-workers",
            "num",
            "the number of TLC worker threads; defaults to 1. Use 'auto'\nto automatically select the number of threads based on the\nnumber of available cores.",
            true,
        ),
        Argument {
            name: "-debugger",
            sample: Some("nosuspend"),
            description: "run simulation or model-checking in debug mode such that TLC's\nstate-space exploration can be temporarily halted and variables\nbe inspected. The only debug front-end so far is the TLA+\nVSCode extension, which has to be downloaded and configured\nseparately, though other front-ends could be implemeted via the\ndebug-adapter-protocol.\nSpecifying the optional parameter 'nosuspend' causes\nTLC to start state-space exploration without waiting for a\ndebugger front-end to connect. Without 'nosuspend', TLC\nsuspends state-space exploration before the first ASSUME is\nevaluated (but after constants are processed). With 'nohalt',\nTLC does not halt state-space exploration when an evaluation\nor runtime error is caught. Without 'nohalt', evaluation or\nruntime errors can be inspected in the debugger before TLC\nterminates. The optional parameter 'port=1274' makes the\ndebugger listen on port 1274 instead of on the standard\nport 4712, and 'port=0' lets the debugger choose a port.\nMultiple optional parameters must be comma-separated.\nSpecifying '-debugger' implies '-workers 1'.",
            optional: false,
            sub_options: Some("nosuspend"),
        },
        flag("SPEC", "", false),
    ]
}

/// `Messages.getString("TLCDescription")`.
const DESCRIPTION: &str = "The model checker (TLC) provides the functionalities of model checking\nor simulation of TLA+ specifications. It may be invoked from the command\nline, or via the model checking functionality of the Toolbox.\n\nBy default, TLC starts in the model checking mode using breadth-first\napproach for the state space exploration.\n\nA pretty-printed and in-depth description of TLC can be found at:\n\n\t    https://lamport.azurewebsites.net/tla/current-tools.pdf";

const TIPS: &[&str] = &[
    "When using the  '-generateSpecTE' you can version the generated specification by doing:\n\t./tla2tools.jar -generateSpecTE MySpec.tla && NAME=\"SpecTE-$(date +%s)\" && sed -e \"s/MODULE SpecTE/MODULE $NAME/g\" SpecTE.tla > $NAME.tla",
    "If, while checking a SpecTE created via '-generateSpecTE', you get an error message concerning\nCONSTANT declaration and you've previous used 'integers' as model values, rename your\nmodel values to start with a non-numeral and rerun the model check to generate a new SpecTE.",
    "If, while checking a SpecTE created via '-generateSpecTE', you get a warning concerning\nduplicate operator definitions, this is likely due to the 'monolith' specification\ncreation. Try re-running TLC adding the 'nomonolith' option to the '-generateSpecTE'\nparameter.",
    "When using more than one worker, the reported depth might differ across runs. For small models, use a single worker. For large models, the diameter will almost always appear deterministic.",
];

/// `TLC.printUsage()`: the text `UsageGenerator.displayUsage` prints, `version` being
/// `TLCGlobals.Version.get()`.
pub(crate) fn text(version: &str) -> String {
    let mut model_check = shared_arguments();
    model_check.push(valued(
        "-dfid",
        "num",
        "run the model check in depth-first iterative deepening\nstarting with an initial depth of 'num'",
        true,
    ));
    model_check.push(flag("-view", "apply VIEW (if provided) when printing out states", true));
    let mut simulate = shared_arguments();
    simulate.push(valued("-depth", "num", "specifies the depth of random simulation; defaults to 100", true));
    simulate.push(valued(
        "-seed",
        "num",
        "provide the seed for random simulation; defaults to a\nrandom long pulled from a pseudo-RNG",
        true,
    ));
    simulate.push(valued("-aril", "num", "adjust the seed for random simulation; defaults to 0", true));
    simulate.push(Argument {
        name: "-simulate",
        sample: None,
        description: "run in simulation mode; optional parameters may be specified\ncomma delimited: 'num=X' where X is the maximum number of\ntotal traces to generate and/or 'file=Y' where Y is the\nabsolute-pathed prefix for trace file modules to be written\nby the simulation workers; for example Y='/a/b/c/tr' would\nproduce, e.g, '/a/b/c/tr_1_15'",
        optional: false,
        sub_options: Some("file=X,num=Y"),
    });
    display_usage(
        "TLC",
        version,
        "provides model checking and simulation of TLA+ specifications",
        DESCRIPTION,
        &[model_check, simulate],
        TIPS,
    )
}

/// `UsageGenerator.displayUsage(ps, ..., ' ')`, every `println` a line.
fn display_usage(command: &str, version: &str, summary: &str, description: &str, variants: &[Vec<Argument>], tips: &[&str]) -> String {
    let mut out = String::new();
    let mut println = |s: &str| {
        out.push_str(s);
        out.push('\n');
    };
    println("");
    println(&section("NAME"));
    println(&format!("\t{command} - {summary} - {version}\n\n"));
    let bold_name = markup(command, true);
    // `HashSet<Argument>`, equal by name; the first one added stays.
    let mut arguments: Vec<Argument> = Vec::new();
    println(&section("SYNOPSIS"));
    for variant in variants {
        println(&format!("\t{}", command_for_variant(&bold_name, variant)));
        for arg in variant {
            if !arguments.iter().any(|a| a.name == arg.name) {
                arguments.push(arg.clone());
            }
        }
    }
    println("");
    println(&section("DESCRIPTION"));
    let marked = mark_command(description, command, &bold_name);
    println(&format!("\t{}", marked.replace('\n', "\n\t")));
    println("");
    // `Collections.sort(orderedArguments, NAME_COMPARATOR)`.
    arguments.sort_by(|a, b| a.name.cmp(b.name));
    println(&section("OPTIONS"));
    for arg in &arguments {
        if arg.expects_value() || arg.optional || arg.is_dash() {
            let mut text = format!("\t{}", markup(arg.name, true));
            if let Some(sample) = arg.sample {
                text.push(' ');
                text.push_str(&markup(sample, false));
            }
            text.push_str("\n\t\t");
            text.push_str(&arg.description.replace('\n', "\n\t\t"));
            println(&text);
        }
    }
    println("");
    if !tips.is_empty() {
        println(&section("TIPS"));
        for tip in tips {
            println(&format!("\t{}\n", tip.replace('\n', "\n\t")));
        }
    }
    out
}

/// The description with each `TLC` that a `)`, a space or the end follows in bold
/// (`commandName + "(\\)|\\s|$)"`).
fn mark_command(description: &str, command: &str, bold_name: &str) -> String {
    let mut out = String::new();
    let mut rest = description;
    while let Some(i) = rest.find(command) {
        let after = &rest[i + command.len()..];
        match after.chars().next() {
            None => {
                out.push_str(&rest[..i]);
                out.push_str(bold_name);
                rest = after;
            }
            Some(c) if c == ')' || c.is_whitespace() => {
                out.push_str(&rest[..i]);
                out.push_str(bold_name);
                out.push(c);
                rest = &after[c.len_utf8()..];
            }
            Some(_) => {
                out.push_str(&rest[..i + command.len()]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `generateCommandForVariant(boldedCommandName, variant, arguments, ' ')`.
fn command_for_variant(bold_name: &str, variant: &[Argument]) -> String {
    let mut single_dash: Vec<&Argument> = Vec::new();
    let mut double_dash: Vec<&Argument> = Vec::new();
    let mut optional_valued: Vec<&Argument> = Vec::new();
    let mut required_valued: Vec<&Argument> = Vec::new();
    let mut required_valueless: Vec<&Argument> = Vec::new();
    for arg in variant {
        if arg.expects_value() {
            if arg.optional { optional_valued.push(arg) } else { required_valued.push(arg) }
        } else if arg.optional {
            if arg.is_dash() {
                single_dash.push(arg);
            } else if arg.is_dash_dash() {
                double_dash.push(arg);
            }
        } else {
            required_valueless.push(arg);
        }
    }
    let by_name = |a: &&Argument, b: &&Argument| a.name.cmp(b.name);
    single_dash.sort_by(by_name);
    double_dash.sort_by(by_name);
    optional_valued.sort_by(by_name);
    required_valued.sort_by(by_name);
    // `NAME_DASH_COMPARATOR`: dash arguments first.
    required_valueless.sort_by(|a, b| b.is_dash().cmp(&a.is_dash()).then(a.name.cmp(b.name)));
    let mut sb = bold_name.to_string();
    if !single_dash.is_empty() {
        let mut concatenation = String::from("-");
        let mut non_short = Vec::new();
        for arg in single_dash {
            if arg.is_short() { concatenation.push_str(arg.dashless()) } else { non_short.push(arg) }
        }
        if concatenation.len() > 1 {
            sb.push_str(&format!(" [{}]", markup(&concatenation, true)));
        }
        for arg in non_short {
            sb.push_str(&format!(" [{}", markup(&format!("-{}", arg.dashless()), true)));
            if let Some(sub) = arg.sub_options {
                sb.push_str(&format!(" [{sub}]"));
            }
            sb.push(']');
        }
    }
    for arg in double_dash {
        sb.push_str(&format!(" [{}", markup(arg.name, true)));
        if let Some(sub) = arg.sub_options {
            sb.push_str(&format!(" [{sub}]"));
        }
        sb.push(']');
    }
    for arg in optional_valued {
        sb.push_str(&format!(" [{} ", markup(arg.name, true)));
        if let Some(sub) = arg.sub_options {
            sb.push_str(&format!("[{sub}] "));
        }
        sb.push_str(&format!("{}]", markup(arg.sample.unwrap_or_default(), false)));
    }
    for arg in required_valued {
        sb.push_str(&format!(" {} {}", markup(arg.name, true), markup(arg.sample.unwrap_or_default(), false)));
    }
    for arg in required_valueless {
        sb.push_str(&format!(" {}", arg.name));
        if let Some(sub) = arg.sub_options {
            sb.push_str(&format!(" [{sub}]"));
        }
    }
    sb
}
