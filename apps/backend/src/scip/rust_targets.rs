//! One symbol form for every rust-analyzer. Since 1.101 a Rust symbol starts with its
//! Cargo target (`lib/option/Option#`, `bin/connor/tui/run().`) where older ones start at
//! the crate (`option/Option#`, `tui/run().`, and `crate/` for the crate itself). Connor
//! and the API baselines users committed use the older form, so an index is brought back
//! to it as it is read.

/// Every Rust symbol starts with this.
const SCHEME: &str = "rust-analyzer ";
/// The crate itself, in the older form.
const CRATE: &str = "crate/";
/// Targets without a name of their own.
const PLAIN: &[&str] = &["lib/", "proc-macro/", "custom-build/"];
/// Targets with their name after them: `test/it/`.
const NAMED: &[&str] = &["bin/", "test/", "bench/", "example/"];

pub(super) struct RustTargets;

impl RustTargets {
    /// Takes the target off every symbol of an index that has them.
    pub(super) fn strip(index: &mut scip::types::Index) {
        if !Self::has_targets(index) {
            return;
        }
        for doc in &mut index.documents {
            for occurrence in &mut doc.occurrences {
                Self::shorten(&mut occurrence.symbol);
            }
            doc.symbols.iter_mut().for_each(Self::info);
        }
        index.external_symbols.iter_mut().for_each(Self::info);
    }

    fn info(info: &mut scip::types::SymbolInformation) {
        Self::shorten(&mut info.symbol);
        Self::shorten(&mut info.enclosing_symbol);
        for relation in &mut info.relationships {
            Self::shorten(&mut relation.symbol);
        }
    }

    /// Each index defines its crates. They are targets in the newer form and `crate/` in
    /// the older one, where `lib/` can only be a module that has that name.
    fn has_targets(index: &scip::types::Index) -> bool {
        let mut targets = false;
        for occurrence in index.documents.iter().flat_map(|d| &d.occurrences) {
            match Self::split(&occurrence.symbol) {
                Some((_, CRATE)) => return false,
                Some((_, path)) => targets |= Self::without_target(path) == Some(""),
                None => {}
            }
        }
        targets
    }

    /// `rust-analyzer cargo <package> <version> ` and the path after it.
    fn split(symbol: &str) -> Option<(&str, &str)> {
        let rest = symbol.strip_prefix(SCHEME)?;
        let (at, _) = rest.match_indices(' ').nth(2)?;
        Some(symbol.split_at(SCHEME.len() + at + 1))
    }

    fn without_target(path: &str) -> Option<&str> {
        if let Some(rest) = PLAIN.iter().find_map(|t| path.strip_prefix(t)) {
            return Some(rest);
        }
        let named = NAMED.iter().find_map(|t| path.strip_prefix(t))?;
        named.split_once('/').map(|(_, rest)| rest)
    }

    fn shorten(symbol: &mut String) {
        if let Some((head, path)) = Self::split(symbol)
            && let Some(rest) = Self::without_target(path)
        {
            let rest = if rest.is_empty() { CRATE } else { rest };
            *symbol = format!("{head}{rest}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The paths after [`RustTargets::strip`] of an index that uses `paths`.
    fn stripped(paths: &[&str]) -> Vec<String> {
        let mut doc = scip::types::Document::new();
        for path in paths {
            let mut occurrence = scip::types::Occurrence::new();
            occurrence.symbol = format!("rust-analyzer cargo a 0.1.0 {path}");
            doc.occurrences.push(occurrence);
        }
        let mut info = scip::types::SymbolInformation::new();
        info.symbol = "rust-analyzer cargo std https://x lib/net/".to_string();
        let mut index = scip::types::Index::new();
        index.documents.push(doc);
        index.external_symbols.push(info);
        RustTargets::strip(&mut index);
        index.documents[0]
            .occurrences
            .iter()
            .map(|o| &o.symbol)
            .chain([&index.external_symbols[0].symbol])
            .filter_map(|s| s.splitn(5, ' ').nth(4).map(str::to_string))
            .collect()
    }

    #[test]
    fn the_target_goes_and_the_crate_keeps_its_older_name() {
        assert_eq!(
            stripped(&[
                "lib/",
                "lib/S#m().",
                "lib/lib/f().",
                "bin/tool/main().",
                "bin/tool/",
                "test/it/t().",
                "custom-build/main().",
                "proc-macro/Parser:",
            ]),
            [
                "crate/", "S#m().", "lib/f().", "main().", "crate/", "t().", "main().", "Parser:",
                "net/",
            ]
        );
    }

    #[test]
    fn a_module_named_like_a_target_stays_in_the_older_form() {
        let old = ["crate/", "lib/", "lib/f().", "bin/x/f()."];
        let mut want = old.map(String::from).to_vec();
        want.push("lib/net/".to_string());
        assert_eq!(stripped(&old), want);
    }
}
