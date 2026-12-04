"""The public CHANGELOG.md: one section per released version, newest first.

Detailed change records are kept privately. This file is the public summary,
and the gates read it to tell that the outgoing version has an entry.
"""
from datetime import date
import re

NAME = 'CHANGELOG.md'
HEADING = re.compile(r'## v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)) - (\d{4}-\d{2}-\d{2})')


def sections(text):
    """(version, date, body lines) per section in file order; the errors found on the way."""
    found, errors, fence = [], [], False
    for number, line in enumerate(text.splitlines(), 1):
        if line.startswith('```'):
            fence = not fence
        if fence or not line.startswith('## '):
            if found:
                found[-1][2].append(line)
            continue
        heading = HEADING.fullmatch(line)
        if not heading:
            errors.append(f'{NAME}:{number}: section heading must be "## vX.Y.Z - YYYY-MM-DD"')
            continue
        found.append((heading[1], heading[2], []))
    return found, errors


def check(root):
    """Format errors of the public changelog."""
    path = root / NAME
    if not path.is_file():
        return [f'{NAME} is missing']
    text = path.read_text()
    found, errors = sections(text)
    if not text.startswith('# Changelog\n'):
        errors.append(f'{NAME}: first line must be "# Changelog"')
    if not found:
        errors.append(f'{NAME}: no version section')
    previous = None
    for version, day, body in found:
        number = tuple(map(int, version.split('.')))
        if previous is not None and number >= previous:
            errors.append(f'{NAME}: v{version} is out of order; newest version first, each once')
        previous = number
        try:
            date.fromisoformat(day)
        except ValueError:
            errors.append(f'{NAME}: v{version} has an invalid date {day}')
        if not any(line.startswith('- ') for line in body):
            errors.append(f'{NAME}: v{version} has no entry line')
    return errors


def has_version(root, version):
    path = root / NAME
    return path.is_file() and any(found == version for found, _, _ in sections(path.read_text())[0])
