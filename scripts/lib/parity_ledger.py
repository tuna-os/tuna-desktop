"""The parity ledger: one row per file, docs/parity/<ID>.md (#2292).

A row file, every field on its own line so parallel pull requests that edit
different parts of a row merge without a conflict:

    # P-WM-16

    **Behavior:** what GNOME 51 does

    **Status:** pass (nested)

    **Owner:** the deviation and who owns it, or —

    **Approved:** James, 2026-12-31 (optional; only on a deviation row)

    **Tests:**

    - proof:G-SCROLL-DND-EDGE
    - cargo:a_client_drag_hovering_a_scroll_window_activates_it

    **Evidence:**

    One sentence or clause per line.
    Lines join with a space.

load() reads the files; table() prints them as the one table the ledger used
to be, with links relative to docs/ again; parse_table() reads that table.
"""
import posixpath
import re
import subprocess
from pathlib import Path

DIRECTORY = "docs/parity"
PAGE = "docs/parity-ledger.md"
HEADER = ["ID", "GNOME 51 behavior", "Tuna Desktop status", "Tests",
          "Evidence / notes", "Deviation and owner"]
KEYS = ["id", "behavior", "status", "tests", "evidence", "owner"]
FIELDS = ["Behavior", "Status", "Owner", "Tests", "Evidence"]
# Not in FIELDS: a row has it only once the owner has accepted its deviation.
OPTIONAL = ["Approved"]
# Who may accept a deviation for v1, and when they did.
APPROVAL = re.compile(r"James, \d{4}-\d{2}-\d{2}")
ID = re.compile(r"P(-[A-Z0-9]+)+")
FIELD = re.compile(r"\*\*(\w+):\*\*(?: (.*))?")
CONFLICT = re.compile(r"(<{7}|={7}|>{7}|\|{7})( |$)")
LINK = re.compile(r"\]\(([^)\s]+)\)")


def parse_row(text, name):
    """(row, errors) of one row file called `name` (<ID>.md)."""
    fields, tests, evidence, errors = {}, [], [], []
    ident = field = None
    for number, line in enumerate(text.splitlines(), 1):
        line = line.strip()
        if not line:
            continue
        match = FIELD.fullmatch(line)
        if CONFLICT.match(line):
            errors.append(f"{name}:{number}: merge conflict marker")
        elif ident is None:
            ident = line.removeprefix("# ")
            if not line.startswith("# ") or not ID.fullmatch(ident):
                errors.append(f"{name}:{number}: must start with a '# <ID>' heading, got '{line[:60]}'")
            elif f"{ident}.md" != name:
                errors.append(f"{name}:{number}: heading is {ident}; the file must be named after its ID")
        elif match and match[1] in FIELDS + OPTIONAL:
            field = match[1]
            if field in fields:
                errors.append(f"{name}:{number}: repeats the {field} field")
            fields[field] = match[2] or ""
            if field in ("Tests", "Evidence") and match[2]:
                errors.append(f"{name}:{number}: {field} start on the line after the field name")
        elif field == "Evidence":
            evidence.append(line)
        elif field == "Tests" and line.startswith("- "):
            ref = line[2:].strip()
            if re.search(r"[,\s]", ref):
                errors.append(f"{name}:{number}: cite one test per line, got '{ref[:60]}'")
            tests.append(ref)
        else:
            errors.append(f"{name}:{number}: expected a field ({', '.join(FIELDS)}), got '{line[:60]}'")
    errors += [f"{name}: no {field} field" for field in FIELDS if field not in fields]
    return {"id": ident or "", "behavior": fields.get("Behavior", ""), "status": fields.get("Status", ""),
            "tests": tests, "evidence": " ".join(evidence), "owner": fields.get("Owner", ""),
            "approved": fields.get("Approved")}, errors


def parse_files(files):
    """(rows sorted by ID, errors) of {file name: text}."""
    rows, errors = [], []
    for name in sorted(files):
        row, problems = parse_row(files[name], name)
        rows.append(row)
        errors += problems
    return sorted(rows, key=lambda row: row["id"]), errors


def load(directory):
    """(rows, errors) of the row files in `directory`."""
    return parse_files({path.name: path.read_text(encoding="utf-8") for path in Path(directory).glob("*.md")})


def load_commit(commit, root="."):
    """The rows at a git commit, from its table when it predates the row files."""
    def git(*argv):
        return subprocess.run(["git", "-C", str(root), *argv], check=True, capture_output=True,
                              encoding="utf-8").stdout
    names = git("ls-tree", "--name-only", commit, f"{DIRECTORY}/").splitlines()
    files = {posixpath.basename(name): git("show", f"{commit}:{name}") for name in names if name.endswith(".md")}
    return parse_files(files) if files else (parse_table(git("show", f"{commit}:{PAGE}")), [])


def rebase_links(text, old, new):
    """Relative Markdown links written in directory `old`, rewritten for `new`."""
    def rebase(match):
        target = match[1]
        if target.startswith(("#", "/")) or re.match(r"[a-z][a-z0-9+.-]*:", target, re.I):
            return match[0]
        path, anchor, rest = target.partition("#")
        return f"]({posixpath.relpath(posixpath.join(old, path), new)}{anchor}{rest})"
    return LINK.sub(rebase, text)


def cells(row):
    """The row's six table cells, links relative to docs/."""
    values = [", ".join(row[key]) if key == "tests" else row[key] for key in KEYS]
    return [rebase_links(value, DIRECTORY, "docs") for value in values]


def table(rows):
    lines = [HEADER, *(cells(row) for row in rows)]
    text = ["| " + " | ".join(cell.replace("|", "\\|") for cell in line) + " |" for line in lines]
    return "\n".join([text[0], "|---" * len(HEADER) + "|", *text[1:]]) + "\n"


def parse_table(text):
    """The rows of a ledger table (none when `text` holds no such table)."""
    rows, inside = [], False
    for number, line in enumerate(text.splitlines(), 1):
        if not line.startswith("|"):
            continue  # the old table had blank lines between some rows
        values = [cell.strip() for cell in line.strip()[1:].removesuffix("|").split("|")]
        if values == HEADER:
            inside = True
        elif inside and not set("".join(values)) <= set("-: "):
            if len(values) != len(HEADER):
                raise ValueError(f"line {number}: {len(values)} cells, the header has {len(HEADER)}")
            row = dict(zip(KEYS, (rebase_links(value, "docs", DIRECTORY) for value in values)))
            row["tests"] = [ref.strip() for ref in row["tests"].split(",") if ref.strip()]
            rows.append(row)
    listed = len(re.findall(r"^\| *P-", text, re.M))
    if len(rows) != listed:
        raise ValueError(f"read {len(rows)} rows of the {listed} in the table")
    return rows
