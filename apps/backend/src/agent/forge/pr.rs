//! A thread's pull request: draft its text, push the branch and open it (after the user
//! confirms the draft), and read its checks and review comments for the checks panel.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ForgeError, ForgeLink, Gh, ThreadForge, slug};
use crate::agent::worktree::{ThreadWorktree, WorktreeHelpers};
use crate::scope::{GitHelpers, RepoTrust};

const HERE: &str = "{owner}/{repo}";
/// The end of a failed job's log kept in a fix prompt.
const LOG_TAIL_BYTES: usize = 6 * 1024;
/// Changed files listed in a drafted body.
const MAX_FILES: usize = 50;

/// A drafted pull request; the user edits it and confirms before anything is pushed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PrDraft {
    pub title: String,
    pub body: String,
    /// The branch on GitHub to push to.
    pub branch: String,
    /// The branch the pull request goes into.
    pub base: String,
    /// Files with uncommitted changes in the worktree; creating needs `commit`.
    pub uncommitted: usize,
    /// Commits on the thread's branch since it started.
    pub commits: Vec<String>,
    pub files: Vec<String>,
    /// The thread has a pull request already: confirming only pushes to it.
    pub existing: Option<ForgeLink>,
}

/// `POST /api/agent/threads/{id}/pr`: the confirmed draft.
#[derive(Clone, Debug, Deserialize)]
pub struct CreatePr {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub branch: String,
    pub base: String,
    /// Commit the uncommitted changes first, with the title as the message.
    #[serde(default)]
    pub commit: bool,
}

/// One check run of the pull request's head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PrCheck {
    pub id: u64,
    pub name: String,
    /// `queued`, `in_progress` or `completed`.
    pub status: String,
    /// When completed: `success`, `failure`, `neutral`, `cancelled`, `skipped`,
    /// `timed_out` or `action_required`.
    pub conclusion: Option<String>,
    pub url: Option<String>,
    /// Completed with `failure`, `timed_out`, `cancelled` or `action_required`.
    pub failed: bool,
}

/// A review comment thread whose last word is not the author's: it waits for an answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PrComment {
    pub id: u64,
    pub author: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    /// The first comment of the thread.
    pub body: String,
    /// Later comments in the thread.
    pub replies: usize,
    pub url: String,
}

/// The checks panel of a thread with a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PrPanel {
    pub pr: ForgeLink,
    /// `open`, `closed` or `merged`.
    pub state: String,
    pub draft: bool,
    pub checks: Vec<PrCheck>,
    pub comments: Vec<PrComment>,
    /// What stops a merge: failed checks, comments waiting for an answer, open todos,
    /// merge conflicts.
    pub blockers: Vec<String>,
}

pub struct PrHelpers;

impl PrHelpers {
    /// Drafts the pull request of the thread `thread_id` (goal `goal`, worktree
    /// `worktree`): title, body, branch and base. Nothing is pushed.
    pub fn draft(
        gh: &Gh,
        root: &Path,
        thread_id: &str,
        goal: &str,
        worktree: &ThreadWorktree,
    ) -> Result<PrDraft, ForgeError> {
        let forge = ThreadForge::load(root, thread_id);
        let dir = Self::folder(root, worktree)?;
        let title = match &forge.issue {
            Some(issue) => issue.title.clone(),
            None => Self::first_line(goal, thread_id),
        };
        let commits = Self::commits(&dir, &worktree.base)?;
        let diff = WorktreeHelpers::diff(root, worktree).map_err(|err| ForgeError::Git {
            reason: err.to_string(),
        })?;
        let branch = match (&forge.pr, slug(&title)) {
            (Some(pr), _) => pr
                .head_ref
                .clone()
                .unwrap_or_else(|| worktree.branch.clone()),
            (None, s) if worktree.branch == format!("connor/{thread_id}") && !s.is_empty() => {
                format!("connor/{s}")
            }
            (None, _) => worktree.branch.clone(),
        };
        let repo = gh.api(root, &format!("repos/{HERE}"), &[]).ok();
        let base = repo
            .as_ref()
            .and_then(|r| r["default_branch"].as_str())
            .unwrap_or("main")
            .to_string();
        Ok(PrDraft {
            body: Self::body(goal, &title, &forge, &commits, &diff.files, thread_id),
            title,
            branch,
            base,
            uncommitted: diff.uncommitted,
            commits,
            files: diff.files,
            existing: forge.pr,
        })
    }

    /// Commits (when asked), pushes the branch and opens the pull request, or only pushes
    /// when the thread has one. Refused in an untrusted repo: a push runs the repo's hooks.
    pub fn create(
        gh: &Gh,
        root: &Path,
        thread_id: &str,
        worktree: &ThreadWorktree,
        input: &CreatePr,
    ) -> Result<ThreadForge, ForgeError> {
        if !RepoTrust::is_trusted(root) {
            return Err(ForgeError::Invalid {
                reason: format!("not pushed: {}", RepoTrust::refusal(root)),
            });
        }
        let title = input.title.trim();
        if title.is_empty() {
            return Err(Self::invalid("the title is empty"));
        }
        let dir = Self::folder(root, worktree)?;
        Self::git(&dir, &["check-ref-format", "--branch", &input.branch])
            .map_err(|_| Self::invalid(&format!("`{}` is not a branch name", input.branch)))?;
        let uncommitted =
            WorktreeHelpers::uncommitted(root, worktree).map_err(|err| ForgeError::Git {
                reason: err.to_string(),
            })?;
        if uncommitted > 0 && !input.commit {
            return Err(Self::invalid(&format!(
                "{uncommitted} file(s) have uncommitted changes: commit them first, or ask Connor to commit them"
            )));
        }
        if uncommitted > 0 {
            Self::git(&dir, &["add", "-A"])?;
            Self::git(&dir, &["commit", "-q", "-m", title])?;
        }
        if Self::commits(&dir, &worktree.base)?.is_empty() {
            return Err(Self::invalid(
                "the branch has no commits since the thread started",
            ));
        }
        let mut forge = ThreadForge::load(root, thread_id);
        let remote = match &forge.pr {
            Some(pr) if pr.repo != HERE => format!("https://github.com/{}.git", pr.repo),
            _ => "origin".to_string(),
        };
        let target = format!("HEAD:refs/heads/{}", input.branch);
        Self::git(&dir, &["push", "-q", &remote, &target])?;
        if forge.pr.is_some() {
            return Ok(forge);
        }
        let created = gh.api(
            root,
            &format!("repos/{HERE}/pulls"),
            &[
                "-X",
                "POST",
                "-f",
                &format!("title={title}"),
                "-f",
                &format!("body={}", input.body),
                "-f",
                &format!("head={}", input.branch),
                "-f",
                &format!("base={}", input.base),
            ],
        )?;
        forge.pr = Some(ForgeLink {
            repo: HERE.to_string(),
            number: created["number"].as_u64().unwrap_or_default(),
            title: title.to_string(),
            url: created["html_url"].as_str().unwrap_or_default().to_string(),
            head_ref: Some(input.branch.clone()),
        });
        forge.save(root, thread_id)?;
        Ok(forge)
    }

    /// The checks panel: CI of the head commit, review comments that wait for an answer,
    /// and blockers (`open_todos` from the thread).
    pub fn panel(
        gh: &Gh,
        root: &Path,
        thread_id: &str,
        open_todos: usize,
    ) -> Result<PrPanel, ForgeError> {
        let pr = Self::linked(root, thread_id)?;
        let (repo, number) = (&pr.repo, pr.number);
        let pull = gh.api(root, &format!("repos/{repo}/pulls/{number}"), &[])?;
        let sha = pull["head"]["sha"].as_str().unwrap_or_default();
        let runs = gh.api(
            root,
            &format!("repos/{repo}/commits/{sha}/check-runs?per_page=100"),
            &[],
        )?;
        let checks: Vec<PrCheck> = runs["check_runs"]
            .as_array()
            .map(|runs| runs.iter().map(Self::check).collect())
            .unwrap_or_default();
        let author = pull["user"]["login"].as_str().unwrap_or_default();
        let raw = gh.api(
            root,
            &format!("repos/{repo}/pulls/{number}/comments?per_page=100"),
            &[],
        )?;
        let comments = Self::waiting(
            raw.as_array().map(Vec::as_slice).unwrap_or_default(),
            author,
        );
        let state = if pull["merged"].as_bool().unwrap_or(false) {
            "merged"
        } else {
            pull["state"].as_str().unwrap_or("open")
        };
        let mut blockers: Vec<String> = checks
            .iter()
            .filter(|c| c.failed)
            .map(|c| format!("check `{}` failed", c.name))
            .collect();
        if !comments.is_empty() {
            blockers.push(format!(
                "{} review comment(s) wait for an answer",
                comments.len()
            ));
        }
        if open_todos > 0 {
            blockers.push(format!("{open_todos} open todo(s) in the thread"));
        }
        if pull["mergeable_state"].as_str() == Some("dirty") {
            blockers.push("merge conflicts with the base branch".to_string());
        }
        Ok(PrPanel {
            draft: pull["draft"].as_bool().unwrap_or(false),
            state: state.to_string(),
            pr,
            checks,
            comments,
            blockers,
        })
    }

    /// A prompt that asks the agent to fix the failed check `check_id`, with the end of
    /// its log (GitHub Actions) or its summary (other apps).
    pub fn fix_prompt(
        gh: &Gh,
        root: &Path,
        thread_id: &str,
        check_id: u64,
    ) -> Result<String, ForgeError> {
        let pr = Self::linked(root, thread_id)?;
        let run = gh.api(
            root,
            &format!("repos/{}/check-runs/{check_id}", pr.repo),
            &[],
        )?;
        let name = run["name"].as_str().unwrap_or("check");
        let actions = run["app"]["slug"].as_str() == Some("github-actions");
        let log = actions
            .then(|| {
                gh.api_text(
                    root,
                    &format!("repos/{}/actions/jobs/{check_id}/logs", pr.repo),
                    &[],
                )
                .ok()
            })
            .flatten();
        let text = log.unwrap_or_else(|| {
            let output = &run["output"];
            [&output["title"], &output["summary"], &output["text"]]
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
        Ok(format!(
            "The check `{name}` failed on pull request #{}. Find the cause and fix it.\n\nLog (end):\n```\n{}\n```",
            pr.number,
            Self::tail(text.trim())
        ))
    }

    fn linked(root: &Path, thread_id: &str) -> Result<ForgeLink, ForgeError> {
        ThreadForge::load(root, thread_id)
            .pr
            .ok_or_else(|| Self::invalid("this thread has no pull request; create one first"))
    }

    fn check(run: &Value) -> PrCheck {
        let conclusion = run["conclusion"].as_str().map(str::to_string);
        let failed = matches!(
            conclusion.as_deref(),
            Some("failure" | "timed_out" | "cancelled" | "action_required")
        );
        PrCheck {
            id: run["id"].as_u64().unwrap_or_default(),
            name: run["name"].as_str().unwrap_or_default().to_string(),
            status: run["status"].as_str().unwrap_or_default().to_string(),
            conclusion,
            url: run["html_url"].as_str().map(str::to_string),
            failed,
        }
    }

    /// Review comment threads (grouped by their first comment) whose last comment is not
    /// by the pull request's `author`. REST has no "resolved" flag; an answer counts.
    fn waiting(comments: &[Value], author: &str) -> Vec<PrComment> {
        let mut threads: Vec<(&Value, Vec<&Value>)> = Vec::new();
        for comment in comments {
            match comment["in_reply_to_id"].as_u64() {
                Some(root) => {
                    if let Some((_, replies)) = threads
                        .iter_mut()
                        .find(|(first, _)| first["id"].as_u64() == Some(root))
                    {
                        replies.push(comment);
                    }
                }
                None => threads.push((comment, Vec::new())),
            }
        }
        threads
            .into_iter()
            .filter(|(first, replies)| {
                let last = replies.last().unwrap_or(first);
                last["user"]["login"].as_str() != Some(author)
            })
            .map(|(first, replies)| PrComment {
                id: first["id"].as_u64().unwrap_or_default(),
                author: first["user"]["login"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                path: first["path"].as_str().map(str::to_string),
                line: first["line"]
                    .as_u64()
                    .or_else(|| first["original_line"].as_u64()),
                body: first["body"].as_str().unwrap_or_default().to_string(),
                replies: replies.len(),
                url: first["html_url"].as_str().unwrap_or_default().to_string(),
            })
            .collect()
    }

    fn body(
        goal: &str,
        title: &str,
        forge: &ThreadForge,
        commits: &[String],
        files: &[String],
        thread_id: &str,
    ) -> String {
        let mut body = String::new();
        let goal = goal.trim();
        // `#123 <title>` (an issue thread's goal) says nothing the title does not.
        if !goal.is_empty() && !goal.contains(title) {
            body.push_str(goal);
            body.push_str("\n\n");
        }
        if let Some(issue) = &forge.issue {
            let reference = if issue.repo == HERE {
                format!("#{}", issue.number)
            } else {
                format!("{}#{}", issue.repo, issue.number)
            };
            body.push_str(&format!("Closes {reference}\n\n"));
        }
        if !commits.is_empty() {
            body.push_str("## Commits\n\n");
            for commit in commits {
                body.push_str(&format!("- {commit}\n"));
            }
            body.push('\n');
        }
        if !files.is_empty() {
            body.push_str("## Files\n\n");
            for file in files.iter().take(MAX_FILES) {
                body.push_str(&format!("- `{file}`\n"));
            }
            if files.len() > MAX_FILES {
                body.push_str(&format!("- … and {} more\n", files.len() - MAX_FILES));
            }
            body.push('\n');
        }
        body.push_str(&format!("Drafted by Connor from thread `{thread_id}`."));
        body
    }

    fn first_line(goal: &str, thread_id: &str) -> String {
        let line = goal.lines().map(str::trim).find(|l| !l.is_empty());
        let Some(line) = line else {
            return format!("Changes from Connor thread {thread_id}");
        };
        let mut title: String = line.chars().take(72).collect();
        if line.chars().count() > 72 {
            title.push('…');
        }
        title
    }

    /// Subjects of the commits on the branch since `base`, oldest first.
    fn commits(dir: &Path, base: &str) -> Result<Vec<String>, ForgeError> {
        let range = format!("{base}..HEAD");
        let text = Self::git(dir, &["log", "--reverse", "--format=%s", &range])?;
        Ok(text.lines().map(str::to_string).collect())
    }

    fn folder(root: &Path, worktree: &ThreadWorktree) -> Result<std::path::PathBuf, ForgeError> {
        let dir = root.join(&worktree.path);
        if dir.is_dir() {
            Ok(dir)
        } else {
            Err(Self::invalid(
                "the worktree folder was removed; the next message restores it",
            ))
        }
    }

    fn git(dir: &Path, args: &[&str]) -> Result<String, ForgeError> {
        let out = GitHelpers::command(dir)
            .args(args)
            .output()
            .map_err(|err| ForgeError::Git {
                reason: err.to_string(),
            })?;
        if !out.status.success() {
            return Err(ForgeError::Git {
                reason: format!(
                    "`git {}` failed: {}",
                    args.first().copied().unwrap_or_default(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn tail(text: &str) -> &str {
        if text.len() <= LOG_TAIL_BYTES {
            return text;
        }
        let mut start = text.len() - LOG_TAIL_BYTES;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        &text[start..]
    }

    fn invalid(reason: &str) -> ForgeError {
        ForgeError::Invalid {
            reason: reason.to_string(),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::gh::tests::fake_gh;
    use super::*;
    use crate::agent::worktree::NewWorktree;
    use crate::agent::worktree::tests::{git, git_repo};

    fn link(number: u64) -> ForgeLink {
        ForgeLink {
            repo: HERE.to_string(),
            number,
            title: "Login fails".to_string(),
            url: format!("https://github.com/o/r/issues/{number}"),
            head_ref: None,
        }
    }

    /// A repo with a bare `origin`, and a thread worktree with one commit and one
    /// uncommitted file.
    fn thread(
        name: &str,
    ) -> (
        crate::scope::TestRepo,
        crate::scope::TestRepo,
        ThreadWorktree,
    ) {
        let root = git_repo(name);
        let origin = crate::scope::TestRepo::new(&format!("{name}-origin"));
        git(&origin, &["init", "-q", "--bare"]);
        git(
            &root,
            &["remote", "add", "origin", &origin.display().to_string()],
        );
        let worktree = WorktreeHelpers::create(NewWorktree {
            root: &root,
            thread_id: "t1",
            from: None,
        })
        .unwrap()
        .unwrap();
        let dir = root.join(&worktree.path);
        std::fs::write(dir.join("fix.txt"), "fixed\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "Fix the login"]);
        std::fs::write(dir.join("more.txt"), "more\n").unwrap();
        (root, origin, worktree)
    }

    const PULLS: &str = r#"'repos/{owner}/{repo}') echo '{"default_branch": "trunk"}';;
'repos/{owner}/{repo}/pulls') echo '{"number": 41, "html_url": "https://github.com/o/r/pull/41"}';;"#;

    #[test]
    fn draft_then_create_pushes_and_opens_the_pull_request() {
        let (root, origin, worktree) = thread("forge-create");
        ThreadForge {
            issue: Some(link(12)),
            pr: None,
        }
        .save(&root, "t1")
        .unwrap();
        let gh = fake_gh(&root, PULLS);
        let draft = PrHelpers::draft(&gh, &root, "t1", "#12 Login fails", &worktree).unwrap();
        assert_eq!(draft.title, "Login fails");
        assert_eq!(draft.base, "trunk");
        assert_eq!(
            draft.branch, "connor/login-fails",
            "a hash branch gets a slug"
        );
        assert_eq!(draft.uncommitted, 1);
        assert_eq!(draft.commits, ["Fix the login"]);
        assert!(draft.body.contains("Closes #12"), "{}", draft.body);
        assert!(draft.body.contains("- `fix.txt`"), "{}", draft.body);
        let log = std::fs::read_to_string(root.join("gh.log")).unwrap_or_default();
        assert!(!log.contains("pulls"), "a draft never creates: {log}");

        let mut input = CreatePr {
            title: draft.title.clone(),
            body: draft.body.clone(),
            branch: draft.branch.clone(),
            base: draft.base.clone(),
            commit: false,
        };
        let err = PrHelpers::create(&gh, &root, "t1", &worktree, &input).unwrap_err();
        assert!(err.to_string().contains("uncommitted"), "{err}");
        input.commit = true;
        let forge = PrHelpers::create(&gh, &root, "t1", &worktree, &input).unwrap();
        assert_eq!(forge.pr.as_ref().unwrap().number, 41);
        assert_eq!(ThreadForge::load(&root, "t1"), forge);
        let pushed = git(&origin, &["log", "--format=%s", "connor/login-fails"]);
        assert!(pushed.starts_with("Login fails\nFix the login"), "{pushed}");
        let log = std::fs::read_to_string(root.join("gh.log")).unwrap();
        assert!(
            log.contains("-X POST")
                && log.contains("head=connor/login-fails")
                && log.contains("base=trunk"),
            "{log}"
        );
        assert!(!log.contains("graphql"), "REST only");

        // With a pull request, confirming again only pushes.
        std::fs::write(root.join(&worktree.path).join("again.txt"), "x\n").unwrap();
        PrHelpers::create(&gh, &root, "t1", &worktree, &input).unwrap();
        let log = std::fs::read_to_string(root.join("gh.log")).unwrap();
        assert_eq!(log.matches("-X POST").count(), 1, "{log}");
    }

    #[test]
    fn the_panel_shows_failed_checks_waiting_comments_and_blockers() {
        let root = git_repo("forge-panel");
        ThreadForge {
            issue: None,
            pr: Some(link(41)),
        }
        .save(&root, "t1")
        .unwrap();
        let gh = fake_gh(
            &root,
            r#"'repos/{owner}/{repo}/pulls/41') echo '{"state": "open", "draft": false, "mergeable_state": "dirty", "head": {"sha": "abc"}, "user": {"login": "me"}}';;
'repos/{owner}/{repo}/commits/abc/check-runs?per_page=100') echo '{"check_runs": [{"id": 7, "name": "test", "status": "completed", "conclusion": "failure", "html_url": "h7"}, {"id": 8, "name": "lint", "status": "completed", "conclusion": "success"}]}';;
'repos/{owner}/{repo}/pulls/41/comments?per_page=100') echo '[{"id": 1, "user": {"login": "rev"}, "path": "a.rs", "line": 3, "body": "Why?", "html_url": "c1"}, {"id": 2, "in_reply_to_id": 1, "user": {"login": "me"}, "body": "Because."}, {"id": 3, "user": {"login": "rev"}, "path": "b.rs", "line": 9, "body": "Rename this.", "html_url": "c3"}]';;
'repos/{owner}/{repo}/check-runs/7') echo '{"name": "test", "app": {"slug": "github-actions"}}';;
'repos/{owner}/{repo}/actions/jobs/7/logs') printf 'setup\nerror: assertion failed in login_test\n';;"#,
        );
        let panel = PrHelpers::panel(&gh, &root, "t1", 2).unwrap();
        assert_eq!(panel.state, "open");
        assert_eq!(panel.checks.len(), 2);
        assert!(panel.checks[0].failed && !panel.checks[1].failed);
        assert_eq!(panel.comments.len(), 1, "an answered thread does not wait");
        assert_eq!(panel.comments[0].body, "Rename this.");
        assert_eq!(
            panel.blockers,
            [
                "check `test` failed",
                "1 review comment(s) wait for an answer",
                "2 open todo(s) in the thread",
                "merge conflicts with the base branch",
            ]
        );
        let prompt = PrHelpers::fix_prompt(&gh, &root, "t1", 7).unwrap();
        assert!(
            prompt.contains("`test` failed on pull request #41"),
            "{prompt}"
        );
        assert!(
            prompt.contains("assertion failed in login_test"),
            "{prompt}"
        );
    }

    #[test]
    fn no_pull_request_no_panel() {
        let root = git_repo("forge-none");
        let gh = fake_gh(&root, "");
        let err = PrHelpers::panel(&gh, &root, "t1", 0).unwrap_err();
        assert!(err.to_string().contains("no pull request"), "{err}");
    }
}
