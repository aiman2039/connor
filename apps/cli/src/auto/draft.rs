//! The files a `connor init --auto` run changes. A normal run writes each change at once
//! (the next `connor check` reads it); a dry run keeps them here and writes nothing.
//! Reads go through the changes first, so later steps see earlier ones in both modes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use connor_backend::fix::FixHelpers;
use connor_backend::init::{PLACEHOLDER, SectionHelpers};
use connor_backend::scope::AtomicFile;
use connor_backend::spec::{SPEC_FILE, Spec, SpecParser};

/// One changed file: its text before the run (`None`: new) and now.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    before: Option<String>,
    after: String,
}

pub struct Draft {
    root: PathBuf,
    dry_run: bool,
    /// Repo-relative path to its change, sorted.
    changes: BTreeMap<String, Change>,
}

impl Draft {
    /// Direct child claims for synthesis and review. Leave out generated evidence
    /// inventories, but keep owner notes on either side of them.
    pub fn child_claims<'a>(
        &self,
        parent: &str,
        folders: impl IntoIterator<Item = &'a str>,
    ) -> String {
        let folders = folders
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        let mut claims = Vec::new();
        for child in &folders {
            if *child == "." {
                continue;
            }
            let owner = Path::new(child)
                .ancestors()
                .skip(1)
                .filter_map(Path::to_str)
                .map(|p| if p.is_empty() { "." } else { p })
                .find(|p| folders.contains(p));
            if owner != Some(parent) {
                continue;
            }
            if let Some(text) = self.read(&Self::spec_path(child)) {
                let contract = Self::claims(&text);
                claims.push(format!(
                    "Child contract (claims to check against evidence): {}",
                    serde_json::json!({"folder":child,"contract":contract.trim()})
                ));
            }
        }
        claims.join("\n")
    }

    /// A contract without its generated evidence.
    pub fn claims(text: &str) -> String {
        text.split_once("<!-- connor:evidence ")
            .and_then(|(before, tail)| {
                tail.split_once("<!-- /connor:evidence -->")
                    .map(|(_, after)| format!("{}\n{}", before.trim_end(), after.trim_start()))
            })
            .unwrap_or_else(|| text.to_string())
            .trim()
            .to_string()
    }

    /// Writes the change of one component's contract. It leaves the draft only after the
    /// write: a failed one can be tried again.
    pub fn apply_one(&mut self, folder: &str) -> Result<usize, String> {
        let path = Self::spec_path(folder);
        let change = self
            .changes
            .get(&path)
            .cloned()
            .ok_or_else(|| format!("{folder} has no change"))?;
        let mut one = Self {
            root: self.root.clone(),
            dry_run: self.dry_run,
            changes: BTreeMap::from([(path.clone(), change)]),
        };
        let count = one.apply_preview()?;
        self.changes.remove(&path);
        Ok(count)
    }

    /// True when the contract `text` has every section and a real `purpose`; one that does
    /// not parse counts as filled (its owner must fix it).
    pub fn is_filled(folder: &str, text: &str) -> bool {
        SpecParser::parse(text, folder).map_or(true, |spec| {
            SectionHelpers::is_filled(text) && !Self::needs_purpose(&spec)
        })
    }

    pub(super) fn needs_purpose(spec: &Spec) -> bool {
        spec.purpose
            .as_deref()
            .is_none_or(|p| p.trim().is_empty() || p.trim() == PLACEHOLDER)
    }

    pub fn new(root: &Path, dry_run: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            dry_run,
            changes: BTreeMap::new(),
        }
    }

    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// Keep the entire population pass in memory until all draft reviews pass.
    pub(super) fn stage<T>(
        &mut self,
        edit: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.dry_run {
            return edit(self);
        }
        // Earlier bootstrap changes are already on disk.
        let mut staged = Self::new(&self.root, true);
        let result = edit(&mut staged)?;
        for (path, change) in staged.changes {
            self.write(&path, &change.after)?;
        }
        Ok(result)
    }

    /// The file's text as the run sees it; `None` when it does not exist.
    pub fn read(&self, path: &str) -> Option<String> {
        match self.changes.get(path) {
            Some(change) => Some(change.after.clone()),
            None => std::fs::read_to_string(self.root.join(path)).ok(),
        }
    }

    /// The file's text before the run; `None` when it did not exist.
    pub fn before(&self, path: &str) -> Option<String> {
        match self.changes.get(path) {
            Some(change) => change.before.clone(),
            None => self.read(path),
        }
    }

    /// Sets the file's text. False when it already says `text`. A normal run writes it now.
    pub fn write(&mut self, path: &str, text: &str) -> Result<bool, String> {
        let current = self.read(path);
        if current.as_deref() == Some(text) {
            return Ok(false);
        }
        if !self.dry_run {
            let full = self.root.join(path);
            AtomicFile::write(&full, text.as_bytes())
                .map_err(|err| format!("cannot write {}: {err}", full.display()))?;
        }
        let before = match self.changes.remove(path) {
            Some(change) => change.before,
            None => current,
        };
        if before.as_deref() != Some(text) {
            self.changes.insert(
                path.to_string(),
                Change {
                    before,
                    after: text.to_string(),
                },
            );
        }
        Ok(true)
    }

    /// Leaves the file as it was before the run.
    pub fn forget(&mut self, path: &str) {
        self.changes.remove(path);
    }

    /// The file says `text` on disk now: only what differs from it is still a change.
    pub fn rebase(&mut self, path: &str, text: &str) {
        if let Some(mut change) = self.changes.remove(path)
            && change.after != text
        {
            change.before = Some(text.to_string());
            self.changes.insert(path.to_string(), change);
        }
    }

    /// Takes out the changes of files that are not as they were before the run.
    pub fn drop_stale(&mut self) -> Vec<String> {
        let root = &self.root;
        self.changes
            .extract_if(.., |path, change| {
                std::fs::read_to_string(root.join(path)).ok() != change.before
            })
            .map(|(path, _)| path)
            .collect()
    }

    /// Records a file another step already wrote (or, in a dry run, would write).
    pub fn record(&mut self, path: &str, before: Option<String>, after: &str) {
        let before = self.changes.remove(path).map_or(before, |c| c.before);
        if before.as_deref() != Some(after) {
            self.changes.insert(
                path.to_string(),
                Change {
                    before,
                    after: after.to_string(),
                },
            );
        }
    }

    /// Checks every target before it writes the first file. A change leaves the draft when its
    /// file is written, so after an error the rest can be tried again.
    pub fn apply_preview(&mut self) -> Result<usize, String> {
        for (path, change) in &self.changes {
            let mut full = self.root.clone();
            for part in Path::new(path).components() {
                if !matches!(part, std::path::Component::Normal(_)) {
                    return Err(format!("unsafe path {path}"));
                }
                full.push(part);
                if full.is_symlink() {
                    return Err(format!("refusing symlink {path}"));
                }
            }
            let current = match std::fs::read_to_string(&full) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("{path}: {e}")),
            };
            if current != change.before {
                return Err(format!(
                    "{path} changed since preview. Restore it, or drop the changes and run /init again."
                ));
            }
        }
        let mut count = 0;
        while let Some(entry) = self.changes.first_entry() {
            let path = entry.key();
            AtomicFile::write(&self.root.join(path), entry.get().after.as_bytes())
                .map_err(|e| format!("Wrote {count} files before {path} failed: {e}"))?;
            entry.remove();
            count += 1;
        }
        Ok(count)
    }

    /// The changed files, sorted.
    pub fn changed(&self) -> Vec<&str> {
        self.changes.keys().map(String::as_str).collect()
    }

    /// A unified diff of every change (`/dev/null` for a new file).
    pub fn diff(&self) -> String {
        self.changes
            .iter()
            .map(|(path, change)| {
                FixHelpers::file_diff(path, change.before.as_deref(), &change.after)
            })
            .collect()
    }

    /// The changed `.connor.md` files that parse, for a check that reads them instead of
    /// the disk (a dry run).
    pub fn specs(&self) -> Vec<Spec> {
        self.changes
            .iter()
            .filter_map(|(path, change)| {
                let folder = Self::spec_folder(path)?;
                SpecParser::parse(&change.after, &folder).ok()
            })
            .collect()
    }

    /// The component folder of a `.connor.md` path.
    pub fn spec_folder(path: &str) -> Option<String> {
        if path == SPEC_FILE {
            return Some(".".to_string());
        }
        path.strip_suffix(&format!("/{SPEC_FILE}"))
            .map(str::to_string)
    }

    /// The `.connor.md` path of a component folder.
    pub fn spec_path(folder: &str) -> String {
        if folder == "." {
            SPEC_FILE.to_string()
        } else {
            format!("{folder}/{SPEC_FILE}")
        }
    }
}
