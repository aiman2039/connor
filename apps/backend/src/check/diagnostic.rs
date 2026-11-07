use serde::Serialize;

/// Stable rule codes. Every diagnostic is an error: it fails the check unless allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Code {
    /// A folder has a package manifest but no `.connor` file.
    C0001,
    /// A `.connor` file is invalid or misses a required field.
    C0002,
    /// A `declaredDeps` entry is not a valid dependency target.
    C0003,
    /// A real dependency that `declaredDeps` does not list.
    C0004,
    /// A `declaredDeps` entry with no real dependency behind it.
    C0005,
}

impl std::fmt::Display for Code {
    /// The code exactly as written in diagnostics and `allow` entries, e.g. `C0001`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

/// One finding. Field order defines the sort order: file, line, code, message.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    /// Repo-relative path, `/`-separated.
    pub file: String,
    /// 1-based line, when known.
    pub line: Option<usize>,
    pub code: Code,
    pub message: String,
    pub help: Option<String>,
}
