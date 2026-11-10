//! Qualified names from SCIP symbol strings (`check/impl#[CheckHelpers]run().`).

/// A symbol's path, outermost first: `["check", "CheckHelpers", "run"]`. A file segment
/// loses its extension (`chartView.ts` -> `chartView`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolPath {
    pub segments: Vec<String>,
    /// The last segment sits on a type, so a spec must name that type too.
    pub on_type: bool,
    /// Per segment: true when it is a type.
    types: Vec<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Namespace,
    Type,
    Other,
    TypeParam,
}

impl SymbolPath {
    /// Parses the descriptors of a global SCIP symbol. `None` for local symbols and for
    /// text that is not a SCIP symbol.
    pub fn parse(symbol: &str) -> Option<Self> {
        let descriptors = symbol.splitn(5, ' ').nth(4)?;
        let parts = Self::parts(descriptors)?;
        let mut segments: Vec<(String, Part)> = Vec::new();
        let mut iter = parts.into_iter().peekable();
        while let Some((name, part)) = iter.next() {
            match part {
                Part::TypeParam => {}
                Part::Type if name == "impl" => {
                    // rust-analyzer: `impl#[Self][Trait]method().`; the self type names it.
                    if let Some((self_type, Part::TypeParam)) = iter.next() {
                        segments.push((Self::without_generics(&self_type), Part::Type));
                    }
                    while iter.peek().is_some_and(|(_, p)| *p == Part::TypeParam) {
                        iter.next();
                    }
                }
                _ => segments.push((Self::without_extension(name, part), part)),
            }
        }
        let on_type = segments.len() >= 2 && segments[segments.len() - 2].1 == Part::Type;
        Some(Self {
            types: segments
                .iter()
                .map(|(_, part)| *part == Part::Type)
                .collect(),
            segments: segments.into_iter().map(|(name, _)| name).collect(),
            on_type,
        })
    }

    /// True when `name` (`Type::method` or `method`) is a `::` suffix of this path.
    pub fn ends_with(&self, name: &str) -> bool {
        let wanted: Vec<&str> = name.split("::").collect();
        self.segments.len() >= wanted.len()
            && self.segments[self.segments.len() - wanted.len()..]
                .iter()
                .map(String::as_str)
                .eq(wanted.iter().copied())
    }

    /// True when `name` names this symbol as a spec must: a suffix of the path, with the
    /// type written when the symbol sits on one.
    pub fn is_named_by(&self, name: &str) -> bool {
        self.ends_with(name) && (!self.on_type || name.contains("::"))
    }

    /// True when `name` names this symbol or a type or module that contains it, as a spec
    /// must (see [`SymbolPath::is_named_by`]): `Type` covers `Type::method`.
    pub fn is_covered_by(&self, name: &str) -> bool {
        (1..=self.segments.len()).any(|len| {
            let prefix = Self {
                segments: self.segments[..len].to_vec(),
                on_type: len >= 2 && self.types[len - 2],
                types: self.types[..len].to_vec(),
            };
            prefix.is_named_by(name)
        })
    }

    /// The outermost item that holds this symbol: its first type (`CheckHelpers` for
    /// `CheckHelpers::run`, `Phase` for `Phase::Idle`), else the symbol's own name.
    pub fn item(&self) -> &str {
        let at = self
            .types
            .iter()
            .position(|t| *t)
            .unwrap_or(self.segments.len().saturating_sub(1));
        self.segments.get(at).map_or("", String::as_str)
    }

    /// `Type::method` or the plain name.
    pub fn short(&self) -> String {
        let keep = if self.on_type { 2 } else { 1 };
        self.segments[self.segments.len().saturating_sub(keep)..].join("::")
    }

    fn without_extension(name: String, part: Part) -> String {
        if part == Part::Namespace
            && let Some((stem, ext)) = name.rsplit_once('.')
            && matches!(ext, "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "rs")
        {
            return stem.to_string();
        }
        name
    }

    /// `Foo<T>` -> `Foo`.
    fn without_generics(name: &str) -> String {
        name.split('<').next().unwrap_or(name).to_string()
    }

    /// Splits descriptors into names and their kinds. `None` when the text is malformed.
    fn parts(descriptors: &str) -> Option<Vec<(String, Part)>> {
        let chars: Vec<char> = descriptors.chars().collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            match chars[i] {
                '[' => {
                    i += 1;
                    let (name, next) = Self::name(&chars, i)?;
                    if chars.get(next) != Some(&']') {
                        return None;
                    }
                    out.push((name, Part::TypeParam));
                    i = next + 1;
                }
                '(' => {
                    // A parameter descriptor: `(name)`; not part of the path.
                    let (_, next) = Self::name(&chars, i + 1)?;
                    i = next + 1;
                }
                _ => {
                    let (name, next) = Self::name(&chars, i)?;
                    let (part, after) = Self::suffix(&chars, next)?;
                    out.push((name, part));
                    i = after;
                }
            }
        }
        Some(out)
    }

    /// A plain or backtick-quoted name (`` `` `` escapes one backtick). Returns it and the
    /// index after it.
    fn name(chars: &[char], start: usize) -> Option<(String, usize)> {
        if chars.get(start) == Some(&'`') {
            let mut out = String::new();
            let mut i = start + 1;
            while i < chars.len() {
                if chars[i] == '`' {
                    if chars.get(i + 1) == Some(&'`') {
                        out.push('`');
                        i += 2;
                        continue;
                    }
                    return Some((out, i + 1));
                }
                out.push(chars[i]);
                i += 1;
            }
            return None;
        }
        let mut i = start;
        while i < chars.len()
            && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '+' | '-' | '$'))
        {
            i += 1;
        }
        Some((chars[start..i].iter().collect(), i))
    }

    /// The descriptor suffix at `i`: `/`, `#`, `.`, `:`, `!`, or a method `(…).`.
    fn suffix(chars: &[char], i: usize) -> Option<(Part, usize)> {
        match chars.get(i)? {
            '/' => Some((Part::Namespace, i + 1)),
            '#' => Some((Part::Type, i + 1)),
            '.' | ':' | '!' => Some((Part::Other, i + 1)),
            '(' => {
                let close = (i..chars.len()).find(|&j| chars[j] == ')')?;
                (chars.get(close + 1) == Some(&'.')).then_some((Part::Other, close + 2))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(descriptors: &str) -> SymbolPath {
        SymbolPath::parse(&format!("rust-analyzer cargo x 0.1.0 {descriptors}")).unwrap()
    }

    #[test]
    fn rust_inherent_trait_and_free_paths() {
        let inherent = path("check/impl#[CheckHelpers]run().");
        assert_eq!(inherent.segments, ["check", "CheckHelpers", "run"]);
        assert!(inherent.on_type);
        assert_eq!(inherent.short(), "CheckHelpers::run");
        let trait_impl = path("a/impl#[Foo][`Bar<u8>`]go().");
        assert_eq!(trait_impl.segments, ["a", "Foo", "go"]);
        let free = path("check/tests/run().");
        assert_eq!(free.segments, ["check", "tests", "run"]);
        assert!(!free.on_type);
        assert_eq!(path("a/Foo#").short(), "Foo");
        assert_eq!(path("a/Phase#Idle.").short(), "Phase::Idle");
        let generic = path("a/impl#[`Foo<T>`][T]new().");
        assert_eq!(generic.segments, ["a", "Foo", "new"]);
    }

    #[test]
    fn typescript_paths_drop_the_file_extension() {
        let symbol = path("src/chart/`chartView.ts`/flowKey().");
        assert_eq!(symbol.segments, ["src", "chart", "chartView", "flowKey"]);
        assert!(!symbol.on_type);
        let method = path("src/`a.ts`/Foo#bar().");
        assert_eq!(method.short(), "Foo::bar");
        assert!(method.on_type);
    }

    #[test]
    fn specs_must_qualify_methods_but_not_free_functions() {
        let method = path("check/impl#[CheckHelpers]run().");
        assert!(method.is_named_by("CheckHelpers::run"));
        assert!(method.is_named_by("check::CheckHelpers::run"));
        assert!(!method.is_named_by("run"));
        assert!(method.ends_with("run"));
        assert!(!method.ends_with("Other::run"));
        let free = path("check/load().");
        assert!(free.is_named_by("load"));
        assert!(free.is_named_by("check::load"));
    }

    #[test]
    fn a_type_or_module_covers_its_members() {
        let method = path("check/impl#[CheckHelpers]run().");
        assert!(method.is_covered_by("CheckHelpers"));
        assert!(method.is_covered_by("CheckHelpers::run"));
        assert!(method.is_covered_by("check"));
        assert!(!method.is_covered_by("run"));
        assert!(!method.is_covered_by("CheckHelpers::other"));
        assert_eq!(method.item(), "CheckHelpers");
        let variant = path("a/Phase#Idle.");
        assert!(variant.is_covered_by("Phase"));
        assert_eq!(variant.item(), "Phase");
        let free = path("a/load().");
        assert!(free.is_covered_by("load"));
        assert!(!free.is_covered_by("loa"));
        assert_eq!(free.item(), "load");
        let ts = path("src/`a.ts`/Foo#bar().");
        assert!(ts.is_covered_by("Foo"));
        assert_eq!(ts.item(), "Foo");
    }

    #[test]
    fn malformed_text_is_none() {
        assert!(SymbolPath::parse("local 12").is_none());
        assert!(SymbolPath::parse("rust-analyzer cargo x 0.1.0 a/`unterminated").is_none());
    }
}
