#!/usr/bin/python3
"""Stand-in for polkit-agent-helper-1 in proof harnesses.

Usage: tuna-polkit-helper-stub.py USER

Speaks the helper's line protocol: reads the cookie from stdin, asks for
the password with a PAM prompt, and answers SUCCESS for
$TUNA_POLKIT_TEST_PASSWORD (default "tuna-proof"), else FAILURE.

$TUNA_POLKIT_TEST_PASSWORD_FILE names a file with the password to accept
instead, read at each request, so that it can change while the session runs.
Each password that arrives is appended, on a line of its own, to the file
$TUNA_POLKIT_TEST_RECEIVED_FILE names. A dismissed dialog sends none.
"""
import os
import sys

if len(sys.argv) != 2:
    sys.exit(2)
cookie = sys.stdin.readline()
print("PAM_PROMPT_ECHO_OFF Password: ", flush=True)
answer = sys.stdin.readline()
password = answer.rstrip("\n")
received = os.environ.get("TUNA_POLKIT_TEST_RECEIVED_FILE")
if received and answer:
    with open(received, "a", encoding="utf-8") as log:
        log.write(password + "\n")
want = os.environ.get("TUNA_POLKIT_TEST_PASSWORD", "tuna-proof")
expected = os.environ.get("TUNA_POLKIT_TEST_PASSWORD_FILE")
if expected:
    with open(expected, encoding="utf-8") as file:
        want = file.read().rstrip("\n")
print("SUCCESS" if cookie.strip() and password == want else "FAILURE", flush=True)
