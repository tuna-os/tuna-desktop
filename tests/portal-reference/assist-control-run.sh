#!/usr/bin/env bash
set -euo pipefail
# G-ASSIST-CONTROL (ADR 0030 step 3, #1825): the helper's input, against the
# installed portal and the compositor. It is assist-consent-run.sh's session, in
# a container of its own: its last case locks the screen for good.
TUNA_ASSIST_GATE=control exec "$(dirname "$0")/assist-consent-run.sh"
