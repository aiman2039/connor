#!/usr/bin/env python3
"""Reconcile GitHub Project 18 with the repo's issues and PRs, using only the REST API
(core rate limit; no GraphQL). Idempotent: patches only what differs.

- Every issue and PR is on the board.
- Closed issues and merged/closed PRs -> Status done.
- Open items without a status -> todo; open plan parents -> in-progress.
- Plan / Task # from titles: "[Plan: X]", "[Plan: X] : [Task N: ...]", "[Plan: X] Task N: ...".
- Area / Priority from `area:*` / `priority:*` labels when the item has none.

Usage: board.py [--dry-run]
"""
import json
import re
import subprocess
import sys
import time

OWNER, NUMBER, REPO = "aiman2039", 18, "aiman2039/connor"
PROJECT = f"/users/{OWNER}/projectsV2/{NUMBER}"
DRY = "--dry-run" in sys.argv


def api(path, method="GET", body=None, paginate=False):
    cmd = ["gh", "api", "-X", method, path]
    if paginate:
        cmd.append("--paginate")
    if body is not None:
        cmd += ["--input", "-"]
    for attempt in range(4):
        out = subprocess.run(cmd, input=json.dumps(body) if body is not None else None,
                             capture_output=True, text=True)
        transient = any(t in out.stderr for t in ("timeout", "HTTP 502", "HTTP 503", "connection reset"))
        if out.returncode == 0 or not transient:
            break
        time.sleep(2 * (attempt + 1))
    if out.returncode != 0:
        raise SystemExit(f"gh api {method} {path} failed: {out.stderr.strip()}")
    text = out.stdout.strip()
    if not text:
        return None
    if paginate:  # --paginate concatenates JSON arrays
        return json.loads("[" + text.replace("][", ",").strip("[]") + "]") if text != "[]" else []
    return json.loads(text)


fields = {f["name"]: f for f in api(f"{PROJECT}/fields")}
F_STATUS, F_PLAN, F_TASK, F_AREA, F_PRIO = (fields[n]["id"] for n in ("Status", "Plan", "Task #", "Area", "Priority"))
status_opt = {o["name"]["raw"] if isinstance(o["name"], dict) else o["name"]: o["id"] for o in fields["Status"]["options"]}
def options(name):
    return {o["name"]["raw"] if isinstance(o["name"], dict) else o["name"]: o["id"] for o in fields[name]["options"]}


area_opt = options("Area")
prio_opt = options("Priority")

field_q = "&".join(f"fields[]={i}" for i in (F_STATUS, F_PLAN, F_TASK, F_AREA, F_PRIO))
items = api(f"{PROJECT}/items?per_page=100&{field_q}", paginate=True)
by_number = {}
for it in items:
    c = it.get("content") or {}
    if c.get("number") is not None:
        by_number[c["number"]] = it

issues = api(f"/repos/{REPO}/issues?state=all&per_page=100", paginate=True)


def current(item, fid):
    for f in item.get("fields", []):
        if f.get("id") == fid:
            v = f.get("value")
            if isinstance(v, dict):
                if "id" in v:
                    return v["id"]
                if "raw" in v:
                    return v["raw"]
            return v
    return None


def plan_task(title):
    m = re.match(r"\[Plan: ([^\]]+)\](?:\s*:\s*\[Task (\d+):|\s*Task (\d+):)?", title)
    if not m:
        return None, None
    task = m.group(2) or m.group(3)
    return m.group(1).strip(), int(task) if task else None


added = patched = 0
for issue in sorted(issues, key=lambda i: i["number"]):
    n = issue["number"]
    is_pr = "pull_request" in issue
    item = by_number.get(n)
    if item is None:
        print(f"add #{n}")
        if not DRY:
            # The Projects API wants the PR's own id, not the issue-side id from /issues.
            content_id = api(f"/repos/{REPO}/pulls/{n}")["id"] if is_pr else issue["id"]
            try:
                item = api(f"{PROJECT}/items", "POST",
                           {"type": "PullRequest" if is_pr else "Issue", "id": content_id})
            except SystemExit as err:
                # Project auto-add can win the race between our read and this add.
                if "already exists" not in str(err):
                    raise
                # The listing can lag behind the add; retry, then leave it to the next run.
                item = None
                for delay in (1, 2, 4):
                    time.sleep(delay)
                    fresh = api(f"{PROJECT}/items?per_page=100&{field_q}", paginate=True)
                    item = next((i for i in fresh if (i.get("content") or {}).get("number") == n), None)
                    if item:
                        break
                if item is None:
                    print(f"  #{n} was auto-added but is not listed yet; run again later")
                    continue
            item.setdefault("fields", [])
        else:
            item = {"id": None, "fields": []}
        added += 1

    plan, task = plan_task(issue["title"])
    want = {}
    if issue["state"] == "closed":
        want[F_STATUS] = status_opt["done"]
    elif current(item, F_STATUS) is None:
        want[F_STATUS] = status_opt["in-progress" if plan and task is None and not is_pr else "todo"]
    if plan and current(item, F_PLAN) != plan:
        want[F_PLAN] = plan
    if task is not None and current(item, F_TASK) != task:
        want[F_TASK] = task
    labels = [l["name"] for l in issue.get("labels", [])]
    for fid, prefix, opts in ((F_AREA, "area:", area_opt), (F_PRIO, "priority:", prio_opt)):
        if current(item, fid) is None:
            value = next((l[len(prefix):] for l in labels if l.startswith(prefix)), None)
            if value in opts:
                want[fid] = opts[value]
    want = {k: v for k, v in want.items() if current(item, k) != v}
    if want:
        print(f"patch #{n}: {sorted(fields_name for fields_name, f in fields.items() if f['id'] in want)}")
        if not DRY and item["id"] is not None:
            api(f"{PROJECT}/items/{item['id']}", "PATCH",
                {"fields": [{"id": k, "value": v} for k, v in want.items()]})
        patched += 1

print(f"{'would add' if DRY else 'added'} {added}, {'would patch' if DRY else 'patched'} {patched}, items on board: {len(by_number) + (0 if DRY else added)}")
