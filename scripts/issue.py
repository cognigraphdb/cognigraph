#!/usr/bin/env python3
"""Allocate and check CogniGraph issue records.

Tickets are internal records. They live in the private records repository,
checked out at `docs/private/` and ignored by the public one, with its own
history. Without that checkout (a public clone, CI) `check` has nothing to
verify and says so; `new` and `next` refuse.

Issue identities are stable. The only sanctioned way to create one is

    python3 scripts/issue.py new "Title" --priority P2 --area "Server / jobs"

which allocates the next unused CG-N from every source that can hold one
(working tree, index, the history of every local and remote-tracking branch,
and the registry's "Next available identifier"), creates the file with O_EXCL
so an existing file is never overwritten, appends the registry row and bumps
the counter in one step.

The registry lists the tickets still in flight (Open, In progress, Blocked).
A Resolved or Closed ticket keeps its record in its own file and leaves the
table: resolving one means setting its status and deleting its row.

An identifier that only an unmerged branch holds is reserved here first:
`new` copies that ticket's original record and row into this branch, so the
registry stays contiguous and the two branches agree when they meet. When the
integration branch (develop or main) holds identifiers this checkout lacks,
the checkout is behind and `new` refuses until it is brought up to date
(CG-152).

    python3 scripts/issue.py next      # print the next identifier only
    python3 scripts/issue.py check     # registry/file consistency; used by CI

`check` fails when an issue file's title differs from the committed one
(an identity was reused), when any branch holds the same identifier under
another title, when a file and its registry row disagree, when a ticket in
flight has no row or a finished one still has one, when a row has no file,
when identifiers are not contiguous, or when the counter is stale.
"""
from __future__ import annotations

import argparse
import datetime as dt
import fcntl
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(os.environ.get("COGNIGRAPH_ROOT") or Path(__file__).resolve().parents[1])
RECORDS = ROOT / "docs" / "private"  # the private records repository
ISSUES = RECORDS / "issues"
REGISTRY = ISSUES / "README.md"

FILE_RE = re.compile(r"^CG-(\d+)\.md$")
H1_RE = re.compile(r"^# CG-(\d+): (.+?)\s*$")
ROW_RE = re.compile(r"^\| \[CG-(\d+)\]\(CG-(\d+)\.md\) \| (P[0-3]) \| ([^|]+?) \| (.+?) \|\s*$")
NEXT_RE = re.compile(r"^Next available identifier: \*\*CG-(\d+)\*\*\.\s*$", re.M)
STATUS_RE = re.compile(r"^- Status: (.+?)\s*$", re.M)
PRIORITY_RE = re.compile(r"^- Priority: (P[0-3])\s*$", re.M)
STATUSES = {"Open", "In progress", "Blocked", "Resolved", "Closed without change"}
# Finished tickets keep their file but leave the registry table.
FINISHED = {"Resolved", "Closed without change"}
SEPARATOR_RE = re.compile(r"^\|(?:-+\|){4}\s*$")
# Where an identifier can be held: this checkout (also when detached, as in
# CI) and every local and remote-tracking branch.
ALL_BRANCHES = ("HEAD", "--branches", "--remotes")
# The permanent branches. A checkout that lacks their identifiers is behind.
INTEGRATION_RE = re.compile(r"^refs/(heads|remotes/[^/]+)/(develop|main)$")

TEMPLATE = """# CG-{n}: {title}

- Status: Open
- Priority: {priority}
- Area: {area}
- Found: {today}
- Verification: Pending

## Problem and evidence

Describe the affected behavior, the source or live evidence, and the
reproduction or failure sequence. Source-confirmed findings are distinct from
live reproductions.

## Acceptance

- [ ] State the observable behavior that closes this issue.
- [ ] Name the gate that proves it (tests, real-runtime regression, or link/example verification for documentation).
"""


def git(*args: str) -> str:
    result = subprocess.run(["git", *args], cwd=RECORDS, capture_output=True, text=True, check=False)
    if result.returncode:
        raise SystemExit(f"git {args[0]} failed; issue history could not be verified")
    return result.stdout


def has_commits() -> bool:
    return subprocess.run(["git", "rev-parse", "--quiet", "--verify", "HEAD"], cwd=RECORDS,
                          capture_output=True, check=False).returncode == 0


def ids_in_working_tree() -> set[int]:
    return {int(m.group(1)) for p in ISSUES.iterdir() if (m := FILE_RE.match(p.name))}


def additions(*scope: str) -> list[tuple[str, int]]:
    """(commit, n) for every commit in `scope` that added a CG-n.md, newest first."""
    if git("rev-parse", "--is-shallow-repository").strip() == "true":
        raise SystemExit("issue checks require full history; run git fetch --unshallow")
    found: list[tuple[str, int]] = []
    if not has_commits():  # a records repository before its first commit
        return found
    commit = ""
    for line in git("log", *scope, "--no-renames", "--diff-filter=A", "--format=commit %H",
                    "--name-only", "--", "issues/").splitlines():
        if line.startswith("commit "):
            commit = line.removeprefix("commit ")
        elif m := FILE_RE.match(Path(line).name):
            found.append((commit, int(m.group(1))))
    return found


def ids_in_git() -> set[int]:
    """Identifiers in this checkout's history, the index, and untracked files."""
    found = {n for _, n in additions("HEAD")}
    for line in git("ls-files", "--cached", "--others", "--exclude-standard", "issues/").splitlines():
        if m := FILE_RE.match(Path(line).name):
            found.add(int(m.group(1)))
    return found


def recorded_title(commit: str, n: int) -> str:
    blob = git("show", f"{commit}:issues/CG-{n}.md")
    first = blob.splitlines()[0] if blob.splitlines() else ""
    m = H1_RE.match(first)
    return m.group(2) if m else first


def refs_holding(commit: str) -> list[str]:
    return git("for-each-ref", "--contains", commit, "--format=%(refname)",
               "refs/heads", "refs/remotes").split()


def branches_holding(commit: str) -> str:
    names = [re.sub(r"^refs/(heads|remotes)/", "", ref) for ref in refs_holding(commit)
             if not ref.endswith("/HEAD")]
    return ", ".join(names) or commit[:12]


def held_elsewhere() -> dict[int, list[tuple[str, str]]]:
    """n -> (commit, title), oldest first, for records this checkout's history lacks."""
    here = {commit for commit, _ in additions("HEAD")}
    held: dict[int, list[tuple[str, str]]] = {}
    for commit, n in reversed(additions(*ALL_BRANCHES)):
        if commit not in here:
            held.setdefault(n, []).append((commit, recorded_title(commit, n)))
    return held


def registry_text() -> str:
    return REGISTRY.read_text(encoding="utf-8")


def registry_rows(text: str) -> dict[int, tuple[str, str, str]]:
    rows: dict[int, tuple[str, str, str]] = {}
    for line in text.splitlines():
        if m := ROW_RE.match(line):
            n = int(m.group(1))
            if n != int(m.group(2)):
                raise SystemExit(f"registry link for CG-{n} points to another issue")
            if n in rows:
                raise SystemExit(f"registry lists CG-{n} twice")
            rows[n] = (m.group(3), m.group(4).strip(), m.group(5).strip())
        elif line.startswith("| [CG-"):
            raise SystemExit("registry contains a malformed issue row")
    return rows


def registry_next(text: str) -> int:
    m = NEXT_RE.search(text)
    if not m:
        raise SystemExit("registry has no 'Next available identifier' line")
    return int(m.group(1))


def next_identifier() -> int:
    text = registry_text()
    candidates = ids_in_working_tree() | ids_in_git() | set(held_elsewhere()) | set(registry_rows(text))
    return max(max(candidates, default=0) + 1, registry_next(text))


def original_titles() -> dict[int, str]:
    """The title each identifier was first committed with in this checkout's history."""
    oldest: dict[int, str] = {}
    for commit, n in additions("HEAD"):
        oldest[n] = commit  # newest first, so the last one seen is the oldest
    return {n: recorded_title(commit, n) for n, commit in oldest.items()}


def reservations() -> list[tuple[int, str, str, str]]:
    """(n, original record, row, branch) for identifiers only another branch holds."""
    here = ids_in_working_tree() | ids_in_git()
    missing = {n: records for n, records in sorted(held_elsewhere().items()) if n not in here}
    behind = [n for n, records in missing.items()
              if any(INTEGRATION_RE.match(ref) for commit, _ in records for ref in refs_holding(commit))]
    if behind:
        span = f"CG-{behind[0]}" if len(behind) == 1 else f"CG-{behind[0]} to CG-{behind[-1]}"
        raise SystemExit(
            f"this checkout is behind the integration branch, which already holds {span} "
            f"({len(behind)} issue{'s' if len(behind) != 1 else ''}); merge or rebase onto it "
            "before creating an issue here")
    found = []
    for n, records in missing.items():
        titles = sorted({title for _, title in records})
        if len(titles) > 1:
            raise SystemExit(
                f"CG-{n} is held under different titles on other branches ({' / '.join(titles)}); "
                "re-allocate one of them before creating another issue here")
        commit, title = records[0]
        body = git("show", f"{commit}:issues/CG-{n}.md")
        priority, status = PRIORITY_RE.search(body), STATUS_RE.search(body)
        if not H1_RE.match(body.splitlines()[0] if body else "") or not priority \
                or not status or status.group(1) not in STATUSES or "|" in title:
            raise SystemExit(
                f"CG-{n} on {branches_holding(commit)} is not a well-formed issue record; "
                "it cannot be reserved here")
        row = "" if status.group(1) in FINISHED else \
            f"| [CG-{n}](CG-{n}.md) | {priority.group(1)} | {status.group(1)} | {title} |\n"
        found.append((n, body, row, branches_holding(commit)))
    return found


def parse_file(path: Path) -> tuple[int | None, str, str | None, list[str]]:
    errors: list[str] = []
    text = path.read_text(encoding="utf-8")
    first = text.splitlines()[0] if text.strip() else ""
    m = H1_RE.match(first)
    n = int(m.group(1)) if m else None
    title = m.group(2) if m else first
    if not m:
        errors.append(f"{path.name}: first line must be '# CG-N: Title'")
    sm = STATUS_RE.search(text)
    status = sm.group(1) if sm else None
    if status is None:
        errors.append(f"{path.name}: missing '- Status:' line")
    elif status not in STATUSES:
        errors.append(f"{path.name}: unknown status '{status}'")
    return n, title, status, errors


def cmd_check(_: argparse.Namespace) -> int:
    errors: list[str] = []
    text = registry_text()
    rows = registry_rows(text)
    files = {int(FILE_RE.match(p.name).group(1)): p for p in ISSUES.iterdir() if FILE_RE.match(p.name)}
    for n in sorted(ids_in_git() - files.keys()):
        errors.append(f"CG-{n}: recorded issue is missing from the working tree")
    committed_titles = original_titles()
    elsewhere = held_elsewhere()

    for n, path in sorted(files.items()):
        fid, title, status, errs = parse_file(path)
        errors.extend(errs)
        if fid is not None and fid != n:
            errors.append(f"{path.name}: heading says CG-{fid}")
        if status in FINISHED:
            if n in rows:
                errors.append(f"CG-{n}: {status} tickets are not listed in the registry; remove its row")
        elif n not in rows:
            errors.append(f"{path.name}: no registry row in issues/README.md")
        else:
            row_priority, row_status, row_title = rows[n]
            priority = re.search(r"^- Priority: (P[0-3])\s*$", path.read_text(encoding="utf-8"), re.M)
            if not priority or priority.group(1) != row_priority:
                errors.append(f"CG-{n}: file priority is missing or differs from registry")
            if status and row_status != status:
                errors.append(f"CG-{n}: file status '{status}' but registry says '{row_status}'")
            if row_title != title:
                errors.append(f"CG-{n}: registry title differs from file title")
        committed = committed_titles.get(n)
        if committed is not None and committed != title:
            errors.append(
                f"CG-{n}: title changed from the committed record ('{committed}' -> '{title}'). "
                "Issue identities are stable; allocate a new one with scripts/issue.py new."
            )

    # CG-152: the same identifier under another title on any branch means two
    # tickets share one identity, and one of them has to move before they meet.
    for n, records in sorted(elsewhere.items()):
        mine = parse_file(files[n])[1] if n in files else records[0][1]
        for commit, title in records:
            if title != mine:
                errors.append(
                    f"CG-{n}: {branches_holding(commit)} holds this identifier under another title "
                    f"('{title}' there, '{mine}' here). Re-allocate one of them with scripts/issue.py new."
                )

    for n in sorted(rows):
        if n not in files:
            errors.append(f"registry row CG-{n} has no issues/CG-{n}.md")

    if files:
        expected = set(range(1, max(files) + 1))
        for gap in sorted(expected - set(files)):
            errors.append(f"CG-{gap} is missing; identifiers must be contiguous")
        want = max(files) + 1
        have = registry_next(text)
        if have != want:
            errors.append(f"registry says next is CG-{have}; highest existing is CG-{max(files)} so it must be CG-{want}")

    reserved = {f"CG-{n}": branches_holding(records[0][0])
                for n, records in sorted(elsewhere.items()) if n not in files}
    print(json.dumps({"issues": len(files), "registry_rows": len(rows),
                      "held_on_other_branches": reserved, "errors": errors}, indent=2))
    return 1 if errors else 0


def cmd_next(_: argparse.Namespace) -> int:
    print(f"CG-{next_identifier()}")
    return 0


def cmd_new(args: argparse.Namespace) -> int:
    for label, value in (("title", args.title), ("area", args.area)):
        if not value.strip() or "|" in value or any(ord(c) < 32 or ord(c) == 127 for c in value):
            raise SystemExit(f"{label} must be nonempty single-line text without control characters or pipes")
    # Keep a stable lock inode: replacing or unlinking it permits parallel writers.
    with (ISSUES / ".registry.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        return create_issue(args)


def create_issue(args: argparse.Namespace) -> int:
    n = next_identifier()
    today = dt.date.today().isoformat()
    body = TEMPLATE.format(n=n, title=args.title.strip(), priority=args.priority, area=args.area, today=today)
    row = f"| [CG-{n}](CG-{n}.md) | {args.priority} | Open | {args.title.strip()} |\n"
    # Identifiers only another branch holds come first, so the rows stay in order.
    reserved = reservations()
    records = [*((number, record, record_row) for number, record, record_row, _ in reserved), (n, body, row)]
    text = registry_text()
    lines = text.splitlines(keepends=True)
    # New rows go after the last row, or under the header of an empty table.
    anchors = [i for i, line in enumerate(lines) if ROW_RE.match(line)] or \
        [i for i, line in enumerate(lines) if SEPARATOR_RE.match(line)]
    if not anchors:
        raise SystemExit("registry has no issue table to add the row to")
    lines[anchors[-1] + 1:anchors[-1] + 1] = [record_row for _, _, record_row in records if record_row]
    text = "".join(lines)
    text = NEXT_RE.sub(f"Next available identifier: **CG-{n + 1}**.", text, count=1)
    path = ISSUES / f"CG-{n}.md"
    created: list[Path] = []
    temporary = None
    try:
        for number, record, _ in records:
            target = ISSUES / f"CG-{number}.md"
            fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)  # never overwrite
            created.append(target)
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                fh.write(record)
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=ISSUES,
                                         prefix=".registry-", suffix=".tmp", delete=False) as fh:
            temporary = Path(fh.name)
            fh.write(text)
            fh.flush()
            os.fsync(fh.fileno())
        os.chmod(temporary, REGISTRY.stat().st_mode & 0o777)
        os.replace(temporary, REGISTRY)
    except BaseException:
        for target in created:  # only files this invocation created with O_EXCL
            target.unlink()
        raise
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    for number, _, _, branch in reserved:
        print(f"reserved CG-{number} from {branch}, which is not merged here")
    print(f"created {path.relative_to(ROOT)} and registry row; next is CG-{n + 1}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    sub.add_parser("check").set_defaults(fn=cmd_check)
    sub.add_parser("next").set_defaults(fn=cmd_next)
    new = sub.add_parser("new")
    new.add_argument("title")
    new.add_argument("--priority", choices=["P0", "P1", "P2", "P3"], default="P2")
    new.add_argument("--area", default="Unassigned")
    new.set_defaults(fn=cmd_new)
    args = parser.parse_args()
    if not REGISTRY.is_file():
        if args.cmd != "check":
            raise SystemExit("issue records live in the private records repository; "
                             "check it out at docs/private/ first")
        print(json.dumps({"skipped": "the private records repository is not checked out at docs/private/",
                          "errors": []}, indent=2))
        return 0
    top = subprocess.run(["git", "rev-parse", "--show-toplevel"], cwd=RECORDS,
                         capture_output=True, text=True, check=False)
    if top.returncode or Path(top.stdout.strip()).resolve() != RECORDS.resolve():
        # Inside the public checkout Git would answer for the wrong repository.
        raise SystemExit("docs/private/ is not its own git repository; issue history could not be verified")
    return args.fn(args)


if __name__ == "__main__":
    sys.exit(main())
