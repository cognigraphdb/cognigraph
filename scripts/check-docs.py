#!/usr/bin/env python3
"""Validate maintained local Markdown links and the changelog, without dependencies.

The public tree is always checked: its links, the format of CHANGELOG.md, and
that nothing in it links into the private records. Internal records (tickets,
decisions, change records, plans, research) live in the private records
repository at docs/private/. When that checkout is present its documents and
change records are checked too; exact frozen exceptions there are hash-bound.
The sibling product checkout is optional unless --include-product is requested.
"""

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
PRODUCT = ROOT.parent / "docs"
PRIVATE = "docs/private"
LINK = re.compile(r"!?\[[^\]\n]*\]\((<[^>]*>|[^)\n]+)\)")
spec = importlib.util.spec_from_file_location("decision_index", ROOT / "scripts/check-decision-index.py")
decision_index = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(decision_index)
sys.path.insert(0, str(Path(__file__).resolve().parent))
import changelog as public_changelog  # noqa: E402


def active_lines(text):
    fence = None
    for number, line in enumerate(text.splitlines(), 1):
        marker = re.match(r"^\s{0,3}(`{3,}|~{3,})", line)
        if marker:
            if fence is None:
                fence = marker[1]
            elif marker[1][0] == fence[0] and len(marker[1]) >= len(fence):
                fence = None
        elif fence is None:
            # Backtick literals are source references, not Markdown navigation.
            yield number, re.sub(r"(`+).*?\1", "", line)


def changelog():
    """The private change records behind the public summary."""
    records = []
    errors = []
    for path in sorted((ROOT / PRIVATE / "changelog").glob("*.md")):
        if path.name == "README.md":
            continue
        text = path.read_text()
        title = re.match(r"# (.+)\n", text)
        fields = dict(re.findall(r"^- (Date|Status|Kind): (.+)$", text, re.M))
        if not title or set(fields) != {"Date", "Status", "Kind"}:
            errors.append(f"{path.name}: missing title, Date, Status or Kind")
            continue
        date = fields["Date"]
        if date != "undated":
            from datetime import date as calendar_date
            try:
                calendar_date.fromisoformat(date)
            except ValueError:
                errors.append(f"{path.name}: invalid date {date}")
        if not path.name.startswith(date + "-"):
            errors.append(f"{path.name}: filename does not match Date")
        if not re.fullmatch(r"Unreleased|Historical|v\d+\.\d+\.\d+", fields["Status"]):
            errors.append(f"{path.name}: invalid Status")
        if not re.search(r"^## \S", text, re.M):
            errors.append(f"{path.name}: missing record body")
        records.append({"path": path, "title": title[1], **fields})
    return records, errors


def render_index(records):
    out = ["# Changelog", "", "One file per logical change; release summaries link the records they include.",
           "Historical text retains its original dates, units and limitations. A dated",
           "Unreleased record is not a claim that it shipped with the current Cargo version.",
           "The public summary is the `CHANGELOG.md` at the root of the code repository:",
           "each released version gets a section there, a line or two long.", "",
           "## Adding a record", "",
           "Create `YYYY-MM-DD-short-description.md` with a title and `Date`, `Status`",
           "and `Kind` metadata. Status is `Unreleased`, a release such as `v2.6.0`,",
           "or `Historical`. Include the behavior change, relevant compatibility notes,",
           "issue/decision links and validation evidence. Use `undated` only for source",
           "history whose date cannot be established. At release time, update selected",
           "records' Status and add a dated release summary linking them. Do not edit",
           "frozen measurement conclusions when assigning a release.", "", "```sh",
           "python3 scripts/check-docs.py --write-changelog-index",
           "python3 scripts/check-docs.py", "```", "",
           "The [migration manifest](../plans/documentation-migration-2026-09-10.json)",
           "maps the original 105 records to their checkpoint source lines and hashes.", ""]
    for heading, predicate in [
        ("Unreleased", lambda r: r["Status"] == "Unreleased"),
        ("Releases", lambda r: r["Status"].startswith("v")),
        ("Historical records", lambda r: r["Status"] == "Historical"),
    ]:
        out += ["## " + heading, ""]
        selected = sorted((r for r in records if predicate(r)), key=lambda r: (r["Date"] != "undated", r["Date"], r["path"].name), reverse=True)
        out += [f'- {r["Date"]}: [{r["title"]}]({r["path"].name})' for r in selected]
        out.append("")
    return "\n".join(out)


def documents(include_product):
    """(public documents, private documents); the second is empty without the private checkout."""
    # A missing CHANGELOG.md is reported by its own check.
    paths = [path for path in (ROOT / name for name in ("README.md", "CHANGELOG.md", "AGENTS.md"))
             if path.is_file()]
    files = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"], cwd=ROOT
    ).decode().split("\0")
    for name in files:
        path = ROOT / name
        if path.is_file() and path.suffix == ".md" and name.startswith(("docs/", "crates/", "ui/", ".claude/skills/", ".agents/skills/")):
            relative = path.relative_to(ROOT)
            if any(part in relative.parts for part in ("node_modules", "dist", "target")):
                continue
            paths.append(path)
    if include_product:
        paths.extend(p for p in PRODUCT.rglob("*.md")
                     if not p.is_relative_to(PRODUCT / "archive") or p == PRODUCT / "archive/README.md")
    private = [p for p in (ROOT / PRIVATE).rglob("*.md") if ".git" not in p.relative_to(ROOT).parts]
    return sorted(set(paths) - set(private)), sorted(private)


def frozen_link_exceptions():
    """Only explicitly reviewed, unchanged originals may retain historical links.

    The originals are private records, so the policy travels with them. A
    checkout without it has no frozen documents.
    """
    exempt, errors = set(), []
    policy_path = ROOT / PRIVATE / "docs-links.json"
    if not policy_path.is_file():
        return exempt, errors
    try:
        policy = json.loads(policy_path.read_text())
        if policy.get('schema') != 'cognigraph-docs-links-v1':
            raise ValueError('unknown schema')
        entries = policy['frozen_link_exceptions']
        if not isinstance(entries, dict):
            raise ValueError('exceptions must be a mapping')
        for name, entry in entries.items():
            if (not isinstance(name, str) or not name.startswith(PRIVATE + '/')
                    or not name.endswith('.md') or '\\' in name
                    or any(part in ('', '.', '..') for part in name.split('/'))):
                errors.append('Invalid frozen documentation path')
                continue
            if (not isinstance(entry, dict)
                    or not isinstance(entry.get('reason'), str) or not entry['reason'].strip()
                    or not isinstance(entry.get('sha256'), str)
                    or not re.fullmatch(r'[a-f0-9]{64}', entry['sha256'])):
                errors.append(f'{name}: frozen exception needs a SHA-256 and reason')
                continue
            path = ROOT / name
            if not path.is_file() or path.is_symlink() or not path.resolve().is_relative_to(ROOT.resolve()):
                errors.append(f'{name}: missing or unsafe frozen original')
            elif hashlib.sha256(path.read_bytes()).hexdigest() != entry['sha256']:
                errors.append(f'{name}: frozen original changed; preserve original bytes and amend a reading copy')
            else:
                exempt.add(path)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        errors.append(f'Documentation exception policy could not be checked: {type(error).__name__}')
    return exempt, errors


def check(include_product=False, write_index=False):
    errors = public_changelog.check(ROOT)
    records = []
    private_root = (ROOT / PRIVATE).resolve()
    private_records = (ROOT / PRIVATE / "changelog").is_dir()
    if private_records:
        records, record_errors = changelog()
        errors.extend(record_errors)
        index = ROOT / PRIVATE / "changelog/README.md"
        expected = render_index(records)
        if write_index:
            index.write_text(expected)
        elif not index.exists() or index.read_text() != expected:
            errors.append("changelog index is stale; run with --write-changelog-index")
    elif write_index:
        errors.append("--write-changelog-index needs the private records checkout at docs/private/")
    exempt, policy_errors = frozen_link_exceptions()
    errors.extend(policy_errors)
    if include_product and not (PRODUCT / "README.md").is_file():
        errors.append("--include-product requires the sibling product docs checkout")
    cache = {}
    links = 0
    optional_links = 0
    public, private = documents(include_product)
    for source in public + private:
        if source in exempt:
            continue
        for number, line in active_lines(source.read_text()):
            for raw in LINK.findall(line):
                value = raw[1:raw.index(">")] if raw.startswith("<") else raw.split(' "', 1)[0].split(" '", 1)[0]
                label = f"{source.relative_to(ROOT.parent)}:{number}"
                try:
                    target = urlsplit(value)
                except ValueError:
                    errors.append(f"{label}: malformed link {raw}")
                    continue
                if target.scheme or target.netloc:
                    continue
                dest = (source.parent / unquote(target.path)).resolve() if target.path else source
                if dest.is_relative_to(PRODUCT) and not include_product:
                    optional_links += 1
                    continue
                if dest.is_relative_to(private_root) and not source.resolve().is_relative_to(private_root):
                    # Present or not, a private record is not public navigation.
                    errors.append(f"{label}: public document links the private record {value}")
                    continue
                links += 1
                if not dest.exists():
                    errors.append(f"{label}: missing {value}")
                elif target.fragment and dest.suffix == ".md":
                    if dest not in cache:
                        cache[dest] = decision_index.anchors(dest)
                    if unquote(target.fragment) not in cache[dest]:
                        errors.append(f"{label}: missing anchor {value}")
    return {"documents": len(public), "private_documents": len(private),
            "private_records_checked": private_records, "local_links_checked": links,
            "frozen_documents_skipped": len(exempt),
            "optional_product_links_skipped": optional_links,
            "changelog_records": len(records), "errors": errors}


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--include-product", action="store_true")
    parser.add_argument("--write-changelog-index", action="store_true")
    args = parser.parse_args()
    report = check(args.include_product, args.write_changelog_index)
    print(json.dumps(report, indent=2))
    sys.exit(bool(report["errors"]))
