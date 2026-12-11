#!/usr/bin/env python3
"""The parity ledger's one-row-per-file layout assembles back to the single file it was."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import parity_ledger as L  # noqa: E402

SPLIT = ROOT / "scripts" / "tuna-ledger-split"
LEDGER_CLI = ROOT / "scripts" / "tuna-ledger"

FIXTURE = f"""\
# Parity ledger

Status values: `pass`, `partial`.

{L.HEADER_LINE}
{L.SEPARATOR_LINE}
| P-OV-02 | Second, listed first | pass | cargo:a | see [greeter](greeter.md) and [up](../tests/x.md#a) | — |
| P-OV-01 | First | partial | proof:G-X | [web](https://example.org/x.md), [here](#tests-column), `[code](span.md)` | — |

| P-WM-10 | After a blank line | partial | | [root](/docs/x.md), ![pic](img/a.png) | — |
| P-WM-9 | Numbered below ten | partial | | [angle](<two words.md>) | — |

## Tests column

Text.

## How to update

Add a row.

## v1 qualification check

More.
"""


def write_tree(root, md_text, fragments, order_text):
    rows = root / L.ROWS_DIR
    rows.mkdir(parents=True, exist_ok=True)
    (root / L.LEDGER).write_text(md_text)
    (rows / L.ORDER_FILE).write_text(order_text)
    for name, text in fragments.items():
        (rows / name).write_text(text)


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True, text=True).stdout


class RoundTrip(unittest.TestCase):
    def test_split_then_assemble_is_byte_identical(self):
        md_text, fragments, order = L.split(FIXTURE)
        self.assertEqual(L.assemble(md_text, fragments, order)[0], FIXTURE)
        self.assertNotIn("P-OV-01", md_text)
        self.assertEqual(sorted(fragments), ["P-OV-01.md", "P-OV-02.md", "P-WM-10.md", "P-WM-9.md"])
        self.assertEqual(L.parse_order(order), ["P-OV-02", "P-OV-01", L.BLANK_TOKEN, "P-WM-10", "P-WM-9"])

    def test_a_row_file_is_a_table_of_its_own_with_links_from_its_directory(self):
        _, fragments, _ = L.split(FIXTURE)
        lines = fragments["P-OV-02.md"].split("\n")
        self.assertEqual(lines[:2], [L.HEADER_LINE, L.SEPARATOR_LINE])
        self.assertEqual(lines[3:], [""])
        self.assertIn("[greeter](../greeter.md)", lines[2])
        self.assertIn("[up](../../tests/x.md#a)", lines[2])
        other = fragments["P-OV-01.md"]
        self.assertIn("(https://example.org/x.md)", other)
        self.assertIn("(#tests-column)", other)
        self.assertIn("`[code](span.md)`", other)
        self.assertIn("(/docs/x.md)", fragments["P-WM-10.md"])
        self.assertIn("![pic](../img/a.png)", fragments["P-WM-10.md"])
        self.assertIn("(<../two words.md>)", fragments["P-WM-9.md"])

    def test_a_link_written_from_the_rows_directory_reaches_the_same_file(self):
        self.assertEqual(L.row_from_fragment("| P-X-1 | [a](P-X-2.md) |"), "| P-X-1 | [a](parity-ledger/P-X-2.md) |")

    def test_the_split_note_sits_at_the_end_of_how_to_update_and_is_not_assembled(self):
        md_text, fragments, order = L.split(FIXTURE)
        how = md_text.index("## How to update")
        self.assertLess(how, md_text.index(L.NOTE_BEGIN), md_text)
        self.assertLess(md_text.index(L.NOTE_END), md_text.index("## v1 qualification check"))
        self.assertNotIn("parity-ledger split note", L.assemble(md_text, fragments, order)[0])

    def test_without_how_to_update_or_at_the_end_of_the_file_it_still_round_trips(self):
        for text in (FIXTURE.replace("## How to update", "## Changing rows"),
                     FIXTURE.split("## v1 qualification check")[0].rstrip("\n") + "\n",
                     FIXTURE.split("\n## Tests column")[0] + "\n"):
            md_text, fragments, order = L.split(text)
            self.assertEqual(L.assemble(md_text, fragments, order)[0], text)

    def test_splitting_the_assembled_ledger_again_changes_nothing(self):
        once = L.split(FIXTURE)
        self.assertEqual(L.split(L.assemble(*once)[0]), once)

    def test_a_ledger_without_the_rows_block_is_read_as_it_stands(self):
        self.assertEqual(L.assemble(FIXTURE, {}, None)[0], FIXTURE)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "ledger.md"
            path.write_text(FIXTURE)
            self.assertEqual(L.read_ledger(ledger=path), FIXTURE)


class Order(unittest.TestCase):
    def test_unlisted_row_files_follow_the_listed_rows_sorted_by_id(self):
        md_text, fragments, order = L.split(FIXTURE)
        new = lambda ident: f"{L.HEADER_LINE}\n{L.SEPARATOR_LINE}\n| {ident} | New | partial | | | |\n"
        fragments["P-AA-10.md"] = new("P-AA-10")
        fragments["P-AA-2.md"] = new("P-AA-2")
        text = L.assemble(md_text, fragments, order)[0]
        ids = [L.row_id(l) for l in text.splitlines() if l.startswith("| P-")]
        self.assertEqual(ids, ["P-OV-02", "P-OV-01", "P-WM-10", "P-WM-9", "P-AA-2", "P-AA-10"])

    def test_without_an_order_file_rows_sort_by_area_then_number(self):
        md_text, fragments, _ = L.split(FIXTURE)
        text = L.assemble(md_text, fragments, None)[0]
        ids = [L.row_id(l) for l in text.splitlines() if l.startswith("| P-")]
        self.assertEqual(ids, ["P-OV-01", "P-OV-02", "P-WM-9", "P-WM-10"])


class Errors(unittest.TestCase):
    def setUp(self):
        self.md_text, self.fragments, self.order = L.split(FIXTURE)

    def assemble_fails(self, message):
        with self.assertRaises(L.LedgerError) as caught:
            L.assemble(self.md_text, self.fragments, self.order)
        self.assertIn(message, str(caught.exception))

    def test_a_row_file_named_for_another_row(self):
        self.fragments["P-OV-03.md"] = self.fragments.pop("P-OV-01.md")
        self.order = self.order.replace("P-OV-01\n", "")
        self.assemble_fails("must be named P-OV-01.md")

    def test_a_row_file_with_two_rows_or_no_header(self):
        self.fragments["P-OV-01.md"] += "| P-OV-07 | Extra | pass | | | |\n"
        self.assemble_fails("exactly one table row")
        self.fragments["P-OV-01.md"] = "| P-OV-01 | No header | pass | | | |\n"
        self.assemble_fails("header line")

    def test_an_order_entry_without_a_row_file(self):
        del self.fragments["P-OV-01.md"]
        self.assemble_fails("lists P-OV-01 with no row file")

    def test_split_refuses_the_prose_file_and_duplicate_ids(self):
        with self.assertRaises(L.LedgerError):
            L.split(self.md_text)
        with self.assertRaises(L.LedgerError):
            L.split(FIXTURE.replace("| P-OV-01 |", "| P-OV-02 |"))

    def test_tuna_ledger_check_reports_a_bad_row_file_without_a_traceback(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.fragments["P-OV-01.md"] += "| P-OV-07 | Extra | pass | | | |\n"
            write_tree(root, self.md_text, self.fragments, self.order)
            (root / "tests").write_text("a: test\n")
            result = subprocess.run([sys.executable, str(LEDGER_CLI), "check", "--ledger", str(root / L.LEDGER),
                                     "--tests", str(root / "tests")], capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 1)
        self.assertIn("docs/parity-ledger/P-OV-01.md: must hold exactly one table row", result.stderr)
        self.assertNotIn("Traceback", result.stderr)


class Tools(unittest.TestCase):
    def test_converter_writes_the_layout_and_reruns_to_the_same_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs").mkdir()
            (root / L.LEDGER).write_text(FIXTURE)
            stale = root / L.ROWS_DIR / "P-GONE-01.md"
            stale.parent.mkdir()
            stale.write_text("old")
            for _ in range(2):
                subprocess.run([str(SPLIT), "--root", str(root)], check=True, capture_output=True)
                self.assertFalse(stale.exists())
                self.assertEqual(L.read_ledger(root), FIXTURE)
                render = subprocess.run([sys.executable, str(LEDGER_CLI), "render", "--ledger", str(root / L.LEDGER)],
                                        check=True, capture_output=True, text=True).stdout
                self.assertEqual(render, FIXTURE)

    def test_read_at_a_revision_in_either_layout_and_port_a_pull_requests_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            git(root, "init", "-q", "-b", "main")
            git(root, "config", "user.email", "t@example.org")
            git(root, "config", "user.name", "t")
            (root / "docs").mkdir()
            (root / L.LEDGER).write_text(FIXTURE)
            git(root, "add", "-A")
            git(root, "commit", "-qm", "single file")
            base = git(root, "rev-parse", "HEAD").strip()
            # A pull request edits one row, adds one after P-OV-01 and edits the prose.
            pr = (FIXTURE.replace("| P-OV-01 | First | partial |", "| P-OV-01 | First | pass |")
                  .replace("\n\n| P-WM-10", "\n| P-OV-05 | Added by the PR | partial | | [g](greeter.md) | — |\n\n| P-WM-10")
                  .replace("Add a row.", "Add a row. Cite a test."))
            (root / L.LEDGER).write_text(pr)
            git(root, "commit", "-qam", "pr")
            head = git(root, "rev-parse", "HEAD").strip()
            # Main, meanwhile, edits another row and is split.
            git(root, "checkout", "-q", base)
            (root / L.LEDGER).write_text(FIXTURE.replace("| P-WM-9 | Numbered below ten |", "| P-WM-9 | Nine |"))
            subprocess.run([str(SPLIT), "--root", str(root)], check=True, capture_output=True)
            git(root, "add", "-A")
            git(root, "commit", "-qm", "split")
            self.assertEqual(L.read_ledger_at(base, root), FIXTURE)
            self.assertEqual(L.read_ledger_at("HEAD", root), L.read_ledger(root))
            result = subprocess.run([str(SPLIT), "--root", str(root), "--port", base, head],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            expected = pr.replace("| P-WM-9 | Numbered below ten |", "| P-WM-9 | Nine |")
            self.assertEqual(L.read_ledger(root), expected)
            self.assertIn("[g](../greeter.md)", (root / L.ROWS_DIR / "P-OV-05.md").read_text())
            # A row both sides changed differently is a conflict.
            git(root, "checkout", "-q", "--", ".")
            git(root, "clean", "-qfd")
            row = root / L.ROWS_DIR / "P-OV-01.md"
            row.write_text(row.read_text().replace("| First |", "| First, on main |"))
            result = subprocess.run([str(SPLIT), "--root", str(root), "--port", base, head],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertIn("conflict in docs/parity-ledger/P-OV-01.md", result.stderr)
            self.assertIn("<<<<<<<", row.read_text())


class Committed(unittest.TestCase):
    def test_the_committed_ledger_is_split_and_stable(self):
        md_text = (ROOT / L.LEDGER).read_text()
        self.assertTrue(L.is_split(md_text))
        text = L.read_ledger(ROOT)
        again_md, fragments, order = L.split(text)
        self.assertEqual(L.assemble(again_md, fragments, order)[0], text)
        rows = ROOT / L.ROWS_DIR
        on_disk = {p.name for p in rows.glob("*.md")}
        self.assertEqual(on_disk, set(fragments))


if __name__ == "__main__":
    unittest.main()
