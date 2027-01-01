#!/usr/bin/env python3
"""Ledger validation cannot declare an empty or partially qualified v1."""
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-ledger"
MOVE = ROOT / "scripts/tuna-ledger-move"
sys.path.insert(0, str(ROOT / "scripts/lib"))
import parity_ledger  # noqa: E402

HEADER = ("| ID | GNOME 51 behavior | Tuna Desktop status | Tests | Evidence / notes | Deviation and owner |\n"
          "|---|---|---|---|---|---|\n")


def row_text(status="pass", refs="proof:G-TEST", ident="P-TEST", behavior="A real behavior",
             evidence="evidence", owner="—"):
    tests = "".join(f"- {ref.strip()}\n" for ref in refs.split(",") if ref.strip())
    return (f"# {ident}\n\n**Behavior:** {behavior}\n\n**Status:** {status}\n\n**Owner:** {owner}\n\n"
            f"**Tests:**\n\n{tests}\n**Evidence:**\n\n{evidence}\n")


class LedgerQualification(unittest.TestCase):
    def check(self, *rows, complete=False, assertions="G-TEST pass test\n", extra=(), name="P-TEST",
              runa=True):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "parity").mkdir()
            for text in rows:
                (root / "parity" / f"{name}.md").write_text(text)
            (root / "tests").write_text("module::exists: test\n")
            (root / "runa-tests").write_text("shared::rules::runa_has_it: test\n")
            (root / "assertions").write_text(assertions)
            argv = [sys.executable, str(SCRIPT), "check", "--ledger", str(root / "parity"),
                    "--tests", str(root / "tests"), "--assertions", str(root / "assertions")]
            if runa:
                argv += ["--runa-tests", str(root / "runa-tests")]
            for index, text in enumerate(extra):
                (root / f"extra-{index}").write_text(text)
                argv += ["--assertions", str(root / f"extra-{index}")]
            if complete:
                argv.append("--require-complete")
            return subprocess.run(argv, capture_output=True, text=True, timeout=60)

    def row(self, *args, **fields):
        return row_text(*args, **fields)

    def assert_rejected(self, text, message, **options):
        for complete in (False, True):
            result = self.check(text, complete=complete, **options)
            self.assertEqual(result.returncode, 1, text)
            self.assertIn(message, result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def test_a_malformed_row_file_reports_the_line_without_traceback(self):
        good = self.row()
        self.assert_rejected(good.replace("**Behavior:**", "**Behaviour:**"), "P-TEST.md:3: ")
        self.assert_rejected(good.replace("**Owner:** —\n", ""), "P-TEST.md: no Owner field")
        # What a badly resolved merge leaves behind.
        self.assert_rejected(good.replace("**Status:** pass\n", "**Status:** pass\n**Status:** partial\n"),
                             "P-TEST.md:6: repeats the Status field")
        self.assert_rejected(good + "<<<<<<< HEAD\nmore\n", "P-TEST.md:16: merge conflict marker")
        self.assert_rejected(good.replace("- proof:G-TEST", "- proof:G-TEST, cargo:exists"), "one test per line")
        self.assert_rejected(good, "the file must be named after its ID", name="P-OTHER")

    def test_a_missing_ledger_directory_is_never_success(self):
        result = subprocess.run([sys.executable, str(SCRIPT), "check", "--ledger", "/nonexistent/parity",
                                 "--tests", "/dev/null"], capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 1)
        self.assertIn("no capability rows", result.stderr)

    def test_empty_ledger_is_never_success(self):
        for complete in (False, True):
            result = self.check(complete=complete)
            self.assertEqual(result.returncode, 1)
            self.assertIn("no capability rows", result.stderr)

    def test_typo_or_empty_status_is_rejected(self):
        for status in ("passing", "", "unknown", "green"):
            self.assertEqual(self.check(self.row(status)).returncode, 1)

    def test_blank_id_or_behavior_is_rejected(self):
        self.assertEqual(self.check(self.row(ident="")).returncode, 1)
        self.assertEqual(self.check(self.row(behavior="")).returncode, 1)

    def test_v1_rejects_partial_missing_deviation_untested_and_nested_pass(self):
        for status in ("partial", "missing", "deviation", "untested", "pass (nested)"):
            result = self.check(self.row(status), complete=True)
            self.assertEqual(result.returncode, 1, status)
            self.assertIn("v1 requires pass or an approved deviation", result.stderr)

    def approved(self, value="James, 2026-12-31", **fields):
        fields.setdefault("status", "deviation")
        return self.row(**fields).replace("**Tests:**", f"**Approved:** {value}\n\n**Tests:**")

    def test_v1_accepts_a_deviation_the_owner_approved(self):
        result = self.check(self.approved(), complete=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        # Approval does not stand in for the tests.
        self.assertEqual(self.check(self.approved(), complete=True, assertions="G-TEST fail test\n").returncode, 1)
        self.assert_rejected(self.approved(refs=""), "approved deviation cites no test")

    def test_only_the_owner_approves_and_only_a_deviation(self):
        for value in ("", "yes", "Claude, 2026-12-31", "James", "not James, 2026-12-31"):
            self.assert_rejected(self.approved(value), "Approved must read")
        for status in ("pass", "pass (nested)", "partial", "missing", "untested"):
            self.assert_rejected(self.approved(status=status), "only a deviation row can be approved")

    def test_incremental_check_still_accepts_known_incomplete_states(self):
        for status in ("partial", "missing", "deviation", "untested", "pass (nested)"):
            self.assertEqual(self.check(self.row(status)).returncode, 0, status)

    def test_all_unqualified_pass_rows_still_need_real_passing_proof(self):
        result = self.check(self.row(), complete=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.check(self.row(), complete=True, assertions="G-TEST fail test\n").returncode, 1)
        self.assertEqual(self.check(self.row(refs=""), complete=True).returncode, 1)
        self.assertEqual(self.check(self.row(refs="cargo:gone"), complete=True).returncode, 1)

    def test_runas_tests_and_the_workspaces_do_not_stand_in_for_each_other(self):
        for ref in ("runa:runa_has_it", "runa:shared::rules::runa_has_it", "cargo:exists"):
            self.assertEqual(self.check(self.row(refs=ref), complete=True).returncode, 0, ref)
        self.assert_rejected(self.row(refs="runa:exists"), "P-TEST: Runa test 'exists' does not exist")
        self.assert_rejected(self.row(refs="cargo:runa_has_it"), "P-TEST: cargo test 'runa_has_it' does not exist")
        # A list that was never handed over proves nothing.
        self.assert_rejected(self.row(refs="runa:runa_has_it"), "does not exist", runa=False)

    def test_a_citation_passes_only_with_the_lane_file_that_records_it(self):
        # A partial row's citations are checked too: a gate recorded only by
        # another lane's assertions.txt (a VM leg: marlin-vm's lifecycle,
        # marlin-vm-autotz) fails until that file is an input.
        row = self.row(status="partial", refs="proof:G-TEST, proof:V-ORCA-NATIVE-KEYBOARD")
        withheld = self.check(row)
        self.assertEqual(withheld.returncode, 1)
        self.assertIn("P-TEST: proof assertion 'V-ORCA-NATIVE-KEYBOARD' did not pass", withheld.stderr)
        fed = self.check(row, extra=["V-ORCA-NATIVE-KEYBOARD pass spoken command\n"])
        self.assertEqual(fed.returncode, 0, fed.stderr)
        # A failure in any input wins over a pass in another.
        self.assertEqual(self.check(row, extra=["V-ORCA-NATIVE-KEYBOARD pass a\n",
                                                "V-ORCA-NATIVE-KEYBOARD fail b\n"]).returncode, 1)


def git(root, *argv, check=True):
    return subprocess.run(["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                           "-c", "commit.gpgsign=false", *argv], check=check, capture_output=True, text=True)


class Repository(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "docs").mkdir()
        git(self.root, "init", "-q", "-b", "main")

    def commit(self, **files):
        for name, text in files.items():
            path = self.root / "docs" / {"page": "parity-ledger.md"}.get(name, f"parity/{name.replace('_', '-')}.md")
            path.parent.mkdir(exist_ok=True)
            path.write_text(text)
        git(self.root, "add", "-A")
        git(self.root, "commit", "-qm", "edit")

    def move(self, *argv):
        return subprocess.run([sys.executable, str(MOVE), "--root", str(self.root), *argv],
                              capture_output=True, text=True, timeout=60)

    def row_file(self, ident="P-A-01"):
        return self.root / f"docs/parity/{ident}.md"


class ParallelEdits(Repository):
    def test_two_branches_add_evidence_to_one_row_without_a_conflict(self):
        # The point of one file per row (#2292): each branch adds its own
        # citation and sentence to a different part of the same row.
        base = row_text(ident="P-A-01", refs="proof:G-ONE, proof:G-TWO, proof:G-THREE",
                        evidence="First.\nSecond.\nThird.")
        self.commit(P_A_01=base)
        for branch, ref, sentence in (("left", "- proof:G-ONE\n", "First.\n"),
                                      ("right", "- proof:G-THREE\n", "Third.\n")):
            git(self.root, "checkout", "-qb", branch, "main")
            self.commit(P_A_01=base.replace(ref, f"{ref}- cargo:{branch}\n")
                        .replace(sentence, f"{sentence}Added by {branch}.\n"))
        merged = git(self.root, "merge", "--no-edit", "left", check=False)
        self.assertEqual(merged.returncode, 0, merged.stdout + merged.stderr)
        (row,), errors = parity_ledger.load(self.root / "docs/parity")
        self.assertEqual(errors, [])
        self.assertEqual(row["tests"], ["proof:G-ONE", "cargo:left", "proof:G-TWO", "proof:G-THREE", "cargo:right"])
        self.assertEqual(row["evidence"], "First. Added by left. Second. Third. Added by right.")


OLD_ROW = ("| P-A-01 | Does `a` | partial | proof:G-ONE, cargo:two | One thing (x; y), e.g. This; see "
           "[notes](notes.md#a) and `a; b`. Two. [Three](../tests/t.md) | Owner; #1 |\n")
OTHER_ROW = "| P-A-02 | Does b | pass | proof:G-B | B. | — |\n"


def page(*rows):
    # Blank lines between rows, as the old table had.
    return "# Parity ledger\n\n" + HEADER + "\n".join(rows) + "\n## How to update\n"


class Move(Repository):
    def moved_main(self):
        """main: a table, a `work` branch cut from it, then the move."""
        self.commit(page=page(OLD_ROW, OTHER_ROW))
        git(self.root, "branch", "work")
        result = self.move("split")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.commit(page="# Parity ledger\n\nRows are files.\n")

    def test_split_puts_a_clause_on_each_line_and_rebuilds_the_same_table(self):
        self.moved_main()
        text = self.row_file().read_text()
        self.assertIn("**Status:** partial\n", text)
        self.assertIn("**Owner:** Owner; #1\n", text)
        self.assertIn("- proof:G-ONE\n- cargo:two\n", text)
        # Links resolve from docs/parity/, and code and parentheses stay whole.
        self.assertTrue(text.endswith("**Evidence:**\n\nOne thing (x; y), e.g. This;\n"
                                      "see [notes](../notes.md#a) and `a; b`.\nTwo.\n[Three](../../tests/t.md)\n"), text)
        self.assertEqual(self.move("verify", "work").returncode, 0)
        table = subprocess.run([sys.executable, str(SCRIPT), "table", "--ledger", str(self.root / "docs/parity")],
                               capture_output=True, text=True, timeout=60, check=True).stdout
        self.assertEqual(table, HEADER + OLD_ROW + OTHER_ROW)

    def test_verify_names_a_row_that_differs(self):
        self.moved_main()
        self.row_file().write_text(self.row_file().read_text().replace("Two.", "2."))
        result = self.move("verify", "work")
        self.assertEqual(result.returncode, 1)
        self.assertIn("P-A-01: Evidence / notes differs", result.stderr)

    def test_a_row_the_parser_cannot_place_fails_the_move(self):
        self.commit(page=page(OLD_ROW).replace("How to update", "Later\n\n| P-A-09 | short | row |"))
        result = self.move("split")
        self.assertEqual(result.returncode, 1)
        self.assertIn("3 cells", result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_branch_carries_table_edits_into_the_row_files(self):
        self.moved_main()
        # main has moved on in the same row since.
        self.commit(P_A_01=self.row_file().read_text().replace("Two.\n", "Two.\nFrom main.\n"))
        git(self.root, "checkout", "-q", "work")
        self.commit(page=page(OLD_ROW.replace("cargo:two", "cargo:two, cargo:mine").replace("One thing", "Mine. One thing"),
                              OTHER_ROW, "| P-A-03 | New | untested |  | — | #3 |\n"))
        self.assertNotEqual(git(self.root, "merge", "main", check=False).returncode, 0)
        result = self.move("branch", "--onto", "main")
        self.assertEqual(result.returncode, 0, result.stderr)
        rows, errors = parity_ledger.load(self.root / "docs/parity")
        self.assertEqual(errors, [])
        self.assertEqual([r["id"] for r in rows], ["P-A-01", "P-A-02", "P-A-03"])
        self.assertEqual(rows[0]["tests"], ["proof:G-ONE", "cargo:two", "cargo:mine"])
        self.assertTrue(rows[0]["evidence"].startswith("Mine. One thing"))
        self.assertIn("Two. From main.", rows[0]["evidence"])
        self.assertEqual((self.root / "docs/parity-ledger.md").read_text(), "# Parity ledger\n\nRows are files.\n")
        self.assertEqual(git(self.root, "diff", "--name-only", "--diff-filter=U").stdout, "")

    def test_branch_reports_a_real_conflict(self):
        self.moved_main()
        self.commit(P_A_01=self.row_file().read_text().replace("Two.", "Two, by main."))
        git(self.root, "checkout", "-q", "work")
        self.commit(page=page(OLD_ROW.replace("Two.", "Two, by work."), OTHER_ROW))
        git(self.root, "merge", "main", check=False)
        result = self.move("branch", "--onto", "main")
        self.assertEqual(result.returncode, 1)
        self.assertIn("docs/parity/P-A-01.md: conflict", result.stderr)
        self.assertIn("<<<<<<<", self.row_file().read_text())


class CommittedLedger(unittest.TestCase):
    def test_every_row_file_is_valid_and_no_table_is_committed(self):
        rows, errors = parity_ledger.load(ROOT / "docs/parity")
        self.assertEqual(errors, [])
        self.assertGreater(len(rows), 100)
        self.assertEqual(parity_ledger.parse_table((ROOT / "docs/parity-ledger.md").read_text()), [])

    def test_every_suspend_gate_the_hardware_page_relies_on_is_cited(self):
        """#1416: a gate named only in prose is never required by `tuna-ledger check`."""
        page = (ROOT / "docs/suspend-resume-hardware.md").read_text()
        proven = page.split("## What is already proven\n", 1)[1].split("\n## ", 1)[0]
        gates = set(re.findall(r"`(V-[A-Z0-9-]+)`", proven))
        self.assertIn("V-SUSPEND-LOCKED-FRAME", gates)
        rows, _ = parity_ledger.load(ROOT / "docs/parity")
        cited = {ref for row in rows for ref in row["tests"]}
        self.assertEqual(sorted(gate for gate in gates if f"proof:{gate}" not in cited), [])

    def test_every_cited_unit_test_is_in_the_tree(self):
        """parity-ledger runs only on main, after every lane: a renamed test would break it there."""
        def names(*roots):
            found = set()
            for root in roots:
                for path in (ROOT / root).rglob("*.rs"):
                    found.update(re.findall(r"\bfn\s+(\w+)", path.read_text(encoding="utf-8", errors="replace")))
            return found
        # Runa builds in the files of crates/shell-common/src, with their tests.
        known = {"cargo": names("crates"), "runa": names("runa/src", "crates/shell-common/src")}
        rows, _ = parity_ledger.load(ROOT / "docs/parity")
        cited = [(row["id"], *ref.split(":", 1)) for row in rows for ref in row["tests"]]
        self.assertEqual([f"{row}: {kind}:{name}" for row, kind, name in cited
                          if kind in known and name.rsplit("::", 1)[-1] not in known[kind]], [])

    def test_living_docs_link_row_files_not_the_page(self):
        """A reference that names a row must lead to its file: the page holds no row."""
        listed = subprocess.run(["git", "-C", str(ROOT), "ls-files", "-z", "--", "*.md", "*.rs"],
                                check=True, capture_output=True, text=True).stdout
        history = (".spektacular/", "docs/releases/", "docs/reviews/", "docs/parity-ledger.md")
        # "P-ST-05 in [the ledger](parity-ledger.md)", "`docs/parity-ledger.md`: row P-DS-01",
        # "[ledger P-SY-05](parity-ledger.md)": the row and the page a few words apart.
        ident = r"\bP-[A-Z]+-[A-Z0-9]+"
        page = r"(?:\[[^\]]*\]\([^)\s]*parity-ledger\.md\)|parity-ledger\.md)"
        words = r"[^.;|]{0,40}?"
        named = re.compile(rf"{ident}{words}{page}|{page}\W{{0,4}}(?:rows?\s+)?`?{ident}")
        stale = []
        for name in filter(None, listed.split("\0")):
            path = ROOT / name
            if name.startswith(history) or not path.is_file():
                continue
            text = path.read_text(encoding="utf-8", errors="replace")
            stale += [f"{name}:{text.count(chr(10), 0, match.start()) + 1}: {' '.join(match[0].split())}"
                      for match in named.finditer(text)]
        self.assertEqual(stale, [], "link docs/parity/<ID>.md instead")


if __name__ == "__main__":
    unittest.main()
