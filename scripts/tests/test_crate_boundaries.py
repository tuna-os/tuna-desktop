#!/usr/bin/env python3
"""Self-test for scripts/tuna-crate-boundaries (#784): synthetic `cargo metadata`
graphs with and without a forbidden transitive dependency, cargo's per-crate
feature and target resolution, exceptions, rule validation and CI wiring."""
import datetime
import importlib.machinery
import importlib.util
import io
import json
import tempfile
import textwrap
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-crate-boundaries"
_loader = importlib.machinery.SourceFileLoader("tuna_crate_boundaries", str(SCRIPT))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
B = importlib.util.module_from_spec(_spec)
_loader.exec_module(B)

LINUX = ("x86_64-unknown-linux-gnu",
         {("unix", None), ("target_os", "linux"), ("target_arch", "x86_64")})


def dep(name, kind=None, optional=False, features=(), default=True, target=None, rename=None):
    return {"name": name, "kind": kind, "optional": optional, "features": list(features),
            "uses_default_features": default, "target": target, "rename": rename, "req": "*"}


class Metadata:
    """A tiny `cargo metadata --format-version 1` document."""

    def __init__(self):
        self.packages = {}
        self.members = []

    def package(self, name, deps=(), features=None, member=False):
        self.packages[name] = {"name": name, "deps": list(deps), "features": features or {}}
        if member:
            self.members.append(name)
        return self

    def build(self):
        def pid(name):
            return f"path+file:///w/{name}#{name}@1.0.0"
        packages, nodes = [], []
        for name, spec in self.packages.items():
            packages.append({"id": pid(name), "name": name, "version": "1.0.0",
                             "dependencies": spec["deps"], "features": spec["features"]})
            resolved = {}
            for d in spec["deps"]:
                key = (d["name"], d["rename"])
                entry = resolved.setdefault(key, {
                    "name": (d["rename"] or d["name"]).replace("-", "_"),
                    "pkg": pid(d["name"]), "dep_kinds": []})
                entry["dep_kinds"].append({"kind": d["kind"], "target": d["target"]})
            nodes.append({"id": pid(name), "deps": list(resolved.values())})
        return {"packages": packages, "resolve": {"nodes": nodes},
                "workspace_members": [pid(name) for name in self.members]}


def rule(crates, forbid, name="layer", reason="Because the layering says so.", **extra):
    out = {"name": name, "crates": crates, "forbid": forbid, "allow": [], "features": "all",
           "reason": reason}
    out.update(extra)
    return out


def exception(crate, dependency, issue="https://github.com/tuna-os/tuna-desktop/issues/1"):
    return {"crate": crate, "dependency": dependency, "recorded": datetime.date(2026, 11, 29),
            "issue": issue, "reason": "Tracked."}


def run(meta, rules, exceptions=(), platform=LINUX):
    return B.check(meta.build(), platform, rules, list(exceptions))


class Violations(unittest.TestCase):
    def test_a_transitive_forbidden_dependency_fails_with_its_path_and_reason(self):
        meta = (Metadata()
                .package("tuna-output", [dep("serde"), dep("helper")], member=True)
                .package("serde").package("helper", [dep("wayland-client")])
                .package("wayland-client", [dep("wayland-sys")]).package("wayland-sys"))
        violations, notices, errors = run(meta, [rule(["tuna-output"], ["wayland-*"],
                                                      reason="Neutral: no Wayland.")])
        self.assertEqual(errors, [])
        self.assertEqual(notices, [])
        # wayland-sys sits behind wayland-client, so only the first is reported.
        self.assertEqual(len(violations), 1)
        self.assertIn("tuna-output (all features) must not depend on wayland-client [rule 'layer']",
                      violations[0])
        self.assertIn("path:   tuna-output -> helper 1.0.0 -> wayland-client 1.0.0", violations[0])
        self.assertIn("reason: Neutral: no Wayland.", violations[0])

    def test_a_clean_graph_passes(self):
        meta = (Metadata().package("tuna-output", [dep("serde")], member=True)
                .package("serde").package("wayland-client"))
        self.assertEqual(run(meta, [rule(["tuna-output"], ["wayland-*"])]), ([], [], []))

    def test_allow_carves_out_of_forbid(self):
        meta = (Metadata().package("tuna-backlight", [dep("tuna-output")], member=True)
                .package("tuna-output", member=True))
        rules = [rule(["tuna-backlight", "tuna-output"], ["tuna-*"], allow=["tuna-output"])]
        self.assertEqual(run(meta, rules)[0], [])
        rules[0]["allow"] = []
        self.assertIn("must not depend on tuna-output", run(meta, rules)[0][0])

    def test_build_edges_are_followed_and_marked(self):
        meta = (Metadata().package("a", [dep("gen", kind="build")], member=True)
                .package("gen", [dep("gtk4")]).package("gtk4"))
        violations = run(meta, [rule(["a"], ["gtk4"])])[0]
        self.assertIn("path:   a -[build]-> gen 1.0.0 -> gtk4 1.0.0", violations[0])

    def test_dev_dependencies_are_not_followed(self):
        meta = (Metadata().package("a", [dep("smithay", kind="dev")], member=True)
                .package("smithay"))
        self.assertEqual(run(meta, [rule(["a"], ["smithay"])])[0], [])


class Features(unittest.TestCase):
    def meta(self):
        # schema has an opt-in gio adapter; shell turns it on, decoder does not.
        return (Metadata()
                .package("schema", [dep("gio", optional=True)], {"gio": ["dep:gio"]}, member=True)
                .package("decoder", [dep("schema")], member=True)
                .package("shell", [dep("schema", features=["gio"])], member=True)
                .package("gio"))

    def test_a_feature_another_crate_enables_does_not_leak_into_this_one(self):
        rules = [rule(["decoder", "shell"], ["gio"]), rule(["schema"], ["x"], name="wire")]
        violations = run(self.meta(), rules)[0]
        self.assertEqual(len(violations), 1)
        self.assertIn("shell (all features) must not depend on gio", violations[0])
        self.assertIn("path:   shell -> schema 1.0.0 -> gio 1.0.0", violations[0])

    def test_all_features_covers_the_root_s_own_adapters_default_does_not(self):
        meta = self.meta()
        others = rule(["decoder", "shell"], ["x"], name="others")
        self.assertIn("schema (all features) must not depend on gio",
                      run(meta, [rule(["schema"], ["gio"]), others])[0][0])
        default = rule(["schema"], ["gio"], features="default")
        self.assertEqual(run(meta, [default, others])[0], [])
        meta.packages["schema"]["features"]["default"] = ["gio"]
        self.assertIn("schema (default features) must not depend on gio",
                      run(meta, [default, others])[0][0])

    def test_dependency_feature_syntax_and_weak_features(self):
        meta = (Metadata()
                .package("a", [dep("b", features=["x"])], member=True)
                .package("b", [dep("c", optional=True), dep("d", optional=True)],
                         {"x": ["c/gtk", "d?/gtk"], "c": ["dep:c"], "d": ["dep:d"]})
                .package("c", [dep("gtk4", optional=True)], {"gtk": ["dep:gtk4"]})
                .package("d", [dep("adw", optional=True)], {"gtk": ["dep:adw"]})
                .package("gtk4").package("adw"))
        violations = run(meta, [rule(["a"], ["gtk4", "adw"])])[0]
        # c/gtk activates c; the weak d?/gtk does not activate d.
        self.assertEqual(len(violations), 1)
        self.assertIn("path:   a -> b 1.0.0 -> c 1.0.0 -> gtk4 1.0.0", violations[0])
        meta.packages["b"]["features"]["x"].append("d")
        self.assertEqual(len(run(meta, [rule(["a"], ["gtk4", "adw"])])[0]), 2)

    def test_default_features_off_are_honoured(self):
        meta = (Metadata()
                .package("a", [dep("b", default=False)], member=True)
                .package("b", [dep("zbus", optional=True)], {"default": ["zbus"], "zbus": ["dep:zbus"]})
                .package("zbus"))
        self.assertEqual(run(meta, [rule(["a"], ["zbus"])])[0], [])
        meta.packages["a"]["deps"] = [dep("b")]
        self.assertEqual(len(run(meta, [rule(["a"], ["zbus"])])[0]), 1)


class Targets(unittest.TestCase):
    def test_only_dependencies_for_the_host_are_followed(self):
        meta = (Metadata()
                .package("a", [dep("winapi", target="cfg(windows)"),
                               dep("wayland-client", target='cfg(all(unix, not(target_os = "macos")))'),
                               dep("wasm-bindgen", target="wasm32-unknown-unknown")], member=True)
                .package("winapi").package("wayland-client").package("wasm-bindgen"))
        violations = run(meta, [rule(["a"], ["winapi", "wayland-client", "wasm-bindgen"])])[0]
        self.assertEqual(len(violations), 1)
        self.assertIn("must not depend on wayland-client", violations[0])

    def test_cfg_expressions(self):
        cases = {
            None: True,
            "x86_64-unknown-linux-gnu": True,
            "aarch64-unknown-linux-gnu": False,
            "cfg(unix)": True,
            "cfg(windows)": False,
            'cfg(target_os = "linux")': True,
            'cfg(any(windows, target_arch = "wasm32"))': False,
            'cfg(all(unix, not(any(target_os = "macos", custom_flag))))': True,
            "cfg(not(unix))": False,
        }
        for spec, expected in cases.items():
            self.assertEqual(B.target_applies(spec, LINUX), expected, spec)
        with self.assertRaises(ValueError):
            B.target_applies("cfg(all(unix)", LINUX)


class Exceptions(unittest.TestCase):
    def meta(self):
        return (Metadata().package("tuna-wallpaper", [dep("tuna-shell-control")], member=True)
                .package("tuna-shell-control", [dep("postcard")], member=True)
                .package("postcard"))

    def rules(self):
        return [rule(["tuna-wallpaper"], ["tuna-shell-control", "postcard"]),
                rule(["tuna-shell-control"], ["gtk4"], name="wire")]

    def test_a_recorded_exception_excuses_its_violation_and_is_announced(self):
        violations, notices, errors = run(self.meta(), self.rules(),
                                          [exception("tuna-wallpaper", "tuna-shell-control")])
        self.assertEqual((violations, errors), ([], []))
        self.assertEqual(len(notices), 1)
        self.assertIn("allowed since 2026-11-29, https://github.com/tuna-os/tuna-desktop/issues/1",
                      notices[0])

    def test_a_stale_exception_fails(self):
        violations = run(self.meta(), self.rules(), [exception("tuna-wallpaper", "tuna-shell-control"),
                                                     exception("tuna-wallpaper", "zbus")])[0]
        self.assertEqual(len(violations), 1)
        self.assertIn("exception tuna-wallpaper -> zbus", violations[0])
        self.assertIn("matches no violation", violations[0])


class Rules(unittest.TestCase):
    def load(self, text):
        with tempfile.NamedTemporaryFile("w", suffix=".toml", delete=False) as handle:
            handle.write(textwrap.dedent(text))
        self.addCleanup(Path(handle.name).unlink)
        return B.load_rules(handle.name)

    def test_families_expand_and_defaults_apply(self):
        rules, exceptions = self.load("""
            [families]
            gtk = ["gtk4", "gdk4-*"]
            [[rule]]
            name = "neutral"
            crates = ["a"]
            forbid = ["@gtk", "zbus"]
            reason = "No toolkit."
            [[exception]]
            crate = "a"
            dependency = "zbus"
            recorded = 2026-11-29
            issue = "https://github.com/tuna-os/tuna-desktop/issues/2"
            reason = "Tracked."
            """)
        self.assertEqual(rules[0]["forbid"], ["gtk4", "gdk4-*", "zbus"])
        self.assertEqual((rules[0]["allow"], rules[0]["features"]), ([], "all"))
        self.assertEqual(exceptions[0]["recorded"], datetime.date(2026, 11, 29))

    def test_malformed_rules_are_rejected(self):
        base = '[[rule]]\nname = "r"\ncrates = ["a"]\nforbid = ["x"]\nreason = "why"\n'
        bad = {
            "unknown family": base.replace('["x"]', '["@nope"]'),
            "no reason": base.replace('reason = "why"\n', ""),
            "bad feature set": base + 'features = "some"\n',
            "unknown key": base + 'forbids = ["y"]\n',
            "undated exception": base + '[[exception]]\ncrate = "a"\ndependency = "x"\n'
                                        'recorded = "soon"\nissue = "https://github.com/x/y/issues/1"\n'
                                        'reason = "r"\n',
            "exception without issue": base + '[[exception]]\ncrate = "a"\ndependency = "x"\n'
                                              'recorded = 2026-11-29\nreason = "r"\n',
        }
        for label, text in bad.items():
            with self.subTest(label), self.assertRaises(B.ConfigError):
                self.load(text)

    def test_every_member_needs_a_rule_and_rules_name_members(self):
        meta = Metadata().package("a", member=True).package("b", member=True)
        errors = run(meta, [rule(["a", "c"], ["x"])])[2]
        self.assertEqual(len(errors), 2)
        self.assertIn("'c', not a workspace member", errors[0])
        self.assertIn("workspace member 'b' is in no rule", errors[1])

    def test_the_repository_rules_load(self):
        rules, exceptions = B.load_rules(B.RULES)
        self.assertTrue(rules)
        for item in exceptions:
            self.assertRegex(item["issue"], r"^https://github\.com/tuna-os/tuna-desktop/issues/\d+$")


class Cli(unittest.TestCase):
    def main(self, meta, rules_text):
        with tempfile.TemporaryDirectory() as tmp:
            rules = Path(tmp, "rules.toml")
            rules.write_text(textwrap.dedent(rules_text))
            metadata = Path(tmp, "metadata.json")
            metadata.write_text(json.dumps(meta.build()))
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                status = B.main(["--rules", str(rules), "--metadata", str(metadata)])
            return status, out.getvalue(), err.getvalue()

    RULES = """
        [[rule]]
        name = "neutral"
        crates = ["tuna-output"]
        forbid = ["gtk4"]
        reason = "No toolkit."
        """

    def test_exit_status_and_messages(self):
        clean = Metadata().package("tuna-output", member=True)
        self.assertEqual(self.main(clean, self.RULES)[0], 0)
        dirty = (Metadata().package("tuna-output", [dep("x")], member=True)
                 .package("x", [dep("gtk4")]).package("gtk4"))
        status, out, err = self.main(dirty, self.RULES)
        self.assertEqual(status, 1)
        self.assertIn("path:   tuna-output -> x 1.0.0 -> gtk4 1.0.0", err)
        self.assertIn("1 violation(s)", out)
        status, _, err = self.main(clean, self.RULES.replace('["gtk4"]', '["@gtk"]'))
        self.assertEqual(status, 2)
        self.assertIn("unknown family @gtk", err)


class Wiring(unittest.TestCase):
    def test_check_job_runs_the_checker_and_this_test(self):
        jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]
        steps = jobs["check-lint"]["steps"] + jobs["check-scripts"]["steps"]
        runs = [step.get("run", "").strip() for step in steps]
        self.assertIn("python3 scripts/tests/test_crate_boundaries.py", runs)
        self.assertIn("scripts/tuna-crate-boundaries", runs)
        # cargo metadata needs the toolchain, and nothing slower may precede it.
        toolchain = next(i for i, step in enumerate(steps)
                         if step.get("run") == "rustup toolchain install --no-self-update")
        checker = runs.index("scripts/tuna-crate-boundaries")
        self.assertLess(toolchain, checker)
        self.assertFalse(any(run.startswith("cargo ") for run in runs[:checker]))

    def test_just_check_runs_the_checker(self):
        text = (ROOT / "justfile").read_text()
        self.assertIn("scripts/tuna-crate-boundaries", text)
        self.assertRegex(text, r"(?m)^check:.*\bcrate-boundaries\b")


if __name__ == "__main__":
    unittest.main()
