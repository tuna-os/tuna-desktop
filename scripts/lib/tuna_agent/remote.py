"""Run tuna-agent commands on another machine over one persistent ssh connection."""
import os
import shlex
import subprocess
import tempfile
import time
from pathlib import Path

from .errors import AgentError
from .session import ROOT

HOST_OPTION = "--host"


def host_from(option):
    return option or os.environ.get("TUNA_AGENT_HOST") or None


def ssh_command(host, remote_command, tty=False):
    control = Path(tempfile.gettempdir()) / f"tuna-agent-ssh-{os.getuid()}-%C"
    return ["ssh", "-T" if not tty else "-t", "-o", "BatchMode=yes", "-o", "ControlMaster=auto",
            "-o", f"ControlPath={control}", "-o", "ControlPersist=10m", host, remote_command]


def without_host(argv):
    kept, skip = [], False
    for word in argv:
        if skip:
            skip = False
        elif word == HOST_OPTION:
            skip = True
        elif not word.startswith(HOST_OPTION + "="):
            kept.append(word)
    return kept


def remote_command(argv):
    """The shell line that runs `argv` through the remote checkout's tuna-agent."""
    root = os.environ.get("TUNA_AGENT_REMOTE_ROOT") or str(ROOT)
    prefix = shlex.split(os.environ.get("TUNA_AGENT_REMOTE_PREFIX", ""))
    program = [*prefix, "env", "-u", "TUNA_AGENT_HOST", str(Path(root) / "scripts/tuna-agent"), *argv]
    return "exec " + shlex.join(program)


def check(result, host):
    if result.returncode == 255:
        raise AgentError(f"cannot reach {host} over ssh (key login must work without a prompt)")


def forward(host, argv, capture=False):
    result = subprocess.run(ssh_command(host, remote_command(without_host(argv))),
                            stdout=subprocess.PIPE if capture else None, text=capture)
    check(result, host)
    return result


def pull(host, remote_path, local_path):
    local = Path(local_path)
    local.parent.mkdir(parents=True, exist_ok=True)
    with open(local, "wb") as out:
        result = subprocess.run(ssh_command(host, f"cat -- {shlex.quote(remote_path)}"), stdout=out)
    check(result, host)
    if result.returncode:
        raise AgentError(f"could not copy {remote_path} from {host}")
    return local


def screenshot(host, argv, positional, destination):
    """Take the screenshot remotely and copy it here; returns the local path."""
    remote_argv = [word for word in without_host(argv) if word != positional or not positional]
    result = forward(host, remote_argv, capture=True)
    if result.returncode:
        raise SystemExit(result.returncode)
    path = result.stdout.strip().splitlines()[-1]
    return pull(host, path, destination or Path(tempfile.gettempdir()) / f"tuna-agent-{time.time_ns() // 10**6}.png")


def serve_mcp(host, argv):
    return subprocess.call(ssh_command(host, remote_command(without_host(argv))))
