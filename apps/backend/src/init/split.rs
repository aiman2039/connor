//! Proposes sub-components for an oversized component from the imports between its files.
//! It only proposes: moving files changes imports, so a person or an agent does that.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A folder with fewer code files than this has nothing useful to split.
const MIN_FILES: usize = 12;
const MAX_ROUNDS: usize = 20;
const SHARED: &str = "shared";
const OTHER: &str = "other";
/// Files larger than this are not read for imports.
const MAX_PARSE_BYTES: u64 = 1024 * 1024;
/// Code files of a folder, and the `(importer, imported)` pairs between them.
type SiblingImports = (Vec<String>, Vec<(String, String)>);

/// One proposed sub-folder and the files that would move to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitGroup {
    pub name: String,
    pub files: Vec<String>,
}

/// A proposed split of one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitProposal {
    pub folder: String,
    pub groups: Vec<SplitGroup>,
}

pub(super) struct SplitHelpers;

impl SplitHelpers {
    /// The proposal for a component: its `src` when that holds the code, else the folder.
    /// `None` when the imports do not divide the files into at least two groups.
    pub(super) fn propose(workspace_root: &Path, component: &str) -> Option<SplitProposal> {
        let src = format!("{component}/src");
        [src, component.to_string()].into_iter().find_map(|folder| {
            let (files, imports) = Self::sibling_imports(&workspace_root.join(&folder))?;
            let groups = Self::groups(&files, &imports);
            (groups.iter().filter(|g| Self::is_real(&g.name)).count() >= 2)
                .then_some(SplitProposal { folder, groups })
        })
    }

    /// Rust, TypeScript and JavaScript files directly in `dir`, sorted, and the
    /// `(importer, imported)` pairs between them. `None` when `dir` cannot be read.
    fn sibling_imports(dir: &Path) -> Option<SiblingImports> {
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                Self::language_for(name)
                    .is_some_and(|l| matches!(l.as_str(), "Rust" | "TypeScript" | "JavaScript"))
            })
            .collect();
        files.sort();
        let mut imports = Vec::new();
        let stems: Vec<(String, String)> = files
            .iter()
            .filter_map(|name| {
                let stem = name.rsplit_once('.').map(|(stem, _)| stem.to_string())?;
                if matches!(stem.as_str(), "index" | "mod" | "lib" | "main") {
                    return None;
                }
                Some((stem, name.clone()))
            })
            .collect();
        for source_name in &files {
            let Some(source_lang) = Self::language_for(source_name) else {
                continue;
            };
            let source_path = dir.join(source_name);
            let Ok(meta) = std::fs::metadata(&source_path) else {
                continue;
            };
            if meta.len() > MAX_PARSE_BYTES {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&source_path) else {
                continue;
            };
            for (stem, target_name) in &stems {
                if target_name == source_name {
                    continue;
                }
                let tokens = Self::import_tokens(source_lang.as_str(), stem);
                if Self::first_matching_line(&source, &tokens).is_some() {
                    imports.push((source_name.clone(), target_name.clone()));
                }
            }
        }
        Some((files, imports))
    }

    fn language_for(name: &str) -> Option<String> {
        let ext = name.rsplit_once('.').map(|(_, ext)| ext)?;
        let lang = match ext {
            "rs" => "Rust",
            "ts" | "tsx" | "mts" | "cts" => "TypeScript",
            "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
            _ => return None,
        };
        Some(lang.to_string())
    }

    fn import_tokens(language: &str, stem: &str) -> Vec<String> {
        match language {
            "Rust" => vec![
                format!("::{stem}::"),
                format!("::{stem};"),
                format!("mod {stem};"),
                format!("use {stem}"),
            ],
            "TypeScript" | "JavaScript" => ["", ".js", ".jsx", ".mjs", ".ts", ".tsx"]
                .iter()
                .flat_map(|ext| [format!("/{stem}{ext}\""), format!("/{stem}{ext}'")])
                .chain([format!("./{stem}/")])
                .collect(),
            _ => Vec::new(),
        }
    }

    fn first_matching_line(source: &str, tokens: &[String]) -> Option<usize> {
        if tokens.is_empty() {
            return None;
        }
        source.lines().enumerate().find_map(|(idx, line)| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") || trimmed.starts_with('*') {
                return None;
            }
            if tokens.iter().any(|token| line.contains(token)) {
                Some(idx + 1)
            } else {
                None
            }
        })
    }

    fn is_real(name: &str) -> bool {
        name != SHARED && name != OTHER
    }

    fn groups(files: &[String], imports: &[(String, String)]) -> Vec<SplitGroup> {
        let code: Vec<&str> = files
            .iter()
            .map(String::as_str)
            .filter(|f| !Self::is_test(f))
            .collect();
        if code.len() < MIN_FILES {
            return Vec::new();
        }
        let known: BTreeSet<&str> = code.iter().copied().collect();
        let links: Vec<(&str, &str)> = imports
            .iter()
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .filter(|(from, to)| known.contains(from) && known.contains(to))
            .collect();
        let hubs = Self::hubs(&code, &links);
        let labels = Self::propagate(&code, &links, &hubs);
        let mut members: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
        for (file, label) in &labels {
            members.entry(*label).or_default().push(file);
        }
        let mut out = Vec::new();
        let mut other = Vec::new();
        let mut used = BTreeSet::new();
        for files in members.into_values() {
            if files.len() < 2 {
                other.extend(files);
                continue;
            }
            let name = Self::name(&files, &mut used);
            out.push((name, files));
        }
        out.push((SHARED.to_string(), hubs.into_iter().collect()));
        out.push((OTHER.to_string(), other));
        let mut groups: Vec<SplitGroup> = out
            .into_iter()
            .filter(|(_, files)| !files.is_empty())
            .map(|(name, files)| SplitGroup {
                name,
                files: files.into_iter().map(str::to_string).collect(),
            })
            .collect();
        Self::add_tests(&mut groups, files);
        groups.sort_by_key(|g| (!Self::is_real(&g.name), std::cmp::Reverse(g.files.len())));
        groups
    }

    /// Files most of the folder imports, or that import most of it. They would tie every
    /// group together, so they are proposed as a group of their own.
    fn hubs<'a>(code: &[&'a str], links: &[(&str, &str)]) -> BTreeSet<&'a str> {
        let limit = (code.len() / 8).max(4);
        code.iter()
            .copied()
            .filter(|file| {
                let incoming = links.iter().filter(|(_, to)| to == file).count();
                let outgoing = links.iter().filter(|(from, _)| from == file).count();
                incoming > limit || outgoing > limit
            })
            .collect()
    }

    /// Label propagation: each file takes the label most of its neighbours have. Files are
    /// visited in name order and ties go to the lowest label, so the result is stable.
    fn propagate<'a>(
        code: &[&'a str],
        links: &[(&str, &str)],
        hubs: &BTreeSet<&str>,
    ) -> BTreeMap<&'a str, usize> {
        let free: Vec<&'a str> = code.iter().copied().filter(|f| !hubs.contains(f)).collect();
        let mut labels: BTreeMap<&'a str, usize> =
            free.iter().enumerate().map(|(i, f)| (*f, i)).collect();
        for _ in 0..MAX_ROUNDS {
            let mut changed = false;
            for file in &free {
                let mut votes: BTreeMap<usize, usize> = BTreeMap::new();
                for (from, to) in links {
                    let peer = if from == file {
                        to
                    } else if to == file {
                        from
                    } else {
                        continue;
                    };
                    if let Some(label) = labels.get(peer) {
                        *votes.entry(*label).or_default() += 1;
                    }
                }
                let best = votes
                    .iter()
                    .max_by_key(|(label, n)| (**n, std::cmp::Reverse(**label)));
                if let Some((label, _)) = best
                    && labels.get(file) != Some(label)
                {
                    labels.insert(file, *label);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        labels
    }

    /// The word most files in the group start with, else the first file's first word.
    fn name(files: &[&str], used: &mut BTreeSet<String>) -> String {
        let mut words: BTreeMap<String, usize> = BTreeMap::new();
        for file in files {
            *words.entry(Self::first_word(file)).or_default() += 1;
        }
        let best = words
            .iter()
            .max_by_key(|(word, n)| (**n, std::cmp::Reverse((*word).clone())))
            .map_or_else(|| OTHER.to_string(), |(word, _)| word.clone());
        let mut name = best.clone();
        let mut next = 2;
        while !used.insert(name.clone()) || !Self::is_real(&name) {
            name = format!("{best}{next}");
            next += 1;
        }
        name
    }

    /// `agentView.ts` gives `agent`, `Provider_card.rs` gives `provider`.
    fn first_word(file: &str) -> String {
        let stem = file.split('.').next().unwrap_or(file);
        let mut word = String::new();
        for (i, c) in stem.chars().enumerate() {
            if !c.is_alphabetic() || (i > 0 && c.is_uppercase()) {
                break;
            }
            word.extend(c.to_lowercase());
        }
        word
    }

    fn is_test(file: &str) -> bool {
        file.contains(".test.") || file.contains(".spec.") || file.contains("_test.")
    }

    /// Puts each test file in the group of the file it tests.
    fn add_tests(groups: &mut [SplitGroup], files: &[String]) {
        for test in files.iter().filter(|f| Self::is_test(f)) {
            let subject = test
                .split('.')
                .next()
                .unwrap_or(test)
                .trim_end_matches("_test");
            let stem = |f: &String| f.split('.').next().unwrap_or(f) == subject;
            if let Some(group) = groups.iter_mut().find(|g| g.files.iter().any(stem)) {
                group.files.push(test.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: usize, prefix: &str) -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}.ts")).collect()
    }

    /// Each file imports the next two, so `prefix` files form one connected group.
    fn chain(files: &[String]) -> Vec<(String, String)> {
        (0..files.len())
            .flat_map(|i| [i + 1, i + 2].map(|j| (i, j)))
            .filter(|(_, j)| *j < files.len())
            .map(|(i, j)| (files[i].clone(), files[j].clone()))
            .collect()
    }

    #[test]
    fn connected_files_group_and_hubs_stand_apart() {
        let chart = names(8, "chart");
        let agent = names(8, "agent");
        let mut files = [chart.clone(), agent.clone()].concat();
        let mut imports = [chain(&chart), chain(&agent)].concat();
        files.push("types.ts".to_string());
        imports.extend(
            files[..16]
                .iter()
                .map(|f| (f.clone(), "types.ts".to_string())),
        );
        files.push("chart0.test.ts".to_string());

        let groups = SplitHelpers::groups(&files, &imports);
        let by_name = |n: &str| groups.iter().find(|g| g.name == n).unwrap();
        assert_eq!(by_name("chart").files.len(), 9);
        assert!(
            by_name("chart")
                .files
                .contains(&"chart0.test.ts".to_string())
        );
        assert_eq!(by_name("agent").files.len(), 8);
        assert_eq!(by_name(SHARED).files, ["types.ts"]);
    }

    #[test]
    fn small_folders_get_no_proposal() {
        let files = names(MIN_FILES - 1, "a");
        assert!(SplitHelpers::groups(&files, &chain(&files)).is_empty());
    }
}
