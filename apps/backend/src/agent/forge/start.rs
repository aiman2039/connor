//! A new thread from a GitHub issue or pull request: the issue text is the goal and the
//! first message; a pull request's worktree starts from its head commit. The branch gets
//! a name from the title (`connor/<number>-<slug>`) instead of `connor/<id>`.

use std::path::Path;

use serde_json::Value;

use super::{ForgeError, ForgeLink, Gh, ThreadForge, slug};
use crate::agent::worktree::{NewWorktree, ThreadWorktree, WorktreeHelpers};
use crate::scope::GitHelpers;

/// The issue text in the first message is cut after this many bytes.
const MAX_BODY_BYTES: usize = 16 * 1024;
/// The repo of the checkout, filled in by `gh api`.
const HERE: &str = "{owner}/{repo}";

/// An issue or pull request as the user names it: `123`, `#123`, `owner/repo#123`, or a
/// `https://github.com/owner/repo/issues/123` or `…/pull/123` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeRef {
    pub repo: String,
    pub number: u64,
}

impl ForgeRef {
    pub fn parse(text: &str) -> Result<Self, ForgeError> {
        let text = text.trim().trim_end_matches('/');
        let invalid = || ForgeError::Invalid {
            reason: format!(
                "`{text}` is not an issue or pull request; use 123, #123, owner/repo#123 or a GitHub URL"
            ),
        };
        let number = |s: &str| s.parse::<u64>().ok().filter(|n| *n > 0);
        if let Some(rest) = text
            .strip_prefix("https://github.com/")
            .or_else(|| text.strip_prefix("http://github.com/"))
        {
            let parts: Vec<&str> = rest.split(['/', '#', '?']).collect();
            return match parts.as_slice() {
                [owner, repo, "issues" | "pull", n, ..] => Ok(Self {
                    repo: format!("{owner}/{repo}"),
                    number: number(n).ok_or_else(invalid)?,
                }),
                _ => Err(invalid()),
            };
        }
        if let Some((repo, n)) = text.split_once('#') {
            let repo = if repo.is_empty() { HERE } else { repo };
            if repo != HERE && repo.split('/').filter(|p| !p.is_empty()).count() != 2 {
                return Err(invalid());
            }
            return Ok(Self {
                repo: repo.to_string(),
                number: number(n).ok_or_else(invalid)?,
            });
        }
        Ok(Self {
            repo: HERE.to_string(),
            number: number(text).ok_or_else(invalid)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeKind {
    Issue,
    PullRequest,
}

/// An issue or pull request read from GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeItem {
    pub kind: ForgeKind,
    pub link: ForgeLink,
    pub body: String,
    /// Pull request only: its head commit.
    pub head_sha: Option<String>,
}

pub struct ForgeStart;

impl ForgeStart {
    /// Reads the issue or pull request `reference` with `gh` (run in `root`).
    pub fn resolve(gh: &Gh, root: &Path, reference: &str) -> Result<ForgeItem, ForgeError> {
        let ForgeRef { repo, number } = ForgeRef::parse(reference)?;
        let issue = gh.api(root, &format!("repos/{repo}/issues/{number}"), &[])?;
        let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
        let mut link = ForgeLink {
            repo: repo.clone(),
            number,
            title: text(&issue, "title"),
            url: text(&issue, "html_url"),
            head_ref: None,
        };
        let body = text(&issue, "body");
        if issue.get("pull_request").is_none_or(Value::is_null) {
            return Ok(ForgeItem {
                kind: ForgeKind::Issue,
                link,
                body,
                head_sha: None,
            });
        }
        let pull = gh.api(root, &format!("repos/{repo}/pulls/{number}"), &[])?;
        link.head_ref = pull["head"]["ref"].as_str().map(str::to_string);
        Ok(ForgeItem {
            kind: ForgeKind::PullRequest,
            link,
            body,
            head_sha: pull["head"]["sha"].as_str().map(str::to_string),
        })
    }

    /// `#123 Title`.
    pub fn goal(item: &ForgeItem) -> String {
        format!("#{} {}", item.link.number, item.link.title)
    }

    /// The first message: what to do, the title, the URL and the text.
    pub fn first_message(item: &ForgeItem) -> String {
        let what = match item.kind {
            ForgeKind::Issue => "Work on this GitHub issue",
            ForgeKind::PullRequest => {
                "Continue this GitHub pull request (the worktree is at its head commit)"
            }
        };
        let mut body = item.body.trim().to_string();
        if body.len() > MAX_BODY_BYTES {
            let mut cut = MAX_BODY_BYTES;
            while !body.is_char_boundary(cut) {
                cut -= 1;
            }
            body.truncate(cut);
            body.push_str("\n[cut]");
        }
        format!(
            "{what}: #{} {}\n{}\n\n{}",
            item.link.number, item.link.title, item.link.url, body
        )
    }

    /// The new thread's worktree: from HEAD for an issue, from the head commit for a pull
    /// request (fetched first), on branch `connor/<number>-<slug>` (`-<id>` added when the
    /// name is taken). `None` when the repo cannot have worktrees.
    pub fn worktree(
        root: &Path,
        thread_id: &str,
        item: &ForgeItem,
    ) -> Result<Option<ThreadWorktree>, ForgeError> {
        if item.head_sha.is_some() {
            Self::fetch_pull(root, &item.link)?;
        }
        let name = match slug(&item.link.title) {
            s if s.is_empty() => format!("connor/{}", item.link.number),
            s => format!("connor/{}-{s}", item.link.number),
        };
        let branch = if Self::branch_exists(root, &name) {
            format!("{name}-{}", &thread_id[..thread_id.len().min(6)])
        } else {
            name
        };
        WorktreeHelpers::create_named(
            NewWorktree {
                root,
                thread_id,
                from: item.head_sha.as_deref(),
            },
            &branch,
        )
        .map_err(|err| ForgeError::Git {
            reason: err.to_string(),
        })
    }

    /// Saves the link of the new thread `thread_id`.
    pub fn save(root: &Path, thread_id: &str, item: &ForgeItem) -> Result<(), ForgeError> {
        let forge = match item.kind {
            ForgeKind::Issue => ThreadForge {
                issue: Some(item.link.clone()),
                pr: None,
            },
            ForgeKind::PullRequest => ThreadForge {
                issue: None,
                pr: Some(item.link.clone()),
            },
        };
        forge.save(root, thread_id)
    }

    /// `git fetch <remote> refs/pull/<n>/head`; the remote is `origin` for this repo.
    fn fetch_pull(root: &Path, link: &ForgeLink) -> Result<(), ForgeError> {
        let remote = if link.repo == HERE {
            "origin".to_string()
        } else {
            format!("https://github.com/{}.git", link.repo)
        };
        let reference = format!("refs/pull/{}/head", link.number);
        let out = GitHelpers::command(root)
            .args(["fetch", "-q", &remote, &reference])
            .output()
            .map_err(|err| ForgeError::Git {
                reason: err.to_string(),
            })?;
        if !out.status.success() {
            return Err(ForgeError::Git {
                reason: format!(
                    "cannot fetch pull request #{}: {}",
                    link.number,
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            });
        }
        Ok(())
    }

    fn branch_exists(root: &Path, name: &str) -> bool {
        GitHelpers::command(root)
            .args(["rev-parse", "-q", "--verify", &format!("refs/heads/{name}")])
            .output()
            .is_ok_and(|out| out.status.success())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::gh::tests::fake_gh;
    use super::*;
    use crate::agent::worktree::tests::git_repo;

    #[test]
    fn references_parse() {
        let here = |n| ForgeRef {
            repo: HERE.to_string(),
            number: n,
        };
        assert_eq!(ForgeRef::parse("123").unwrap(), here(123));
        assert_eq!(ForgeRef::parse(" #7 ").unwrap(), here(7));
        let other = ForgeRef {
            repo: "o/r".to_string(),
            number: 9,
        };
        assert_eq!(ForgeRef::parse("o/r#9").unwrap(), other);
        assert_eq!(
            ForgeRef::parse("https://github.com/o/r/pull/9/files").unwrap(),
            other
        );
        assert_eq!(
            ForgeRef::parse("https://github.com/o/r/issues/9").unwrap(),
            other
        );
        for bad in [
            "",
            "abc",
            "#0",
            "x#3",
            "https://github.com/o/r",
            "https://example.com/o/r/issues/1",
        ] {
            assert!(ForgeRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_issue_starts_a_thread_on_a_named_branch() {
        let root = git_repo("forge-issue");
        let gh = fake_gh(
            &root,
            r#"'repos/{owner}/{repo}/issues/12') echo '{"number": 12, "title": "Login fails on Safari", "html_url": "https://github.com/o/r/issues/12", "body": "Steps: open login.", "pull_request": null}';;"#,
        );
        let item = ForgeStart::resolve(&gh, &root, "#12").unwrap();
        assert_eq!(item.kind, ForgeKind::Issue);
        assert_eq!(ForgeStart::goal(&item), "#12 Login fails on Safari");
        let message = ForgeStart::first_message(&item);
        assert!(
            message.contains("https://github.com/o/r/issues/12")
                && message.contains("Steps: open login.")
        );
        let worktree = ForgeStart::worktree(&root, "abcdef123456", &item)
            .unwrap()
            .unwrap();
        assert_eq!(worktree.branch, "connor/12-login-fails-on-safari");
        assert_eq!(worktree.path, ".connor-state/worktrees/abcdef123456");
        let again = ForgeStart::worktree(&root, "bbbbbb123456", &item)
            .unwrap()
            .unwrap();
        assert_eq!(again.branch, "connor/12-login-fails-on-safari-bbbbbb");
        ForgeStart::save(&root, "abcdef123456", &item).unwrap();
        assert_eq!(
            ThreadForge::load(&root, "abcdef123456")
                .issue
                .unwrap()
                .number,
            12
        );
    }

    #[test]
    fn a_pull_request_reads_its_head() {
        let root = git_repo("forge-pr");
        let gh = fake_gh(
            &root,
            r#"repos/o/r/issues/5) echo '{"title": "Add cache", "html_url": "https://github.com/o/r/pull/5", "body": "", "pull_request": {"url": "x"}}';;
repos/o/r/pulls/5) echo '{"head": {"ref": "feature/cache", "sha": "abc123"}}';;"#,
        );
        let item = ForgeStart::resolve(&gh, &root, "https://github.com/o/r/pull/5").unwrap();
        assert_eq!(item.kind, ForgeKind::PullRequest);
        assert_eq!(item.link.head_ref.as_deref(), Some("feature/cache"));
        assert_eq!(item.head_sha.as_deref(), Some("abc123"));
        ForgeStart::save(&root, "t", &item).unwrap();
        assert_eq!(ThreadForge::load(&root, "t").pr.unwrap().number, 5);
    }
}
