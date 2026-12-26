"""Bounded CI guest-agent transport; only the fixed lifecycle probe is executed.

Protocol: https://www.qemu.org/docs/master/interop/qemu-ga-ref.html
"""
import base64
import binascii
import json
import math
import re
import socket
import time


FOCUS_STAGES = {"arguments", "reader-principal", "helper", "post-observation", "disks-evidence"}
FOCUS_OPERATIONS = {"arguments", "imports", "process-identity", "atspi-timeout",
                    "desktop-enumeration", "atspi-owner", "bus-connection", "bus-credentials",
                    "tree-cache", "tree-state", "tree-role", "tree-name", "tree-children",
                    "controlled-query", "catalog-receipt", "final-principal", "serialization",
                    "tree-state-flags", "tree-public-control", "accounts-service"}


def valid_focus_error(value):
    types = {"RuntimeError", "ValueError", "OSError", "FileNotFoundError", "ProcessLookupError",
             "PermissionError", "KeyError", "JSONDecodeError", "UnicodeDecodeError", "RecursionError",
             "TypeError", "AttributeError", "CalledProcessError", "TimeoutExpired", "Error"}
    if not isinstance(value, dict):
        return False
    if set(value) == {"focus_error_type"}:
        staged = False
    elif set(value) in ({"focus_error_type", "focus_stage"},
                         {"focus_error_type", "focus_stage", "focus_operation"}):
        staged = True
    else:
        return False
    if not isinstance(value["focus_error_type"], str) or value["focus_error_type"] not in types:
        return False
    if "focus_operation" in value and (value["focus_stage"] != "helper"
            or type(value["focus_operation"]) is not str or value["focus_operation"] not in FOCUS_OPERATIONS):
        return False
    return not staged or (type(value["focus_stage"]) is str and value["focus_stage"] in FOCUS_STAGES)


def focus_failure_diagnostic(encoded):
    if not isinstance(encoded, str) or len(encoded) > 5464:
        return None
    try:
        raw = base64.b64decode(encoded, validate=True)
        if len(raw) > 4096:
            return None
        root = json.loads(raw)
        if valid_focus_error(root):
            return root
    except (binascii.Error, ValueError, UnicodeDecodeError):
        pass
    return None


def valid_orca_read_error(value):
    types = {"RuntimeError", "CalledProcessError", "FileNotFoundError", "ProcessLookupError",
             "PermissionError", "OSError", "ValueError", "JSONDecodeError", "UnicodeDecodeError",
             "TimeoutExpired", "StopIteration", "KeyError", "IndexError", "TypeError"}
    if not isinstance(value, dict) or not {"exception_type"} <= set(value) or not set(value) <= {"exception_type", "errno", "returncode", "dbus_method", "stderr"}:
        return False
    if not isinstance(value["exception_type"], str) or value["exception_type"] not in types:
        return False
    for key, bound in (("errno", 4095), ("returncode", 255)):
        if key in value and (type(value[key]) is not int or not -bound <= value[key] <= bound):
            return False
    if "returncode" in value and value["exception_type"] != "CalledProcessError":
        return False
    if "errno" in value and value["exception_type"] not in {"OSError", "FileNotFoundError", "ProcessLookupError", "PermissionError"}:
        return False
    if ("dbus_method" in value) != ("stderr" in value):
        return False
    if "dbus_method" in value:
        if value["exception_type"] != "CalledProcessError" or "returncode" not in value:
            return False
        if not isinstance(value["dbus_method"], str) or value["dbus_method"] not in {"GetNameOwner", "GetConnectionUnixProcessID", "GetConnectionUnixUser", "GetVersion"}:
            return False
        message = value["stderr"]
        if not isinstance(message, str) or len(message) > 512 or any(not c.isprintable() and c not in "\n\t" for c in message):
            return False
    return True


def valid_strip_stop_error(value):
    types = {"RuntimeError", "TimeoutError", "ValueError", "KeyError", "TypeError",
             "OSError", "FileNotFoundError", "ProcessLookupError", "PermissionError",
             "ChildProcessError", "JSONDecodeError", "UnicodeDecodeError"}
    if not isinstance(value, dict) or not {"exception_type", "message"} <= set(value) or not set(value) <= {"exception_type", "message", "errno", "stage"}:
        return False
    if not isinstance(value["exception_type"], str) or value["exception_type"] not in types:
        return False
    message = value["message"]
    if not isinstance(message, str) or len(message) > 512 or any(not c.isprintable() for c in message):
        return False
    if "errno" in value and (type(value["errno"]) is not int or not 0 <= value["errno"] <= 4095
                             or value["exception_type"] not in {"OSError", "FileNotFoundError", "ProcessLookupError", "PermissionError", "ChildProcessError", "TimeoutError"}):
        return False
    if "stage" in value and value["stage"] not in {"client", "launcher"}:
        return False
    return True


def valid_delayed_auth_error(value):
    """Only fixed observer failure codes and bounded identity comparisons."""
    types = {"RuntimeError", "ValueError", "TypeError", "KeyError", "IndexError", "AttributeError",
             "OSError", "FileNotFoundError", "PermissionError", "ProcessLookupError",
             "JSONDecodeError", "UnicodeDecodeError", "OtherError"}
    stages = {"arguments", "process-snapshot", "desktop-identity", "sleep-identity",
              "delay-ownership", "owner-read", "owner-parse", "serialization"}
    codes = {"process-metadata-invalid": "process-snapshot",
             "process-identity-changed": "process-snapshot",
             "desktop-not-unique": "desktop-identity",
             "desktop-identity-mismatch": "desktop-identity"}
    base = {"stage", "exception_type", "code"}
    if type(value) is not dict or not base <= set(value):
        return False
    if (any(type(value[key]) is not str for key in base)
            or value["exception_type"] not in types or value["stage"] not in stages):
        return False
    code = value["code"]
    if code == "observation-exception":
        return set(value) == base
    if value["exception_type"] != "RuntimeError" or codes.get(code) != value["stage"]:
        return False
    if code != "desktop-not-unique":
        return set(value) == base
    if set(value) != base | {"root_count", "expected_desktop_present"}:
        return False
    count, present = value["root_count"], value["expected_desktop_present"]
    return (type(count) is int and 0 <= count <= 65535 and count != 1
            and type(present) is bool and not (count == 0 and present))


INVENTORY_FRAME_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]{0,63}")


def valid_inventory_error(value):
    """Fixed stage/type/code, bounded errno/returncode and the probe's own
    (function, line) frames; never exception text, argv or paths."""
    oserrors = {"OSError", "FileNotFoundError", "PermissionError", "ProcessLookupError"}
    types = oserrors | {"RuntimeError", "ValueError", "TypeError", "KeyError", "IndexError",
                        "AttributeError", "StopIteration", "JSONDecodeError", "UnicodeDecodeError",
                        "CalledProcessError", "TimeoutExpired", "OtherError"}
    stages = {"state-read", "state-parse", "pam-snapshot", "process-scan", "login-session",
              "snapshot-keys", "unstaged"}
    base = {"stage", "exception_type", "code", "frames"}
    if type(value) is not dict or not base <= set(value) or not set(value) <= base | {"errno", "returncode"}:
        return False
    if (type(value["stage"]) is not str or value["stage"] not in stages
            or type(value["exception_type"]) is not str or value["exception_type"] not in types):
        return False
    if value["code"] not in ("observation-exception", "process-identity-changed", "process-metadata-invalid"):
        return False
    if value["code"] != "observation-exception" and value["exception_type"] != "RuntimeError":
        return False
    if "errno" in value and (value["exception_type"] not in oserrors or type(value["errno"]) is not int
                             or not 0 <= value["errno"] <= 4095):
        return False
    if "returncode" in value and (value["exception_type"] != "CalledProcessError"
                                  or type(value["returncode"]) is not int or not -255 <= value["returncode"] <= 255):
        return False
    return valid_probe_frames(value["frames"])


def valid_probe_frames(frames):
    """A guest helper's own bounded (function, line) frames."""
    return type(frames) is list and len(frames) <= 16 and all(
        type(frame) is list and len(frame) == 2 and type(frame[0]) is str
        and INVENTORY_FRAME_NAME.fullmatch(frame[0]) is not None
        and type(frame[1]) is int and 0 < frame[1] <= 1000000 for frame in frames)


def valid_map_tiles_record(value):
    """web map-tiles' failure record: the failed requirement, up to four cache
    rows, and the size and digest of the cached and fetched tile."""
    def text(item, limit):
        return item is None or (type(item) is str and len(item) <= limit)

    def number(item):
        return item is None or (type(item) is int and 0 <= item < 2 ** 63)

    def fields(item, checks, required=()):
        return (type(item) is dict and set(required) <= set(item) <= set(checks)
                and all(checks[key](item[key]) for key in item))

    tile = {'bytes': number, 'sha256': lambda item: text(item, 64)}
    response = dict(tile, status=number, encoding=lambda item: text(item, 20),
                    etag=lambda item: text(item, 80), age=lambda item: text(item, 20))
    row = {'file': lambda item: text(item, 120), 'etag': lambda item: text(item, 80), 'mtime_ns': number}
    record = {'failed': lambda item: text(item, 160), 'listed': number, 'started_ns': number,
              'rows': lambda item: type(item) is list and len(item) <= 4 and all(fields(x, row, row) for x in item),
              'cached': lambda item: item is None or fields(item, tile, tile),
              'network': lambda item: item is None or fields(item, response)}
    return fields(value, record, record)


def valid_core_apps_error(value):
    if (type(value) is not dict or not {'domain', 'operation', 'exception_type', 'sites'} <= set(value)
            or not set(value) <= {'domain', 'operation', 'exception_type', 'sites', 'returncode', 'errno',
                                  'stderr', 'map_tiles'}):
        return False
    if 'map_tiles' in value and not valid_map_tiles_record(value['map_tiles']):
        return False
    if 'stderr' in value and (type(value['stderr']) is not str or not 0 < len(value['stderr']) <= 2000):
        return False
    if (type(value['domain']) is not str
            or value['domain'] not in {'arguments', 'desktop', 'basic', 'data', 'media', 'system', 'web', 'autotz'}):
        return False
    if (type(value['operation']) is not str or re.fullmatch(r'[a-z][a-z0-9-]{0,63}', value['operation']) is None
            or type(value['exception_type']) is not str
            or re.fullmatch(r'[A-Za-z][A-Za-z0-9_]{0,63}', value['exception_type']) is None
            or type(value['sites']) is not list or not 1 <= len(value['sites']) <= 4):
        return False
    for site in value['sites']:
        if (type(site) is not dict or set(site) != {'module', 'line', 'function'}
                or type(site['module']) is not str or re.fullmatch(r'[a-z_]+\.py', site['module']) is None
                or type(site['line']) is not int or not 0 < site['line'] <= 1000000
                or type(site['function']) is not str
                or re.fullmatch(r'[A-Za-z_<][A-Za-z0-9_<>]{0,79}', site['function']) is None):
            return False
    return all(type(value[key]) is int and -4095 <= value[key] <= 4095
               for key in ('returncode', 'errno') if key in value)


def valid_tour_public_ui_error(value):
    """The tour observer's bounded crash record: same shape as inventory's,
    but the observer sets no stage, so only unstaged records validate."""
    if type(value) is not dict or value.get("stage") != "unstaged":
        return False
    return valid_inventory_error(value)


def valid_explicit_sync_error(value):
    """tuna-explicit-sync-guest's failure record: always the unstaged
    observation-exception code, a fixed type, bounded errno/returncode and
    the helper's own (function, line) frames and an optional message of at
    most 200 printable-ASCII characters."""
    oserrors = {"OSError", "FileNotFoundError", "PermissionError", "ProcessLookupError"}
    types = oserrors | {"RuntimeError", "ValueError", "TypeError", "KeyError", "IndexError",
                        "AttributeError", "StopIteration", "JSONDecodeError", "UnicodeDecodeError",
                        "CalledProcessError", "TimeoutExpired", "OtherError"}
    base = {"stage", "exception_type", "code", "frames"}
    if type(value) is not dict or not base <= set(value) or not set(value) <= base | {"errno", "returncode", "message"}:
        return False
    if "message" in value and (type(value["message"]) is not str or len(value["message"]) > 200
                               or any(not " " <= c <= "~" for c in value["message"])):
        return False
    if (value["stage"] != "unstaged" or value["code"] != "observation-exception"
            or type(value["exception_type"]) is not str or value["exception_type"] not in types):
        return False
    if "errno" in value and (value["exception_type"] not in oserrors or type(value["errno"]) is not int
                             or not 0 <= value["errno"] <= 4095):
        return False
    if "returncode" in value and (value["exception_type"] != "CalledProcessError"
                                  or type(value["returncode"]) is not int or not -255 <= value["returncode"] <= 255):
        return False
    return valid_probe_frames(value["frames"])


COLOUR_OS_ERRORS = {"OSError", "FileNotFoundError", "FileExistsError", "PermissionError",
                    "ProcessLookupError", "NotADirectoryError", "IsADirectoryError",
                    "BlockingIOError", "TimeoutError", "InterruptedError"}


def valid_colour_error(value):
    """tuna-vm-colour's failure record: fixed operation and exception type,
    bounded errno and the helper's own (function, line) frames; never
    exception text, arguments or paths."""
    types = COLOUR_OS_ERRORS | {"RuntimeError", "ValueError", "TypeError", "KeyError", "IndexError",
                                "AttributeError", "StopIteration", "JSONDecodeError",
                                "UnicodeDecodeError", "CalledProcessError", "TimeoutExpired", "OtherError"}
    operations = {"init", "start", "state", "ack", "finish", "cleanup", "file", "hw-cursor", "unknown"}
    base = {"operation", "exception_type", "frames"}
    if type(value) is not dict or not base <= set(value) or not set(value) <= base | {"errno"}:
        return False
    if (type(value["operation"]) is not str or value["operation"] not in operations
            or type(value["exception_type"]) is not str or value["exception_type"] not in types):
        return False
    if "errno" in value and (value["exception_type"] not in COLOUR_OS_ERRORS or type(value["errno"]) is not int
                             or not 0 <= value["errno"] <= 4095):
        return False
    return valid_probe_frames(value["frames"])


# Lifecycle actions whose failure prints one bounded, validated record on
# stdout; any other action's output (and every stderr) stays private.
def valid_autotz_error(value):
    required = {"domain", "operation", "exception_type", "sites"}
    if type(value) is not dict or not required <= set(value) or not set(value) <= required | {"errno", "returncode", "message"}:
        return False
    if "message" in value and (type(value["message"]) is not str or len(value["message"]) > 2000):
        return False
    if value["domain"] not in ("autotz", "desktop", "arguments"):
        return False
    if type(value["operation"]) is not str or not re.fullmatch(r"[a-z][a-z0-9-]{0,63}", value["operation"]):
        return False
    types = {"RuntimeError", "ValueError", "TypeError", "KeyError", "IndexError", "AttributeError",
             "OSError", "FileNotFoundError", "PermissionError", "ProcessLookupError",
             "JSONDecodeError", "UnicodeDecodeError", "CalledProcessError", "TimeoutExpired",
             "TimeoutError", "StopIteration", "Error"}
    if type(value["exception_type"]) is not str or value["exception_type"] not in types:
        return False
    if type(value["sites"]) is not list or len(value["sites"]) > 4:
        return False
    for site in value["sites"]:
        if type(site) is not dict or set(site) != {"module", "line", "function"}:
            return False
        if type(site["module"]) is not str or site["module"] not in {"native_session.py", "autotz_guest.py", "autotz.py", "geoclue_fixture.py"}:
            return False
        if type(site["line"]) is not int or not 1 <= site["line"] <= 100000:
            return False
        if type(site["function"]) is not str or not re.fullmatch(r"(?:[A-Za-z_][A-Za-z0-9_]{0,127}|<module>|<listcomp>|<dictcomp>|<genexpr>)", site["function"]):
            return False
    return all(type(value[key]) is int and -4095 <= value[key] <= 4095
               for key in ("errno", "returncode") if key in value)


FAILURE_RECORDS = {"orca-read": ("orca_read_error", valid_orca_read_error),
                   "strip-stop": ("strip_stop_error", valid_strip_stop_error),
                   "delayed-auth-state": ("delayed_auth_error", valid_delayed_auth_error),
                   "inventory": ("inventory_error", valid_inventory_error),
                   "core-apps": ("core_apps_error", valid_core_apps_error),
                   "autotz": ("autotz_error", valid_autotz_error),
                   "tour-public-ui": ("tour_public_ui_error", valid_tour_public_ui_error),
                   "colour": ("colour_error", valid_colour_error),
                   "explicit-sync": ("explicit_sync_error", valid_explicit_sync_error)}
# Records that must be the whole output and are logged before raising, so a
# caller's cleanup failure cannot hide them.
LOGGED_FAILURE_RECORDS = {"delayed-auth-state", "inventory", "core-apps", "autotz", "colour",
                          "explicit-sync"}
def speech_failure_diagnostic(encoded):
    if not isinstance(encoded, str) or len(encoded) > 5464:
        return None
    try:
        raw = base64.b64decode(encoded, validate=True)
        if len(raw) > 4096:
            return None
        root = json.loads(raw)
        if not isinstance(root, dict) or set(root) != {"orca_speech_error"}:
            return None
        value = root["orca_speech_error"]
        types = {"RuntimeError", "CalledProcessError", "FileNotFoundError", "ProcessLookupError",
                 "PermissionError", "ValueError", "JSONDecodeError", "OSError", "TimeoutExpired", "OtherError"}
        allowed = ({"exception_type", "cleanup"}, {"exception_type", "cleanup", "returncode"},
                   {"exception_type", "cleanup", "stage"}, {"exception_type", "cleanup", "returncode", "stage"})
        if not isinstance(value, dict) or set(value) not in allowed or value["exception_type"] not in types:
            return None
        if "stage" in value and (type(value["stage"]) is not str or value["stage"] not in {"token", "selection", "graph", "sink-link"}):
            return None
        if "returncode" in value and (type(value["returncode"]) is not int or not -255 <= value["returncode"] <= 255):
            return None
        cleanup = value["cleanup"]
        if not isinstance(cleanup, dict) or set(cleanup) not in ({"unit_departed", "presenter_closed", "errors"},
                                                               {"unit_departed", "presenter_closed", "errors", "unit_stop"}):
            return None
        if "unit_stop" in cleanup:
            stop = cleanup["unit_stop"]
            if not isinstance(stop, dict) or set(stop) != {"stop_returncode", "show_returncode", "properties", "original_recorder_departed"}:
                return None
            if any(type(stop[k]) is not int or not -255 <= stop[k] <= 255 for k in ("stop_returncode", "show_returncode")):
                return None
            if stop["original_recorder_departed"] is not None and type(stop["original_recorder_departed"]) is not bool:
                return None
            props = stop["properties"]
            if not isinstance(props, dict) or set(props) != {"LoadState", "ActiveState", "MainPID"}:
                return None
            if props["LoadState"] not in {"loaded", "not-found"} or props["ActiveState"] != "inactive" or props["MainPID"] != "0":
                return None
        if type(cleanup["unit_departed"]) is not bool or type(cleanup["presenter_closed"]) is not bool:
            return None
        if not isinstance(cleanup["errors"], list) or len(cleanup["errors"]) > 3:
            return None
        for error in cleanup["errors"]:
            if not isinstance(error, dict) or not {"stage", "exception_type"} <= set(error) or not set(error) <= {"stage", "exception_type", "returncode", "stop_returncode", "show_returncode"}:
                return None
            if error["stage"] not in {"owned_unit_stop", "owned_presenter_close", "owned_state_release"} or error["exception_type"] not in types:
                return None
            for key in ("returncode", "stop_returncode", "show_returncode"):
                if key in error and (type(error[key]) is not int or not -255 <= error[key] <= 255):
                    return None
            if error["stage"] != "owned_unit_stop" and ({"stop_returncode", "show_returncode"} & set(error)):
                return None
        return value
    except (binascii.Error, ValueError, UnicodeDecodeError, TypeError):
        return None



class GuestAgent:
    """One owned QGA stream; deadline failure poisons it instead of accepting stale replies.

    Transport retirement is not guest-exec child retirement. After an operation
    deadline the timed-out child's status is grace-polled: the operation still
    fails at its deadline, but a child seen exiting within RETIREMENT_GRACE is
    confirmed retired. Otherwise its guest PID stays recorded for separate
    exact-owner cleanup by the installed proof runner.
    """
    # One reply is bounded by what QGA itself can send: guest-exec captures at
    # most GUEST_EXEC_MAX_OUTPUT (16 MiB, qemu qga/commands.c) per stream and
    # guest-exec-status returns both streams base64-encoded. A smaller bound
    # rejects complete in-bound guest output, e.g. an 8192-node AT-SPI tree.
    GUEST_EXEC_MAX_OUTPUT = 16 * 1024 * 1024
    MAX_REPLY = 2 * 4 * -(-GUEST_EXEC_MAX_OUTPUT // 3) + 65536
    # Bounds only the retirement observation after a missed deadline, never an
    # operation's own budget or verdict (#1013).
    RETIREMENT_GRACE = 10

    # The consumer's absolute deadline covers acquisition and all nested QGA
    # operations; reconnecting cannot reset its finite action budget.
    def __init__(self, path, *, deadline=None):
        if deadline is not None and (type(deadline) not in (int, float) or not math.isfinite(deadline)):
            raise ValueError("finite absolute guest-agent acquisition/command deadline required")
        self._caller_deadline = deadline
        self._path = path
        self.buffer = bytearray()
        self.poisoned = False
        self.pending_guest_pid = None
        self.guest_exec_state = "none"
        self.command_nonce = f"tuna-qga-{time.time_ns()}"
        self.command_sequence = 0
        acquisition_deadline = time.monotonic() + 5
        self._connect(min(acquisition_deadline, deadline) if deadline is not None else acquisition_deadline)

    def _connect(self, deadline):
        """Open one chardev connection and complete guest-sync-delimited; failure poisons it."""
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.buffer = bytearray()
        self.poisoned = False
        try:
            self.socket.settimeout(self._remaining(deadline))
            self.socket.connect(self._path)
            nonce = time.time_ns() % (1 << 62)
            self._send(b"\xff" + json.dumps({"execute": "guest-sync-delimited",
                         "arguments": {"id": nonce}}).encode() + b"\n", deadline)
            for _ in range(256):
                try:
                    response = self._read(deadline)
                except json.JSONDecodeError:
                    continue
                if isinstance(response, dict) and response.get("return") == nonce:
                    break
            else:
                raise RuntimeError("guest-agent synchronization response bound")
        except BaseException:
            self._poison()
            raise

    def reopen_after_wake(self, *, timeout, attempt):
        """Reconnect the QGA chardev until one guest-sync completes after S3 wake.

        Linux 7.3 virtcons_restore() (upstream 952261953cf7) refills the control
        receive queue only after sending PORT_READY. QEMU answers PORT_READY with
        its host-open event at once and drops it when that queue is empty, so the
        restored guest port stays host-disconnected and every qemu-ga reply stalls.
        Closing and reopening the host chardev makes QEMU send PORT_OPEN 0/1 again;
        a connection opened after restore is delivered. Only the transport is
        re-established: no guest-exec runs and no guest state is read.
        Returns the number of connections opened.
        """
        for value in (timeout, attempt):
            if type(value) not in (int, float) or not math.isfinite(value) or value <= 0:
                raise ValueError("finite positive guest-agent wake resynchronization bounds required")
        if attempt > timeout:
            raise ValueError("wake resynchronization attempt exceeds its total bound")
        if (getattr(self, "guest_exec_state", "none") != "none"
                or getattr(self, "pending_guest_pid", None) is not None):
            raise RuntimeError("previous guest-exec retirement unconfirmed")
        deadline = time.monotonic() + timeout
        caller_deadline = getattr(self, "_caller_deadline", None)
        if caller_deadline is not None:
            deadline = min(deadline, caller_deadline)
        connections = 0
        while time.monotonic() < deadline:
            self._poison()
            connections += 1
            try:
                self._connect(min(deadline, time.monotonic() + attempt))
            except TimeoutError:
                continue
            except BlockingIOError:
                # A full chardev listen backlog (EAGAIN) is transient: QEMU has
                # not accepted the earlier reopened connections yet. Back off
                # briefly and reopen instead of failing the whole resync.
                time.sleep(max(0, min(.05, deadline - time.monotonic())))
                continue
            return connections
        self._poison()
        raise TimeoutError(f"guest-agent wake resynchronization: no guest-sync reply on "
                           f"{connections} reopened connection(s) within {timeout:g}s")

    @staticmethod
    def _remaining(deadline):
        value = deadline - time.monotonic()
        if value <= 0:
            raise TimeoutError("absolute guest-agent deadline")
        return value

    def _poison(self):
        self.poisoned = True
        stream = getattr(self, "socket", None)
        if stream is not None:
            try:
                stream.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            stream.close()
        if hasattr(self, "buffer"):
            self.buffer.clear()

    def _send(self, data, deadline):
        if self.poisoned:
            raise RuntimeError("guest-agent transport poisoned")
        self.socket.settimeout(self._remaining(deadline))
        self.socket.sendall(data)

    def _read(self, deadline=None):
        deadline = deadline if deadline is not None else time.monotonic() + 5
        received = 0
        while True:
            self._remaining(deadline)
            # QGA's delimiter resets the lexer even in the middle of stale
            # partial JSON, not merely at the beginning of a framed line.
            sentinel = self.buffer.rfind(b"\xff")
            if sentinel >= 0:
                del self.buffer[:sentinel + 1]
            newline = self.buffer.find(b"\n")
            if newline >= 0:
                if newline + 1 > self.MAX_REPLY:
                    raise RuntimeError("oversized guest-agent response")
                line = bytes(self.buffer[:newline + 1])
                del self.buffer[:newline + 1]
                return json.loads(line)
            if len(self.buffer) >= self.MAX_REPLY:
                raise RuntimeError("missing or oversized guest-agent response")
            self.socket.settimeout(self._remaining(deadline))
            data = self.socket.recv(min(65536, self.MAX_REPLY - len(self.buffer)))
            if not data:
                raise RuntimeError("missing guest-agent response")
            received += len(data)
            if received > self.MAX_REPLY:
                raise RuntimeError("oversized guest-agent response stream")
            self.buffer.extend(data)

    def command(self, name, *, deadline=None, **arguments):
        deadline = deadline if deadline is not None else time.monotonic() + 5
        caller_deadline = getattr(self, "_caller_deadline", None)
        if caller_deadline is not None:
            deadline = min(deadline, caller_deadline)
        return self._exchange(name, deadline, arguments)

    def _exchange(self, name, deadline, arguments):
        """One correlated request/reply bounded by exactly `deadline`."""
        if getattr(self, "poisoned", False):
            raise RuntimeError("guest-agent transport poisoned")
        try:
            self.command_sequence = getattr(self, "command_sequence", 0) + 1
            request_id = f"{getattr(self, 'command_nonce', 'tuna-qga-' + str(id(self)))}:{self.command_sequence}"
            request = json.dumps({"execute": name, "arguments": arguments, "id": request_id}).encode() + b"\n"
            if len(request) > 65536:
                raise ValueError("guest-agent request exceeds bound")
            self._send(request, deadline)
            result = self._read(deadline)
            if not isinstance(result, dict) or not ("return" in result or "error" in result):
                raise RuntimeError("invalid guest-agent response envelope")
            if result.get("id") != request_id:
                raise RuntimeError("guest-agent response correlation mismatch")
            if ("return" in result) == ("error" in result):
                raise RuntimeError("ambiguous guest-agent response envelope")
        except BaseException:
            self._poison()
            raise
        if "error" in result:
            raise RuntimeError(f"guest-agent command {name} rejected")
        return result["return"]

    def request_reboot(self, *, timeout=5):
        """Transmit one QGA reboot request and retire this transport.

        guest-shutdown has no success reply. Returning None means only that
        the request was transmitted, not acknowledged or that a reboot occurred;
        the caller must independently observe a new boot and readiness.
        """
        if getattr(self, "poisoned", False):
            raise RuntimeError("guest-agent transport poisoned")
        if (getattr(self, "guest_exec_state", "none") != "none"
                or getattr(self, "pending_guest_pid", None) is not None):
            raise RuntimeError("previous guest-exec retirement unconfirmed")
        deadline = time.monotonic() + timeout
        try:
            self._send(b'{"execute": "guest-shutdown", "arguments": {"mode": "reboot"}}\n', deadline)
        finally:
            self._poison()

    def run(self, action, *arguments, timeout=30, log_failure=True):
        # log_failure=False is for polls that retry an expected failure (for
        # example inventory before the compositor's first state snapshot) and
        # own the record via the raised message instead.
        if type(timeout) not in (int, float) or not math.isfinite(timeout) or timeout <= 0:
            raise ValueError("finite positive guest-agent operation timeout required")
        path = "/usr/libexec/tuna-vm-lifecycle"
        argv = [action, *map(str, arguments)]
        if action.startswith("aids-"):
            # The keyboard input aids' probe is the same file in the lifecycle
            # image and the paired reference images, which have no lifecycle probe.
            path = "/usr/libexec/tuna-vm-input-aids"
        if action.startswith("prefs-"):
            # Only the paired reference images have this probe.
            path = "/usr/libexec/tuna-vm-a11y-prefs"
        if action.startswith("suite-"):
            path = "/usr/libexec/tuna-vm-suite-search"
        if action.startswith("settings-"):
            path = "/usr/libexec/tuna-vm-settings-probe"
        if action == "gnome-reference":
            # Prepare alone gets headroom (240s guest budget: round-18 showed
            # GNOME Settings absent from every poll walk for 107s); all other
            # ops keep the 30s transport cap.
            timeout_cap = 250 if arguments[:1] == ("prepare",) else 30
            if (len(arguments) != 2 or arguments[0] not in {"admit", "prepare", "observe", "file", "stop", "overview", "hw-cursor"}
                    or type(arguments[1]) is not str or not 0 < timeout <= timeout_cap):
                raise ValueError("reference action requires one finite operation, JSON and at most %d seconds"
                                 % timeout_cap)
            payload = json.loads(arguments[1])
            if type(payload) is not dict:
                raise ValueError("reference payload must be a JSON object")
            path = "/usr/libexec/tuna-vm-gnome-reference"
            argv = list(arguments)
        deadline = time.monotonic() + timeout
        caller_deadline = getattr(self, "_caller_deadline", None)
        if caller_deadline is not None:
            deadline = min(deadline, caller_deadline)
        self._remaining(deadline)
        if getattr(self, "guest_exec_state", "none") != "none":
            raise RuntimeError("previous guest-exec retirement unconfirmed")
        # Set uncertainty before sending: a lost initial acknowledgement
        # can leave a running child whose PID we never received.
        self.guest_exec_state = "unknown"
        try:
            pid = self.command("guest-exec", deadline=deadline, path=path,
                               arg=argv, **{"capture-output": True})["pid"]
        except TimeoutError as error:
            self._poison()
            raise TimeoutError(f"guest lifecycle {action} timed out awaiting the guest-exec "
                               f"acknowledgement; child start unconfirmed ({error})") from error
        except BaseException:
            self._poison()
            raise
        if type(pid) is not int or pid <= 0:
            self._poison()
            raise RuntimeError("invalid owned guest-exec PID")
        self.pending_guest_pid = pid
        self.guest_exec_state = "known"
        while time.monotonic() < deadline:
            try:
                status = self.command("guest-exec-status", pid=pid, deadline=deadline)
            except TimeoutError as error:
                self._poison()
                raise self._retire_after_timeout(
                    action, pid, f"timed out awaiting guest-exec-status for pid {pid}", error) from error
            except BaseException:
                self._poison()
                raise
            if not isinstance(status, dict) or type(status.get("exited")) is not bool:
                self._poison()
                raise RuntimeError("invalid guest-exec status")
            if status["exited"]:
                self.pending_guest_pid = None
                self.guest_exec_state = "none"
                if status.get("exitcode") != 0 or status.get("out-truncated") or status.get("err-truncated"):
                    if action in {"orca-speech-start", "orca-speech-end"} and not status.get("out-truncated"):
                        diagnostic = speech_failure_diagnostic(status.get("out-data", ""))
                        if diagnostic is not None:
                            raise RuntimeError(f"guest lifecycle {action} failed: {json.dumps(diagnostic)}")
                    if (action in {"orca-shell-focus", "orca-disks-focus", "orca-unlock-focus"}
                            and not status.get("out-truncated")):
                        diagnostic = focus_failure_diagnostic(status.get("out-data", ""))
                        if diagnostic is not None:
                            raise RuntimeError(f"guest lifecycle {action} failed (exit={status.get('exitcode')}): {json.dumps(diagnostic)}")
                    if action in FAILURE_RECORDS and not status.get("out-truncated"):
                        key, valid = FAILURE_RECORDS[action]
                        try:
                            encoded = status.get("out-data", "")
                            if not isinstance(encoded, str) or len(encoded) > 5464:
                                raise ValueError("failure record exceeds transport bound")
                            output = base64.b64decode(encoded, validate=True)
                            if len(output) <= 4096:
                                root = json.loads(output)
                                if action in LOGGED_FAILURE_RECORDS and (type(root) is not dict or set(root) != {key}):
                                    diagnostic = None
                                else:
                                    diagnostic = root.get(key)
                            else:
                                diagnostic = None
                        except (binascii.Error, ValueError, UnicodeDecodeError, AttributeError, TypeError):
                            diagnostic = None
                        if valid(diagnostic):
                            if action in LOGGED_FAILURE_RECORDS and log_failure:
                                # Preserve the sanitized reason before a caller's
                                # cleanup (restore-unlock, Orca reset) can itself fail.
                                print(f"tuna-vm-lane: {action} failure " + json.dumps(diagnostic), flush=True)
                            raise RuntimeError(f"guest lifecycle {action} failed (exit={status.get('exitcode')}): {json.dumps(diagnostic)}")
                    raise RuntimeError(f"guest lifecycle {action} failed (exit={status.get('exitcode')})")
                return json.loads(base64.b64decode(status.get("out-data", ""), validate=True))
            time.sleep(min(0.1, max(0, deadline - time.monotonic())))
        raise self._retire_after_timeout(action, pid, "timed out")

    def _retire_after_timeout(self, action, pid, reason, error=None):
        """Grace-poll a timed-out child's guest-exec-status past the missed
        deadline and return the TimeoutError the operation fails with.

        The verdict stays a timeout; only a child observed exiting within
        RETIREMENT_GRACE is cleared to "none" (a late retirement), so a clock
        expiry no longer leaves the caller holding an unretired child (#1013).
        A transport that timed out mid-reply is replaced first: the new
        connection's guest-sync-delimited discards the stale reply.
        """
        grace = time.monotonic() + self.RETIREMENT_GRACE
        cause = f"{reason} ({error})" if error is not None else reason
        try:
            if getattr(self, "poisoned", False):
                self._connect(grace)
            while True:
                status = self._exchange("guest-exec-status", grace, {"pid": pid})
                if not isinstance(status, dict) or type(status.get("exited")) is not bool:
                    raise RuntimeError("invalid guest-exec status")
                if status["exited"]:
                    break
                time.sleep(min(0.1, self._remaining(grace)))
        except Exception as failure:
            self._poison()
            return TimeoutError(f"guest lifecycle {action} {cause}; child retirement unconfirmed "
                                f"after {self.RETIREMENT_GRACE}s grace ({type(failure).__name__})")
        self._poison()
        self.pending_guest_pid = None
        self.guest_exec_state = "none"
        return TimeoutError(f"guest lifecycle {action} {cause}; child retired late "
                            f"(exit={status.get('exitcode')}) within {self.RETIREMENT_GRACE}s grace")

    def close(self):
        self._poison()
