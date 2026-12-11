#!/usr/bin/env python3
"""parity_ledger: read the GNOME 51 parity ledger, whose table rows live one per file.

docs/parity-ledger.md holds the ledger's prose. Its table rows live in
docs/parity-ledger/<ID>.md, one row per file, so that pull requests that
change different rows never touch the same file. Each row file is a small
Markdown table of its own: HEADER_LINE, SEPARATOR_LINE, then the row.

The assembled ledger is the single Markdown file the ledger used to be:
docs/parity-ledger.md with the rows block (between ROWS_BEGIN and ROWS_END)
replaced by the header, the separator and every row in order, and the
generated split note (between NOTE_BEGIN and NOTE_END, plus the blank line
after it) left out. For the ledger as it stood when it was split the
assembled text is byte-identical to the old single file. Every tool that
reads the ledger reads the assembled text (read_ledger, read_ledger_at), so
none of them parses row files itself.

Row order: the row IDs listed in docs/parity-ledger/order.txt, in that
order (a line BLANK_TOKEN stands for an empty line inside the table), then
every row file that order.txt does not list, sorted by ID (area, then
number). A new row therefore needs only its own file.

Links: a relative Markdown link in a row file resolves from that file, as
GitHub renders it (`../settings-map.md`). The assembled ledger lives in
docs/, so assembly drops one leading `../` from each relative link target,
or prefixes `parity-ledger/` to one without it; splitting adds the `../`
back. Links with a scheme, `#anchor` links and `/`-rooted links are kept.

A ledger file without the rows block (an older revision, a test fixture)
is read as it stands.

CLI:
  parity_ledger.py render [--root DIR | --ledger PATH] [--rev REV]
"""
import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

LEDGER = "docs/parity-ledger.md"
ROWS_DIR = "docs/parity-ledger"
ORDER_FILE = "order.txt"
HEADER_LINE = "| ID | GNOME 51 behavior | Tuna Desktop status | Tests | Evidence / notes | Deviation and owner |"
SEPARATOR_LINE = "|---|---|---|---|---|---|"
BLANK_TOKEN = "(blank line)"

ROWS_BEGIN = "<!-- parity-ledger rows: begin"
ROWS_END = "<!-- parity-ledger rows: end"
NOTE_BEGIN = "<!-- parity-ledger split note: begin"
NOTE_END = "<!-- parity-ledger split note: end"

ROWS_BLOCK = """\
<!-- parity-ledger rows: begin. scripts/lib/parity_ledger.py puts the table back here; see "How to update". -->

The table (columns: ID, GNOME 51 behavior, Tuna Desktop status, Tests,
Evidence / notes, Deviation and owner) has one row per file in
[`docs/parity-ledger/`](parity-ledger/), named after the row's ID, in the
order `docs/parity-ledger/order.txt` gives. `scripts/tuna-ledger render`
prints the whole ledger, this file with every row in place, as one Markdown
file.

<!-- parity-ledger rows: end -->
"""

SPLIT_NOTE = """\
<!-- parity-ledger split note: begin. Written by scripts/tuna-ledger-split; not part of the assembled ledger. -->

Each row is its own file, `docs/parity-ledger/<ID>.md`: the table header,
its `|---|` line and the one row, so that pull requests that change
different rows never touch the same file.

- To change a row, edit its file.
- To add a row, copy any row file to `docs/parity-ledger/<new ID>.md` and
  rewrite the row. Rows that `docs/parity-ledger/order.txt` does not list
  follow the listed ones, sorted by ID, so a new row needs no other edit;
  list its ID in `order.txt` only to place it elsewhere.
- To remove a row, delete its file and its line in `order.txt`.
- A relative link in a row file resolves from that file, as GitHub renders
  it (`../settings-map.md`); the assembled ledger points it at the same
  file from `docs/`.

`scripts/tuna-ledger render` prints the assembled ledger: the single
Markdown table every ledger tool reads. `scripts/tuna-ledger check` rejects
a row file whose name is not its row's ID, or that holds anything but the
header, the separator and one row.

<!-- parity-ledger split note: end -->
"""

ORDER_HEADER = f"""\
# Row order of the parity-ledger table (docs/parity-ledger.md).
# One row ID per line; each row is docs/parity-ledger/<ID>.md. Row files
# not listed here follow the listed rows, sorted by ID, so a new row needs
# no line here. A line "{BLANK_TOKEN}" stands for an empty line inside
# the table, kept so the assembled ledger matches the single-file ledger
# it was split from byte for byte. Lines starting with # are comments.
"""

_FENCE = re.compile(r"\s*(`{3,}|~{3,})")
_CODE_SPAN = re.compile(r"(`+)(.+?)\1")
_INLINE_LINK = re.compile(r"!?\[(?:[^\[\]]|\[[^\]]*\])*\]\(\s*(<[^>]*>|[^)\s]+)(?:\s+(?:\"[^\"]*\"|'[^']*'))?\s*\)")
_SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


class LedgerError(Exception):
    """The ledger's files do not assemble into one table."""


# --- links -----------------------------------------------------------------

def _rewrite_links(line, change):
    """LINE with change(target) applied to each relative inline link target."""
    blanked = _CODE_SPAN.sub(lambda span: " " * len(span.group(0)), line)
    out, last = [], 0
    for match in _INLINE_LINK.finditer(blanked):
        start, end = match.span(1)
        target = line[start:end]
        angle = target.startswith("<")
        inner = target[1:-1] if angle else target
        if not inner or inner.startswith(("#", "/")) or _SCHEME.match(inner):
            continue
        inner = change(inner)
        out.append(line[last:start])
        out.append(f"<{inner}>" if angle else inner)
        last = end
    out.append(line[last:])
    return "".join(out)


def row_to_fragment(line):
    """A ledger row as written in docs/ -> the same row as written in docs/parity-ledger/."""
    return _rewrite_links(line, lambda target: "../" + target)


def row_from_fragment(line):
    """A row as written in docs/parity-ledger/ -> the same row as written in docs/."""
    return _rewrite_links(line, lambda target: target[3:] if target.startswith("../") else "parity-ledger/" + target)


# --- ids and order ---------------------------------------------------------

def row_id(line):
    return line.strip().strip("|").split("|")[0].strip()


def id_key(ident):
    """Sort key: P-OV-02 before P-OV-10; areas alphabetically."""
    return [(0, int(part), "") if part.isdigit() else (1, 0, part) for part in ident.split("-")]


def fragment_path(ident):
    return f"{ROWS_DIR}/{ident}.md"


def parse_order(text):
    entries = []
    for line in (text or "").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        entries.append(line)
    return entries


def parse_fragment(name, text):
    """The row line (as written in docs/) held by row file NAME (e.g. P-OV-01.md)."""
    lines = text.split("\n")
    while lines and lines[-1] == "":
        lines.pop()
    where = f"{ROWS_DIR}/{name}"
    if len(lines) < 3 or lines[0] != HEADER_LINE or lines[1] != SEPARATOR_LINE:
        raise LedgerError(f"{where}: must start with the ledger header line and its separator line")
    if len(lines) != 3:
        raise LedgerError(f"{where}: must hold exactly one table row after the header")
    row = lines[2]
    if not row.startswith("|"):
        raise LedgerError(f"{where}: line 3 is not a table row")
    ident = row_id(row)
    if f"{ident}.md" != name:
        raise LedgerError(f"{where}: holds row '{ident}'; the file must be named {ident}.md")
    return row_from_fragment(row)


# --- assembly --------------------------------------------------------------

def _block(lines, begin, end):
    """(first, last) line indexes of the marker block, or None."""
    first = next((i for i, l in enumerate(lines) if l.startswith(begin)), None)
    if first is None:
        return None
    last = next((i for i in range(first, len(lines)) if lines[i].startswith(end)), None)
    if last is None:
        raise LedgerError(f"{LEDGER}: '{begin}' has no matching '{end}'")
    return first, last


def is_split(md_text):
    return any(l.startswith(ROWS_BEGIN) for l in md_text.splitlines())


def assemble(md_text, fragments, order_text):
    """(text, sources): the single-file ledger from its prose, row files and order.

    fragments maps a row file's name (P-OV-01.md) to its text. sources[i] is
    (path, line) for line i + 1 of text.
    """
    lines = md_text.splitlines(keepends=True)
    rows = _block(lines, ROWS_BEGIN, ROWS_END)
    if rows is None:
        return md_text, [(LEDGER, n) for n in range(1, len(lines) + 1)]
    by_id = {}
    for name in sorted(fragments):
        by_id[name[:-3]] = (name, parse_fragment(name, fragments[name]))
    order = parse_order(order_text)
    listed = [e for e in order if e != BLANK_TOKEN]
    for ident in {i for i in listed if listed.count(i) > 1}:
        raise LedgerError(f"{ROWS_DIR}/{ORDER_FILE}: lists {ident} twice")
    missing = [i for i in listed if i not in by_id]
    if missing:
        raise LedgerError(f"{ROWS_DIR}/{ORDER_FILE}: lists {', '.join(missing)} with no row file "
                          f"(delete the line when removing a row)")
    entries = order + sorted((i for i in by_id if i not in listed), key=id_key)
    table = [(HEADER_LINE + "\n", (LEDGER, rows[0] + 1)), (SEPARATOR_LINE + "\n", (LEDGER, rows[0] + 1))]
    for entry in entries:
        if entry == BLANK_TOKEN:
            table.append(("\n", (f"{ROWS_DIR}/{ORDER_FILE}", 0)))
        else:
            table.append((by_id[entry][1] + "\n", (fragment_path(entry), 3)))
    out = []
    note = _block(lines, NOTE_BEGIN, NOTE_END)
    skip = set()
    if note is not None:
        skip = set(range(note[0], note[1] + 1))
        if note[1] + 1 < len(lines) and lines[note[1] + 1].strip() == "":
            skip.add(note[1] + 1)
    for index, line in enumerate(lines):
        if index == rows[0]:
            out.extend(table)
        if rows[0] <= index <= rows[1] or index in skip:
            continue
        out.append((line, (LEDGER, index + 1)))
    return "".join(t for t, _ in out), [s for _, s in out]


def _fragments_in(directory):
    directory = Path(directory)
    if not directory.is_dir():
        return {}, None
    fragments = {p.name: p.read_text(encoding="utf-8") for p in directory.glob("*.md") if p.name != "README.md"}
    order = directory / ORDER_FILE
    return fragments, (order.read_text(encoding="utf-8") if order.is_file() else None)


def load(root=None, ledger=None):
    """(text, sources) of the assembled ledger.

    ledger is the prose file (default ROOT/docs/parity-ledger.md); its row
    files are in the directory of the same name without .md.
    """
    path = Path(ledger) if ledger else Path(root or ".") / LEDGER
    md_text = path.read_text(encoding="utf-8")
    if not is_split(md_text):
        return md_text, [(str(path), n) for n in range(1, md_text.count("\n") + 2)]
    fragments, order = _fragments_in(path.with_suffix(""))
    return assemble(md_text, fragments, order)


def read_ledger(root=None, ledger=None):
    """The assembled ledger as one Markdown text (see load)."""
    return load(root, ledger)[0]


def _git(root, *args, binary=False):
    result = subprocess.run(["git", "-C", str(root), *args], capture_output=True)
    if result.returncode != 0:
        raise LedgerError(f"git {' '.join(args)}: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout if binary else result.stdout.decode("utf-8")


def read_ledger_at(rev, root="."):
    """The assembled ledger at git revision REV, in either layout.

    Before the split, docs/parity-ledger.md at REV is returned as it stands.
    """
    md_text = _git(root, "show", f"{rev}:{LEDGER}")
    if not is_split(md_text):
        return md_text
    names = _git(root, "ls-tree", "--name-only", f"{rev}:{ROWS_DIR}").splitlines()
    wanted = [n for n in names if (n.endswith(".md") and n != "README.md") or n == ORDER_FILE]
    request = "".join(f"{rev}:{ROWS_DIR}/{n}\n" for n in wanted).encode()
    result = subprocess.run(["git", "-C", str(root), "cat-file", "--batch"], input=request, capture_output=True)
    if result.returncode != 0:
        raise LedgerError(f"git cat-file: {result.stderr.decode(errors='replace').strip()}")
    blobs, data = {}, result.stdout
    for name in wanted:
        header, _, data = data.partition(b"\n")
        size = int(header.split()[-1])
        blobs[name], data = data[:size].decode("utf-8"), data[size + 1:]
    order = blobs.pop(ORDER_FILE, None)
    return assemble(md_text, blobs, order)[0]


# --- splitting -------------------------------------------------------------

def _table_span(lines):
    """(header index, index after the last row) of the ledger table, or None."""
    header = next((i for i, l in enumerate(lines) if l.startswith("| ID |")), None)
    if header is None:
        return None
    if lines[header].rstrip("\n") != HEADER_LINE:
        raise LedgerError(f"ledger header must be exactly: {HEADER_LINE}")
    if header + 1 >= len(lines) or lines[header + 1].rstrip("\n") != SEPARATOR_LINE:
        raise LedgerError(f"the ledger header must be followed by: {SEPARATOR_LINE}")
    end, index = header + 2, header + 2
    while index < len(lines):
        if lines[index].startswith("|"):
            index += 1
            end = index
        elif lines[index].strip() == "":
            index += 1
        else:
            break
    return header, end


def split(text):
    """(md_text, fragments, order_text) for assembled ledger TEXT.

    The inverse of assemble: assemble(*split(text))[0] == text.
    """
    lines = text.splitlines(keepends=True)
    if any(l.startswith((ROWS_BEGIN, NOTE_BEGIN)) for l in lines):
        raise LedgerError("split needs the assembled ledger (read_ledger), not the prose file")
    span = _table_span(lines)
    if span is None:
        raise LedgerError("no ledger table (a line starting '| ID |') to split")
    header, end = span
    fragments, order = {}, []
    for line in lines[header + 2:end]:
        if line.strip() == "":
            order.append(BLANK_TOKEN)
            continue
        if not line.endswith("\n"):
            raise LedgerError("the ledger must end with a newline")
        row = line[:-1]
        ident = row_id(row)
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", ident) or ident == "README":
            raise LedgerError(f"row ID '{ident}' cannot name a file")
        if f"{ident}.md" in fragments:
            raise LedgerError(f"duplicate row id {ident}")
        fragments[f"{ident}.md"] = f"{HEADER_LINE}\n{SEPARATOR_LINE}\n{row_to_fragment(row)}\n"
        order.append(ident)
    rest = lines[end:]
    if any(l.rstrip("\n") == HEADER_LINE for l in rest):
        raise LedgerError("the ledger holds a second table header")
    prose = lines[:header] + [ROWS_BLOCK] + rest
    # The split note goes at the end of "How to update": before the next
    # heading, or at the end of the file.
    heading = next((i for i, l in enumerate(prose) if l.rstrip("\n") == "## How to update"), None)
    if heading is None:
        at = len(lines[:header]) + 1
        if at < len(prose) and prose[at].strip() == "":
            at += 1
    else:
        at = next((i for i in range(heading + 1, len(prose)) if prose[i].startswith("## ")), len(prose))
    if at == len(prose) and prose and not prose[-1].endswith("\n"):
        raise LedgerError("the ledger must end with a newline")
    prose[at:at] = [SPLIT_NOTE, "\n"]
    order_text = ORDER_HEADER + "".join(f"{e}\n" for e in order)
    md_text = "".join(prose)
    check, _ = assemble(md_text, fragments, order_text)
    if check != text:
        raise LedgerError("internal error: the split ledger does not assemble back to its input")
    return md_text, fragments, order_text


def main(argv=None):
    ap = argparse.ArgumentParser(description="Print the assembled parity ledger.")
    ap.add_argument("cmd", choices=["render"])
    ap.add_argument("--root", default=None, help="repository root (default: this script's repository)")
    ap.add_argument("--ledger", default=None, help="prose file (default: ROOT/docs/parity-ledger.md)")
    ap.add_argument("--rev", default=None, help="read the ledger at this git revision")
    a = ap.parse_args(argv)
    root = a.root or str(Path(__file__).resolve().parents[2])
    try:
        text = read_ledger_at(a.rev, root) if a.rev else read_ledger(root, a.ledger)
    except (OSError, LedgerError) as exc:
        print(f"parity_ledger: {exc}", file=sys.stderr)
        return 1
    sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
