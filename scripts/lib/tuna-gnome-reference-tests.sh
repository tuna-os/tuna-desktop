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
                if [ "$TUNA_GREF_TEST_MODE" = js-error ]; then
                    printf 'GREF workspace stage switch\nJS ERROR: fake crash\nfake D-Bus noise\n'
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = sampler-error ]; then
                    printf 'GREF workspace error: fake boom\n'
                    # The sampler's record, in the directory mounted at /out.
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z)
                                printf '{"stage":"switch","error":"fake boom\\n100%% broken"}\n' \
                                    >"${arg%:/out:Z}/workspace-motion.json"
                                ;;
                        esac
                    done
                    # Noise that pushes the cause out of the log tail.
                    for _ in $(seq 200); do printf 'fake D-Bus noise\n'; done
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

# The failure shows as exactly one GitHub annotation, on one line.
check_annotation() {
    mode="$1"
    expected="::error title=GNOME 51 reference capture::$2"
    got="$(grep '^::error ' "$TMP/$mode.stderr" || true)"
    if [ "$got" != "$expected" ]; then
        printf '%s: expected annotation:\n%s\ngot:\n%s\n' "$mode" "$expected" "$got" >&2
        exit 1
    fi
}

check_failure_log fail-twice 'fake GNOME diagnostic from attempt 2'
grep -Fq 'fake GNOME diagnostic from attempt 1' "$TMP/out-fail-twice/gnome-shell.1.log"
check_annotation fail-twice 'workspace-motion.js stage=unknown: no GREF line'
check_failure_log missing-done 'fake GNOME diagnostic from attempt 1'
check_annotation missing-done 'workspace-motion.js stage=unknown: no GREF line'
check_failure_log js-error 'fake GNOME diagnostic from attempt 1'
check_annotation js-error 'workspace-motion.js stage=unknown: JS ERROR: fake crash'
check_failure_log sampler-error 'fake D-Bus noise'
check_annotation sampler-error 'workspace-motion.js stage=switch: fake boom 100%25 broken'
for log in gnome-shell.1.log gnome-shell.log; do
    grep -A 1 -F -- "----- errors in $log -----" "$TMP/sampler-error.stderr" |
        grep -Fxq 'GREF workspace error: fake boom'
done

mkdir -p "$TMP/success" "$TMP/out-success"
TUNA_GREF_TEST_MODE=success TUNA_GREF_TEST_DIR="$TMP/success" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --workspace-motion --out "$TMP/out-success" >"$TMP/success.stdout" 2>"$TMP/success.stderr"
grep -Fq 'GREF workspace motion done' "$TMP/out-success/gnome-shell.log"
grep -Fq 'GREF workspace motion done' "$TMP/out-success/gnome-shell.1.log"
grep -Fq '0 GNOME 51 frames' "$TMP/success.stdout"
if grep -q '^::error ' "$TMP/success.stderr"; then
    echo 'a successful capture must not be annotated as an error' >&2
    exit 1
fi

echo 'tuna-gnome-reference tests: passed'
