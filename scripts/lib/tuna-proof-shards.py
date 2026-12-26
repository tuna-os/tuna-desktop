#!/usr/bin/env python3
"""tuna-proof-shards — merge sharded proof artifacts and prove nothing was dropped.

CI runs the long GTK proofs as parallel shard jobs (`gtk-shell-shard`,
`journey-shard`; scripts/tuna-gtk-shell-proof --shard N). Their aggregator
jobs merge the shards' artifacts back into the layout the single job used
to upload, then check that together the shards passed exactly the gates a
full unsharded run passes:

  manifest ARTIFACT=DIR...
      Print the manifest of a full unsharded run: one line per
      "ARTIFACT<TAB>ASSERTIONS FILE<TAB>GATE" passed in any assertions.txt
      under each DIR. scripts/lib/tuna-proof-shards.manifest is this
      output for the gtk-shell, journey-shots and tuna-deb-installed-proof
      artifacts of a green run (docs/testing.md says how to regenerate it).
  merge --out DIR [NAME=]SHARD_DIR...
      Copy every shard's tree into DIR. A path only one shard wrote keeps
      its place; assertions.txt files at the same path are concatenated in
      shard order; any other path several shards wrote with different
      bytes (each session's nested.log, its settings) is kept once per
      shard, under DIR/shards/NAME/ (NAME defaults to the shard
      directory's name), and never at its old place.
  check --manifest FILE ARTIFACT=DIR...
      Fail, listing the difference, unless the (assertions file, gate)
      pairs passed under the DIRs are exactly the manifest's lines for
      those artifacts, and no assertions file records a failure.
  names --manifest FILE --elsewhere FILE [--root DIR]
      The pull request's cheap half of `check`, which needs no run: fail if a
      script under DIR/scripts, or a proof job of DIR's ci.yml, names a gate
      that has no manifest line, and print the line to add. --elsewhere lists
      the scripts (paths under DIR, or globs of them) and the gates that never
      reach these artifacts.
"""
import argparse
import collections
import fnmatch
import re
import shutil
import sys
from pathlib import Path


def assertion_files(root):
    return sorted(path for path in root.rglob("assertions.txt") if path.is_file())


def passed(root, artifact):
    """(artifact, relative file, gate) for every pass line; failure lines."""
    gates, failures = set(), []
    for path in assertion_files(root):
        rel = path.relative_to(root).as_posix()
        for number, line in enumerate(path.read_text(errors="replace").splitlines(), 1):
            fields = line.split(maxsplit=2)
            if not fields:
                continue
            if len(fields) >= 2 and fields[1] == "pass":
                gates.add((artifact, rel, fields[0]))
            else:
                failures.append(f"{artifact}/{rel}:{number}: {line}")
    return gates, failures


def artifact_args(values):
    pairs = []
    for value in values:
        name, sep, directory = value.partition("=")
        if not sep or not name or not directory:
            raise SystemExit(f"tuna-proof-shards: expected ARTIFACT=DIR, not {value!r}")
        root = Path(directory)
        if not root.is_dir():
            raise SystemExit(f"tuna-proof-shards: {name}: {root} is not a directory")
        pairs.append((name, root))
    return pairs


def read_manifest(path):
    entries = set()
    for number, line in enumerate(Path(path).read_text().splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        fields = line.split("\t")
        if len(fields) != 3 or not all(fields):
            raise SystemExit(f"tuna-proof-shards: {path}:{number}: expected ARTIFACT<TAB>FILE<TAB>GATE")
        entries.add(tuple(fields))
    return entries


GATE = r"[A-Z][A-Z0-9]*(?:-[A-Z0-9]+)+"
# A name starts after anything but a word, or after the "\n" of an assertions
# file written as one string, and is whole: one built with a variable is skipped.
START = r"(?:(?<=\\n)|(?<![\w${}-]))"
END = r"(?![\w${*-])"
GATE_NAME = re.compile("|".join((
    # pass G, fail G, assert_state G
    rf"""\b(?:pass|fail|assert_state)[ (]+["']?({GATE}){END}""",
    # gate = "G", x_gate=G, gate[0] = "G", gate("G", ...)
    rf"""(?i:\bgate|_gate)(?:(?:\[\w+\])?[ \t]*=[ \t]*|\([ \t]*)["']?({GATE}){END}""",
    # An assertions line, "G pass ..."; a quoted marker needs no hyphen.
    rf"""{START}({GATE}) pass\b""",
    r"""["']([A-Z][A-Z0-9]+) pass ["']""",
    # Any other mention under the prefixes of gates: a label, a table.
    rf"""{START}((?:G|WL|MD|MP)(?:-[A-Z0-9]+)+){END}""",
)))
WORKFLOW = ".github/workflows/ci.yml"
# The jobs whose evidence the two aggregators check.
PROOF_JOBS = ("gtk-shell-shard", "gtk-shell", "journey-package", "journey-shard", "journey")


def named(text):
    """The gates a script or job names, its comment lines aside."""
    for line in text.splitlines():
        if not line.lstrip().startswith(("#", "//")):
            for match in GATE_NAME.finditer(line):
                yield match[match.lastindex]


def script_gates(root):
    """{gate: where it is named}: every script but the scripts' own tests, and
    the workflow's proof jobs."""
    found = collections.defaultdict(set)
    for path in sorted((root / "scripts").rglob("*")):
        rel = path.relative_to(root)
        if (not path.is_file() or path.suffix in (".manifest", ".md", ".pyc", ".txt", ".gz", ".png")
                or "tests" in rel.parts or "-tests" in path.name or path.name.startswith("test_")):
            continue
        for gate in named(path.read_text(errors="replace")):
            found[gate].add(rel.as_posix())
    workflow = root / WORKFLOW
    if workflow.is_file():
        for job in re.split(r"^  (?=[\w-]+:$)", workflow.read_text(), flags=re.M):
            if job.partition(":")[0] in PROOF_JOBS:
                for gate in named(job):
                    found[gate].add(WORKFLOW)
    return found


def names(args):
    expected = read_manifest(args.manifest)
    listed = {gate for _, _, gate in expected}
    elsewhere = {line.strip() for line in Path(args.elsewhere).read_text().splitlines()
                 if line.strip() and not line.startswith("#")}
    found = script_gates(Path(args.root))
    # A new gate most likely lands where its script's other gates do.
    places = collections.defaultdict(collections.Counter)
    for artifact, rel, gate in expected:
        for script in found.get(gate, ()):
            places[script][artifact, rel] += 1
    unlisted = 0
    for gate, scripts in sorted(found.items()):
        scripts = sorted(script for script in scripts
                         if not any("/" in entry and fnmatch.fnmatch(script, entry) for entry in elsewhere))
        if gate in listed or gate in elsewhere or not scripts:
            continue
        unlisted += 1
        common = [place for place, _ in places[scripts[0]].most_common(2)] or [("<ARTIFACT>", "<FILE>")]
        print(f"UNLISTED  {gate} (in {', '.join(scripts)}); add to {args.manifest}:")
        for place in common:
            print("\t".join((*place, gate)))
    if unlisted:
        print(f"tuna-proof-shards: {unlisted} gates have no manifest line. Add the lines above that "
              "name a run which passes the gate (see the file's other lines; keep it sorted), or, if "
              f"no gtk-shell or journey run does, add the gate or its script to {args.elsewhere}",
              file=sys.stderr)
        return 1
    print(f"tuna-proof-shards: every gate the proofs name is in {args.manifest} or {args.elsewhere}")
    return 0


def manifest(args):
    gates = set()
    for name, root in artifact_args(args.artifacts):
        found, failures = passed(root, name)
        if failures:
            raise SystemExit("tuna-proof-shards: a manifest comes from a green run; failures:\n"
                             + "\n".join(failures))
        gates |= found
    print("# Every gate a full unsharded run passes: ARTIFACT<TAB>ASSERTIONS FILE<TAB>GATE.")
    print("# Generated by scripts/lib/tuna-proof-shards.py manifest; see docs/testing.md.")
    for entry in sorted(gates):
        print("\t".join(entry))
    return 0


def merge(args):
    out = Path(args.out)
    shards = []
    for value in args.shards:
        name, sep, directory = value.partition("=")
        shard = Path(directory if sep else value)
        shards.append((name if sep else shard.name, shard))
    names = [name for name, _ in shards]
    if len(set(names)) != len(names) or not all(names):
        raise SystemExit("tuna-proof-shards: shards need distinct names")
    for _, shard in shards:
        if not shard.is_dir():
            raise SystemExit(f"tuna-proof-shards: {shard} is not a directory")
    label = {shard: name for name, shard in shards}
    writers = {}
    for _, shard in shards:
        for path in sorted(shard.rglob("*")):
            if path.is_file() and not path.is_symlink():
                writers.setdefault(path.relative_to(shard).as_posix(), []).append(shard)
    out.mkdir(parents=True, exist_ok=True)
    kept_apart = []
    for rel, owners in sorted(writers.items()):
        target = out / rel
        if len(owners) == 1:
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(owners[0] / rel, target)
        elif Path(rel).name == "assertions.txt":
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("wb") as merged:
                for owner in owners:
                    blob = (owner / rel).read_bytes()
                    merged.write(blob if not blob or blob.endswith(b"\n") else blob + b"\n")
        elif len({(owner / rel).read_bytes() for owner in owners}) == 1:
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(owners[0] / rel, target)
        else:
            for owner in owners:
                apart = out / "shards" / label[owner] / rel
                apart.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(owner / rel, apart)
            kept_apart.append(rel)
    print(f"tuna-proof-shards: merged {len(shards)} shards ({', '.join(names)}) into {out}: "
          f"{len(writers)} paths, {len(kept_apart)} kept per shard under shards/")
    return 0


def check(args):
    expected = read_manifest(args.manifest)
    found, failures = set(), []
    names = set()
    for name, root in artifact_args(args.artifacts):
        names.add(name)
        gates, failed = passed(root, name)
        found |= gates
        failures += failed
    unknown = names - {entry[0] for entry in expected}
    if unknown:
        raise SystemExit(f"tuna-proof-shards: the manifest has no gates for {', '.join(sorted(unknown))}")
    expected = {entry for entry in expected if entry[0] in names}
    missing, unexpected = sorted(expected - found), sorted(found - expected)
    for line in failures:
        print(f"FAILED      {line}")
    for entry in missing:
        print("MISSING     " + "\t".join(entry))
    for entry in unexpected:
        print("UNEXPECTED  " + "\t".join(entry))
    if failures or missing or unexpected:
        print(f"tuna-proof-shards: coverage differs from {args.manifest}: {len(missing)} missing, "
              f"{len(unexpected)} unexpected, {len(failures)} failure lines "
              "(a new or renamed gate: regenerate the manifest, docs/testing.md)", file=sys.stderr)
        return 1
    files = {entry[:2] for entry in expected}
    print(f"tuna-proof-shards: coverage matches {args.manifest}: {len(expected)} gates in "
          f"{len(files)} assertions files of {', '.join(sorted(names))}")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("manifest")
    command.add_argument("artifacts", nargs="+", metavar="ARTIFACT=DIR")
    command.set_defaults(run=manifest)
    command = commands.add_parser("merge")
    command.add_argument("--out", required=True)
    command.add_argument("shards", nargs="+", metavar="[NAME=]SHARD_DIR")
    command.set_defaults(run=merge)
    command = commands.add_parser("check")
    command.add_argument("--manifest", required=True)
    command.add_argument("artifacts", nargs="+", metavar="ARTIFACT=DIR")
    command.set_defaults(run=check)
    command = commands.add_parser("names")
    command.add_argument("--manifest", required=True)
    command.add_argument("--elsewhere", required=True)
    command.add_argument("--root", default=".")
    command.set_defaults(run=names)
    args = parser.parse_args(argv)
    return args.run(args)


if __name__ == "__main__":
    sys.exit(main())
