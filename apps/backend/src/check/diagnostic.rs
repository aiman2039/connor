use serde::{Serialize, Serializer};

/// `connor check` runs in stages. By default it reports only the first stage with
/// findings: a later stage is only as good as the files and intent before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Stage 1: `.connor.jsonc` / `.connor.md` files and folder layout.
    Metadata,
    /// Stage 2: declared intent is valid (`uses` targets, `allow` entries).
    Intent,
    /// Stage 3: real dependencies match the declared intent (needs the SCIP index).
    Dependencies,
    /// Stage 4: flow steps have code behind them; machines match the code and pass the search.
    Flows,
}

impl Stage {
    /// Every stage, in run order.
    pub const ALL: [Self; 4] = [
        Self::Metadata,
        Self::Intent,
        Self::Dependencies,
        Self::Flows,
    ];

    /// 1-based position in [`Stage::ALL`].
    pub fn number(self) -> usize {
        self as usize + 1
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::Intent => "intent",
            Self::Dependencies => "dependencies",
            Self::Flows => "flows",
        }
    }
}

impl Serialize for Stage {
    /// The stage number (1 to 4).
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.number() as u64)
    }
}

/// Stable rule codes. A diagnostic fails the check unless allowed; [`Code::is_warning`]
/// codes are reported and do not fail it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckCode"))]
pub enum Code {
    /// A folder has a package manifest or source files but no `.connor.jsonc` file.
    C0001,
    /// A `.connor.jsonc` file is invalid or misses a required field.
    C0002,
    /// A `declaredDeps` entry is not a valid dependency target.
    C0003,
    /// A real dependency that `declaredDeps` does not list.
    C0004,
    /// A `declaredDeps` entry with no real dependency behind it.
    C0005,
    /// An `allow` entry is invalid: no reason, unknown code, or a code that cannot be allowed.
    C0006,
    /// An `allow` entry that matches no finding.
    C0007,
    /// A `.connor.md` file is invalid (or has no `.connor.jsonc` beside it).
    C0008,
    /// Dependencies or allows declared in both `.connor.jsonc` and `.connor.md`.
    C0009,
    /// A real dependency on a folder the spec lists under `never`.
    C0010,
    /// A flow step with no code behind it (open circuit).
    C0011,
    /// A flow step names a symbol or folder that does not exist.
    C0012,
    /// A breaking change (an item removed or changed) to the public API of a `stable`
    /// component since the approved baseline (`connor-api.json`).
    C0013,
    /// A component owns too much code directly (a warning).
    C0014,
    /// Components depend on each other in a cycle.
    C0015,
    /// A `machine` block does not match its enum and transition table in the code.
    C0016,
    /// The search of a `machine` found a dead end, an unreachable state or a broken invariant.
    C0017,
    /// A flow is not a connected path, or a step's arrow does not fit its symbols.
    C0018,
    /// Another component uses a symbol that the component's `expose` list leaves out, or an
    /// `expose` name matches no symbol of the component.
    C0019,
    /// A public API change that is not C0013: only added items, or an `unstable`
    /// component (a warning).
    C0020,
    /// A third-party package the spec forbids, or one outside a closed `uses crate:` /
    /// `uses npm:` list.
    C0021,
    /// A declared third-party package (`uses crate:…`) that the component does not use.
    C0022,
    /// An effect the spec forbids (`never effect`, or not in `effects`).
    C0023,
    /// A dependency goes up the root `layers` order, breaks a root `tag … never tag …`
    /// rule, or a `layer` names no layer of the root `layers`.
    C0024,
    /// An `allow` whose `until` date has passed: it covers nothing any more (a warning).
    C0025,
    /// `.connor.jsonc` `oneLiner` and the spec `purpose` differ; `purpose` is the source
    /// (a warning).
    C0026,
    /// An approved component whose code facts changed since the approval, or that has no
    /// `factsHash` (a warning).
    C0027,
    /// C0027 under the root `require reviewed`: an error.
    C0028,
    /// A `holds` evidence line names no usable test (see the `--explain` page).
    C0029,
    /// A `holds` statement has no `by` line.
    C0030,
    /// A `.connor.jsonc` still has prose `spec` statements (a warning).
    C0031,
    /// A `holds` evidence test fails (`connor check --evidence`, the turn gate).
    C0032,
    /// Under the root `require flows for entries`: an entry point (an HTTP route handler or
    /// an `entry` line) that no flow step names.
    C0033,
    /// Under a root `require boundary|layer|expose|effects|holds`: a component without the
    /// line the rule asks for.
    C0034,
    /// A construct that a `forbid` rule names (`unsafe`, a panic, indexing, blocking in
    /// async code) in the component's non-test Rust code.
    C0035,
    /// A `guard <from> -> <sink> via <gate>`: a non-test call path from `from` reaches
    /// `sink` without passing `gate`.
    C0036,
    /// Spec lines that cannot all hold (a minimal unsatisfiable core of the spec formula).
    C0037,
    /// Weak evidence (a warning): a mutant of a function a `holds` statement's tests reach
    /// survives them (`connor check --mutants`).
    C0038,
    /// A `never` line the root `layers` and `tag` rules already imply.
    C0039,
    /// Under a component's `require holds property|proof`: a `holds` statement whose
    /// evidence is below that tier.
    C0040,
}

impl Code {
    /// Every code, in order.
    pub const ALL: [Self; 40] = [
        Self::C0001,
        Self::C0002,
        Self::C0003,
        Self::C0004,
        Self::C0005,
        Self::C0006,
        Self::C0007,
        Self::C0008,
        Self::C0009,
        Self::C0010,
        Self::C0011,
        Self::C0012,
        Self::C0013,
        Self::C0014,
        Self::C0015,
        Self::C0016,
        Self::C0017,
        Self::C0018,
        Self::C0019,
        Self::C0020,
        Self::C0021,
        Self::C0022,
        Self::C0023,
        Self::C0024,
        Self::C0025,
        Self::C0026,
        Self::C0027,
        Self::C0028,
        Self::C0029,
        Self::C0030,
        Self::C0031,
        Self::C0032,
        Self::C0033,
        Self::C0034,
        Self::C0035,
        Self::C0036,
        Self::C0037,
        Self::C0038,
        Self::C0039,
        Self::C0040,
    ];

    /// The stage that reports this code. C0007 is reported in the later of
    /// [`Stage::Intent`] and the stage of the code its `allow` names.
    pub fn stage(self) -> Stage {
        match self {
            Self::C0001 | Self::C0002 | Self::C0008 | Self::C0009 | Self::C0014 | Self::C0026 => {
                Stage::Metadata
            }
            Self::C0003 | Self::C0006 | Self::C0007 | Self::C0025 => Stage::Intent,
            Self::C0031 => Stage::Metadata,
            Self::C0030 | Self::C0034 | Self::C0037 | Self::C0039 => Stage::Intent,
            Self::C0029 | Self::C0032 | Self::C0033 | Self::C0036 | Self::C0038 | Self::C0040 => {
                Stage::Flows
            }
            Self::C0004
            | Self::C0005
            | Self::C0010
            | Self::C0013
            | Self::C0015
            | Self::C0019
            | Self::C0020
            | Self::C0021
            | Self::C0022
            | Self::C0023
            | Self::C0024
            | Self::C0027
            | Self::C0028
            | Self::C0035 => Stage::Dependencies,
            Self::C0011 | Self::C0012 | Self::C0016 | Self::C0017 | Self::C0018 => Stage::Flows,
        }
    }

    /// Parses a code as written in an `allow` entry.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|code| code.to_string() == raw.trim())
    }

    /// Codes an `allow` entry may suppress. A broken `.connor.jsonc` or a broken `allow`
    /// must always be fixed, never suppressed.
    pub fn allowable(self) -> bool {
        matches!(
            self,
            Self::C0001
                | Self::C0003
                | Self::C0004
                | Self::C0005
                | Self::C0010
                | Self::C0011
                | Self::C0013
                | Self::C0014
                | Self::C0015
                | Self::C0016
                | Self::C0017
                | Self::C0019
                | Self::C0020
                | Self::C0021
                | Self::C0022
                | Self::C0023
                | Self::C0024
                | Self::C0027
                | Self::C0028
                | Self::C0033
                | Self::C0034
                | Self::C0035
                | Self::C0036
                | Self::C0039
        )
    }

    /// True when findings with this code are reported but do not fail the check.
    pub fn is_warning(self) -> bool {
        matches!(
            self,
            Self::C0014
                | Self::C0020
                | Self::C0025
                | Self::C0026
                | Self::C0027
                | Self::C0031
                | Self::C0038
                | Self::C0039
        )
    }
}

impl std::fmt::Display for Code {
    /// The code exactly as written in diagnostics and `allow` entries, e.g. `C0001`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl Diagnostic {
    /// Stable identity across runs: code, component and target, without the line.
    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.code,
            self.component.as_deref().unwrap_or(""),
            self.target.as_deref().unwrap_or("")
        )
    }
}

/// One finding. Field order defines the sort order: file, line, code, message.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckDiagnostic"))]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    /// Repo-relative path, `/`-separated.
    pub file: String,
    /// 1-based line, when known.
    pub line: Option<usize>,
    pub code: Code,
    pub message: String,
    pub help: Option<String>,
    /// Component whose `.connor.jsonc` may hold an `allow` for this finding.
    pub component: Option<String>,
    /// What the finding is about, matched against `allow.target`.
    pub target: Option<String>,
    /// The stage that reports the finding (1 to 4).
    #[cfg_attr(test, ts(type = "number"))]
    pub stage: Stage,
}
