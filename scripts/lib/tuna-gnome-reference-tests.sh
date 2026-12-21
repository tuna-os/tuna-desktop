#!/usr/bin/env bash
set -eu

ROOT="$(cd -- "$(dirname -- "$0")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat >"$TMP/podman" <<'STUB'
#!/usr/bin/env bash
set -eu
case "$1" in
    build) exit 0 ;;
    image) printf 'sha256:fake-image\n'; exit 0 ;;
    run)
        case " $* " in
            *" rpm -q "*) printf 'fake packages\n'; exit 0 ;;
            *"/gref/run.sh"*)
                state="${TUNA_GREF_TEST_DIR}/attempts"
                attempt=1
                if [ -f "$state" ]; then
                    attempt=$(( $(cat "$state") + 1 ))
                fi
                printf '%s\n' "$attempt" >"$state"
                printf 'fake GNOME diagnostic from attempt %s\n' "$attempt"
                if [ "$TUNA_GREF_TEST_MODE" = success ]; then
                    printf 'GREF workspace motion done\n'
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = fail-twice ]; then
                    exit 1
                fi
                exit 0
                ;;
        esac
        ;;
esac
printf 'unexpected podman invocation: %s\n' "$*" >&2
exit 2
STUB
chmod +x "$TMP/podman"

check_failure_log() {
    mode="$1"
    expected_tail="$2"
    out="$TMP/out-$mode"
    mkdir -p "$out"
    mkdir -p "$TMP/$mode"

    if TUNA_GREF_TEST_MODE="$mode" TUNA_GREF_TEST_DIR="$TMP/$mode" \
        PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
            --workspace-motion --out "$out" >"$TMP/$mode.stdout" 2>"$TMP/$mode.stderr"; then
        echo "expected $mode capture to fail" >&2
        exit 1
    fi

    grep -Fq '::group::gnome-shell.log tail' "$TMP/$mode.stderr"
    grep -Fq "$expected_tail" "$TMP/$mode.stderr"
    grep -Fq '::endgroup::' "$TMP/$mode.stderr"
}

check_failure_log fail-twice 'fake GNOME diagnostic from attempt 2'
grep -Fq 'fake GNOME diagnostic from attempt 1' "$TMP/out-fail-twice/gnome-shell.1.log"
check_failure_log missing-done 'fake GNOME diagnostic from attempt 1'

mkdir -p "$TMP/success" "$TMP/out-success"
TUNA_GREF_TEST_MODE=success TUNA_GREF_TEST_DIR="$TMP/success" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --workspace-motion --out "$TMP/out-success" >"$TMP/success.stdout" 2>"$TMP/success.stderr"
grep -Fq 'GREF workspace motion done' "$TMP/out-success/gnome-shell.log"
grep -Fq 'GREF workspace motion done' "$TMP/out-success/gnome-shell.1.log"
grep -Fq '0 GNOME 51 frames' "$TMP/success.stdout"

echo 'tuna-gnome-reference tests: passed'
