"""G-RESTORE-LOGIN-TIME's verdict (scripts/tuna-restore-login-time-proof)."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import restore_login_time as gate  # noqa: E402

SAVED = {f"app{i}": [i, 40, 420, 300] for i in range(10)}


def receipt():
    return {"saved": dict(SAVED),
            "logins": {"nothing_saved": {"usable_seconds": 1.0},
                       "ten_apps": {"usable_seconds": 1.2, "tenth_window_seconds": 7.0,
                                    "windows": dict(SAVED)}}}


class Verdict(unittest.TestCase):
    def test_a_complete_run_passes(self):
        self.assertEqual(gate.problems(receipt()), [])

    def test_a_missing_or_misplaced_window_fails(self):
        for change in (lambda w: w.pop("app9"), lambda w: w.update(app3=[0, 0, 420, 300])):
            run = receipt()
            change(run["logins"]["ten_apps"]["windows"])
            self.assertTrue(gate.problems(run))

    def test_fewer_than_ten_saved_apps_fails(self):
        run = receipt()
        del run["saved"]["app9"]
        del run["logins"]["ten_apps"]["windows"]["app9"]
        self.assertTrue(gate.problems(run))

    def test_a_time_that_is_not_recorded_fails(self):
        for login, key in (("nothing_saved", "usable_seconds"), ("ten_apps", "usable_seconds"),
                           ("ten_apps", "tenth_window_seconds")):
            run = receipt()
            del run["logins"][login][key]
            self.assertTrue(gate.problems(run), f"{login} {key}")
        self.assertTrue(gate.problems({}))


if __name__ == "__main__":
    unittest.main()
