# shellcheck shell=sh
# Sourced by scripts/tuna-gtk-shell-proof: the extensions' listing
# pictures (share/tuna/extensions/screenshots, docs/extensions.md
# "Screenshots") and the gates for the ports that had none. Every picture
# is taken inside a gate, after its assertions, so it shows proven
# behaviour. scripts/tuna-extension-screenshots copies them into the tree.

# extension_shot ID NAME left|center|right [HEIGHT]: an 800-pixel-wide
# cut of the top of the screen, where the shell draws what extensions add,
# 600 pixels high unless a long menu needs more.
extension_shot() {
    # Only the slice has the clean desktop the pictures are taken on.
    [ "$EXTENSIONS_ONLY" = 1 ] || return 0
    case "$3" in
        left) shot_x=0 ;;
        center) shot_x=240 ;;
        right) shot_x=480 ;;
    esac
    shot_dir="$ARTIFACTS/extension-screenshots/$1"
    mkdir -p "$shot_dir"
    sleep 1
    scrot -o "$shot_dir/.full.png" >/dev/null
    "$PY" -c 'import sys
from PIL import Image
x = int(sys.argv[3])
Image.open(sys.argv[1]).convert("RGB").crop((x, 0, x + 800, int(sys.argv[4]))).save(sys.argv[2], optimize=True)' \
        "$shot_dir/.full.png" "$shot_dir/$2.png" "$shot_x" "${4:-600}" ||
        fail G-EXTENSION-SCREENSHOTS "could not cut $1/$2.png"
    rm -f "$shot_dir/.full.png"
}

# port_start ID BINARY SCHEMA|"" [VAR=VALUE...]: enable a port from a user
# manifest whose wrapper gives it the stand-ins' environment.
port_start() {
    port_id="$1"
    port_bin="${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/$2"
    [ -x "$port_bin" ] || port_bin="/usr/libexec/tuna-extensions/$2"
    port_schema="$3"
    shift 3
    port_dir="$ARTIFACTS/$port_id"
    port_manifest="$XDG_DATA_HOME/tuna/extensions/$port_id.toml"
    mkdir -p "$port_dir/schemas" "$XDG_DATA_HOME/tuna/extensions"
    if [ -n "$port_schema" ]; then
        cp "$ROOT/share/tuna/extensions/schemas/$port_schema.gschema.xml" "$port_dir/schemas/"
        glib-compile-schemas "$port_dir/schemas"
    fi
    {
        printf '#!/bin/sh\n'
        printf 'export TUNA_EXTENSION_SCHEMA_DIR="%s" GSETTINGS_BACKEND="%s"\n' \
            "$port_dir/schemas" "$GSETTINGS_BACKEND"
        for port_var in "$@"; do printf 'export %s="%s"\n' "${port_var%%=*}" "${port_var#*=}"; done
        printf 'exec "%s"\n' "$port_bin"
    } >"$port_dir/wrapper"
    chmod +x "$port_dir/wrapper"
    # A sandboxed port is granted its manifest's needs only: add the
    # wrapper, stand-ins and keyfile settings, and the built binary.
    sed -e "s|^exec = .*|exec = \"$port_dir/wrapper\"|" \
        -e "s|^fs-read = \[|&\"$ARTIFACTS\", \"$(dirname "$port_bin")\", |" \
        "$ROOT/share/tuna/extensions/$port_id.toml" >"$port_manifest"
    tuna_gsettings_set org.tuna.shell.extensions enabled-extensions "['$port_id']"
}

port_stop() {
    xdotool key Escape
    tuna_gsettings_set org.tuna.shell.extensions enabled-extensions "[]"
    rm -f "$port_manifest"
}

# port_wait NAME: until something called NAME shows.
port_wait() {
    for _ in $(seq 1 40); do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$port_dir/a11y.json" 20 >/dev/null 2>&1
        showing "$port_dir/a11y.json" "$1" && return 0
        sleep 0.5
    done
    return 1
}

# port_gone NAME: until nothing called NAME shows.
port_gone() {
    for _ in $(seq 1 40); do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$port_dir/a11y.json" 20 >/dev/null 2>&1 &&
            hidden "$port_dir/a11y.json" "$1" && return 0
        sleep 0.5
    done
    return 1
}

port_press() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$port_dir/a11y.json" 20 --press "$1" >/dev/null 2>&1
}

# Installed, the package's own manifests shadow the user copies the
# stand-ins need, so these gates run on source builds only.
port_skip() {
    [ "$INSTALLED_PACKAGE" = 1 ] || [ "$GRID_CANCEL_ONLY" = 1 ] || return 1
    echo "tuna-gtk-shell-proof: $1 skipped (source build only)"
}

# manifest_sandboxed FILE: it declares [sandbox] and reads dconf settings.
# Whether Landlock is in force depends on the runner's kernel.
manifest_sandboxed() {
    grep -qx '\[sandbox\]' "$1" && grep -q '^fs-read = \[.*"~/\.config/dconf"' "$1"
}

# manifest_talks_to FILE NAME: its `dbus-talk` lists the bus name NAME, so
# the port reaches it only through the D-Bus filter.
manifest_talks_to() {
    grep '^dbus-talk = \[' "$1" | grep -qF "\"$2\""
}

syncthing_gate() {
    port_skip G-EXT-SYNCTHING && return 0
    st_dir="$ARTIFACTS/syncthing-standin"
    mkdir -p "$st_dir/bin" "$st_dir/www/rest/noauth"
    printf '{"status": "OK"}' >"$st_dir/www/rest/noauth/health"
    # The user unit, running.
    printf '#!/bin/sh\necho LoadState=loaded\necho ActiveState=active\n' >"$st_dir/bin/systemctl"
    chmod +x "$st_dir/bin/systemctl"
    "$PY" -m http.server 8384 --bind 127.0.0.1 --directory "$st_dir/www" >"$st_dir/http.log" 2>&1 &
    st_pid=$!
    # The port polls once a minute: the health check must answer the first.
    for _ in $(seq 1 40); do curl -fsS http://127.0.0.1:8384/rest/noauth/health >/dev/null 2>&1 && break; sleep 0.25; done
    port_start org.tuna.extensions.Syncthing tuna-ext-syncthing \
        org.gnome.shell.extensions.syncthing-toggle "PATH=$st_dir/bin:$PATH"
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    port_wait "Sync Folder" && port_wait "Running" || {
        kill "$st_pid" 2>/dev/null || true
        port_stop
        fail G-EXT-SYNCTHING "no running Sync Folder tile"
    }
    extension_shot org.tuna.extensions.Syncthing tile right
    kill "$st_pid" 2>/dev/null || true
    port_stop
    pass G-EXT-SYNCTHING "the Sync Folder tile reports a running unit whose health check answers"
}

budslink_gate() {
    port_skip G-EXT-BUDSLINK && return 0
    bl_dir="$ARTIFACTS/budslink-standin"
    mkdir -p "$bl_dir"
    "$PY" "$ROOT/scripts/lib/tuna-budslink-mock.py" >"$bl_dir/mock.log" 2>&1 &
    bl_pid=$!
    for _ in $(seq 1 20); do grep -q owns "$bl_dir/mock.log" && break; sleep 0.5; done
    # BlueZ is on the system bus: point the port's at the session bus, the
    # filtered one its wrapper sees at run time, not this shell's real bus.
    port_start org.tuna.extensions.BudsLink tuna-ext-budslink \
        org.gnome.shell.extensions.BudsLink-Companion \
        "DBUS_SYSTEM_BUS_ADDRESS=\$DBUS_SESSION_BUS_ADDRESS"
    port_wait "Pixel Buds Pro 80%" || {
        kill "$bl_pid" 2>/dev/null || true
        port_stop
        fail G-EXT-BUDSLINK "no BudsLink menu button for the connected earbuds"
    }
    port_press "Pixel Buds Pro 80%"
    port_wait "Noise Cancellation" && port_wait "Ambient Level" && port_wait "Left, Left 80%" || {
        kill "$bl_pid" 2>/dev/null || true
        port_stop
        fail G-EXT-BUDSLINK "the earbuds' menu did not open with its rows"
    }
    { manifest_sandboxed "$port_manifest" && manifest_talks_to "$port_manifest" org.bluez; } || {
        kill "$bl_pid" 2>/dev/null || true
        port_stop
        fail G-EXT-BUDSLINK "the BudsLink manifest does not declare its sandbox needs"
    }
    extension_shot org.tuna.extensions.BudsLink menu right
    kill -USR1 "$bl_pid"
    port_wait "Pixel Buds Pro 70%" || {
        kill "$bl_pid" 2>/dev/null || true
        port_stop
        fail G-EXT-BUDSLINK "the menu did not follow the battery level the app signalled"
    }
    kill "$bl_pid" 2>/dev/null || true
    port_stop
    pass G-EXT-BUDSLINK "connected supported earbuds put BudsLink's menu in the top bar with their controls, and it follows the app's signals"
}

# power_status_start DAYS true|false: the port, with `power-button` so set,
# on a machine up for an hour whose update was staged DAYS days ago. The
# shell, not the port, reads the root.
power_status_start() {
    mkdir -p "$TUNA_SYSTEM_STATUS_ROOT/proc" "$TUNA_SYSTEM_STATUS_ROOT/run/ostree" "$ps_dir/schemas"
    echo "3600.00 3600.00" >"$TUNA_SYSTEM_STATUS_ROOT/proc/uptime"
    touch -d "$1 days ago" "$TUNA_SYSTEM_STATUS_ROOT/run/ostree/staged-deployment"
    cp "$ROOT/share/tuna/extensions/schemas/org.tuna.extensions.power-status.gschema.xml" "$ps_dir/schemas/"
    glib-compile-schemas "$ps_dir/schemas"
    GSETTINGS_SCHEMA_DIR="$ps_dir/schemas" gsettings set org.tuna.extensions.power-status power-button "$2"
    port_start org.tuna.extensions.PowerStatus tuna-ext-power-status org.tuna.extensions.power-status
}

power_status_stop() {
    port_stop
    rm -f "$TUNA_SYSTEM_STATUS_ROOT/run/ostree/staged-deployment" "$TUNA_SYSTEM_STATUS_ROOT/proc/uptime"
    GSETTINGS_SCHEMA_DIR="$ps_dir/schemas" gsettings reset org.tuna.extensions.power-status power-button
}

power_status_fail() {
    power_status_stop
    fail G-EXT-POWER-STATUS "$1"
}

# power_status_icon NAME warning|error: the top-bar button NAME is described,
# and drawn, in that tone.
power_status_icon() {
    for _ in $(seq 1 20); do
        port_wait "$1" && scrot -o "$ps_dir/icon-$2.png" >/dev/null &&
            "$PY" "$ROOT/scripts/lib/tuna-icon-tone.py" "$port_dir/a11y.json" \
                "$ps_dir/icon-$2.png" "$1" "$2" >"$ps_dir/icon-$2.txt" 2>&1 && return 0
        sleep 0.5
    done
    power_status_fail "the top-bar icon '$1' is not in the $2 tone: $(cat "$ps_dir/icon-$2.txt" 2>/dev/null)"
}

# power_status_toned warning|error: open Quick Settings and check that the
# power button is marked, and that its corner of the menu has that colour.
power_status_toned() {
    xdotool key Escape
    sleep 0.5
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    port_wait "Power Off Menu"
    for _ in $(seq 1 20); do
        jq -e 'any(.[]; .showing and .description == "marked by Power Status")' \
            "$port_dir/a11y.json" >/dev/null && break
        port_wait "Power Off Menu"
        sleep 0.5
    done
    jq -e 'any(.[]; .showing and .description == "marked by Power Status")' \
        "$port_dir/a11y.json" >/dev/null || {
        power_status_fail "the power button is not marked for the restart"
    }
    sleep 1
    scrot -o "$ps_dir/$1.png" >/dev/null
    "$PY" -c 'import sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
corner = image.crop((image.width - 400, 40, image.width, 110))
data = corner.tobytes()
found = {"warning": 0, "error": 0}
for r, g, b in zip(data[::3], data[1::3], data[2::3]):
    if r > 150 and b < 90:
        if g < 90:
            found["error"] += 1
        elif g > 110:
            found["warning"] += 1
print(sys.argv[2], found)
want = found.pop(sys.argv[2])
sys.exit(want < 400 or max(found.values()) > want // 10)' "$ps_dir/$1.png" "$1" || {
        power_status_fail "the power button is not drawn in the $1 tone"
    }
}

power_status_gate() {
    port_skip G-EXT-POWER-STATUS && return 0
    ps_dir="$ARTIFACTS/power-status-standin"
    mkdir -p "$ps_dir"
    # Staged just now: a yellow top-bar icon.
    power_status_start 0 false
    ps_name="Restart to finish updating"
    power_status_icon "$ps_name" warning
    manifest_talks_to "$port_manifest" org.gnome.SessionManager ||
        power_status_fail "the Power Status manifest does not declare the session manager"
    port_press "$ps_name"
    port_wait "Restart…" || power_status_fail "the menu has no Restart row"
    extension_shot org.tuna.extensions.PowerStatus menu right
    power_status_stop
    port_gone "$ps_name" ||
        fail G-EXT-POWER-STATUS "the restart menu stayed after the port was disabled"
    # Staged 8 days ago: red.
    power_status_start 8 false
    power_status_icon "Restart recommended: update waiting 8 days" error
    power_status_stop
    # With `power-button`, the power button is marked instead.
    power_status_start 0 true
    power_status_toned warning
    port_gone "$ps_name" || power_status_fail "the top-bar icon showed beside the marked power button"
    extension_shot org.tuna.extensions.PowerStatus power-button right
    power_status_stop
    power_status_start 8 true
    power_status_toned error
    power_status_stop
    pass G-EXT-POWER-STATUS "a staged update shows a yellow restart icon in the top bar, red once it has waited a week, or with power-button colours the power button so instead"
}
