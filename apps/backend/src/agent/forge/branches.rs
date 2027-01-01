//! The pull requests of many branches at once: a few pages of the newest ones instead of a
//! call per branch.

use std::path::Path;

use serde::Deserialize;

use super::{ForgeError, Gh};

const PAGE: usize = 100;
/// The newest 1000 pull requests; an older one counts as not found, not as absent.
const MAX_PAGES: usize = 10;
const FIELDS: &str = "[.[]|{number,open:(.state==\"open\"),merged:(.merged_at!=null),branch:.head.ref,head:.head.sha,to_default:(.base.ref==.base.repo.default_branch)}]";

/// A pull request, as far as its branch's worktree needs it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BranchPr {
    pub number: u64,
    pub open: bool,
    pub merged: bool,
    pub branch: String,
    /// The newest commit of the pull request.
    pub head: String,
    /// It goes into the repo's default branch.
    pub to_default: bool,
}

impl BranchPr {
    /// The work of `branch` at commit `head` is in the default branch.
    pub fn merged_at(&self, branch: &str, head: &str) -> bool {
        self.merged && self.to_default && self.branch == branch && self.head == head
    }
}

/// The newest pull requests of a repo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchPrs {
    /// Newest first.
    pub prs: Vec<BranchPr>,
    /// No older one was left out.
    pub complete: bool,
}

impl BranchPrs {
    /// Reads pages until each of `wanted` (branch, commit) is merged, or none is left.
    pub fn read(gh: &Gh, dir: &Path, wanted: &[(&str, &str)]) -> Result<Self, ForgeError> {
        let mut found = Self::default();
        for page in 1..=MAX_PAGES {
            let merged = |(branch, head): &(&str, &str)| {
                found.prs.iter().any(|pr| pr.merged_at(branch, head))
            };
            if wanted.iter().all(merged) {
                return Ok(found);
            }
            let endpoint = format!(
                "repos/{{owner}}/{{repo}}/pulls?state=all&sort=created&direction=desc&per_page={PAGE}&page={page}"
            );
            let rows = gh.api(dir, &endpoint, &["--jq", FIELDS])?;
            let rows: Vec<BranchPr> =
                serde_json::from_value(rows).map_err(|err| ForgeError::Gh {
                    reason: format!("`gh api {endpoint}` gave other fields: {err}"),
                })?;
            let last = rows.len() < PAGE;
            found.prs.extend(rows);
            if last {
                found.complete = true;
                return Ok(found);
            }
        }
        Ok(found)
    }
}
