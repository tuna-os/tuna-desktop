"""Plain helpers of scripts/tuna-clouddrive-flatpak-proof: what it parses and
checks, with no session, bus or portal, so that tests/test_clouddrive_flatpak_proof.py
can run them anywhere."""
import json
import os
import re
from pathlib import Path


def libraries(ldd_output):
    """The absolute paths that `ldd` names, which a runtime must hold."""
    return sorted(set(re.findall(r"\s(/\S+)", ldd_output)))


def mount_points(mountinfo, kind="fuse"):
    """The mount points of /proc/self/mountinfo whose file system type starts
    with `kind`: `fuse`, `fuse.portal` (the document portal), `fuse.<name>`."""
    found = []
    for line in mountinfo.splitlines():
        before, separator, after = line.partition(" - ")
        fields = before.split()
        if separator and len(fields) > 4 and after.split()[0].startswith(kind):
            # The kernel writes a space, tab, newline and backslash as an octal escape.
            found.append(re.sub(r"\\([0-7]{3})", lambda m: chr(int(m[1], 8)), fields[4]))
    return found


def is_mounted(mountinfo, path):
    return str(path) in mount_points(mountinfo)


def last_json_line(text):
    """The object that the last line of `text` holds, which is how the proof's
    stand-ins answer."""
    lines = [line for line in text.splitlines() if line.strip()]
    if not lines:
        raise ValueError("no answer")
    answer = json.loads(lines[-1])
    if not isinstance(answer, dict):
        raise ValueError(f"not an object: {lines[-1]}")
    return answer


def server_names(paths_answer, requests_answer):
    """The paths and the requests that the server's two answers hold, as one
    list of names."""
    return list(paths_answer["paths"]) + list(requests_answer["requests"])


def is_document_path(path, folder):
    """Whether `path` is below the document portal's folder and not at the
    drive's own place, which a sandbox without access cannot see."""
    path, folder = Path(path), Path(folder)
    return "doc" in path.parts[:-1] and folder not in (path, *path.parents)


def files_named(root, name):
    """The regular files called `name` anywhere below `root`."""
    found = []
    for directory, _, files in os.walk(root):
        found += [os.path.join(directory, f) for f in files if f == name]
    return found


def temporaries(names):
    """The document portal's temporary files among `names`, or among the last
    parts of the paths."""
    return [name for name in names if os.path.basename(str(name)).startswith(".xdp-")]


def offline_pick(picked):
    """What the chooser's answer shows when the server was unreachable:
    "failed" (the portal or the chooser reported a failure), "read" (a file
    was given, so reading it must fail) or "unproven" (a cancel, or a success
    without a file, shows no failure and must not pass the gate)."""
    if "portal_error" in picked:
        return "failed"
    response = picked.get("response")
    if response == 0:
        return "read" if picked.get("paths") else "unproven"
    return "failed" if isinstance(response, int) and response >= 2 else "unproven"


def read_outcome(answer, expected):
    """What a read of a file answered, against the content it must have:
    "read" (that content), "wrong" (other content), "failed" (an error, which
    is a clean failure), "stalled" (no answer, or the app's own timeout: a
    hang, which is not a failure) or "unproven" (anything else)."""
    if answer is None or answer.get("timeout"):
        return "stalled"
    if "content" in answer:
        return "read" if answer["content"] == expected else "wrong"
    return "failed" if "error" in answer else "unproven"


def waiting(answer):
    """The number of downloads that the server holds, from its answer to
    `waiting PATH`."""
    count = answer.get("waiting")
    if not isinstance(count, int) or isinstance(count, bool) or count < 0:
        raise ValueError(f"no count of waiting downloads: {answer}")
    return count


def assertions_text(verdicts):
    """The lines of assertions.txt, "<ID> pass|fail <description>", for
    `verdicts`: ID -> (verdict, description)."""
    lines = []
    for gate, (verdict, words) in verdicts.items():
        if verdict not in ("pass", "fail"):
            raise ValueError(f"{gate}: {verdict!r} is neither pass nor fail")
        lines.append(f"{gate} {verdict} {words}")
    return "\n".join(lines) + "\n"
