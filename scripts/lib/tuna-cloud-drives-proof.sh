# Sourced by tuna-gtk-shell-proof: the --cloud-drives-only slice, Tuna's
# Cloud Drives tile (P-EX-CLOUDDRIVE, #1978;
# crates/shell-gtk/src/cloud_drives.rs). Emulated: no service is installed
# yet, so scripts/lib/tuna-clouddrive-stub.py stands in for it. The tile
# and its menu are pressed with real pointer clicks and read from the
# accessible tree by tuna-airplane-kbd-proof.sh's ak_* helpers, which also
# name the frames (airplane-kbd-cloud-<step>.png).
#   G-QS-CLOUD-DRIVES  the tile tells up to date, syncing and error as the
#                    service does; a click sends SetPaused true and the
#                    tile unchecks with "Paused", a second one resumes;
#                    the menu lists the pause item and the folders as they
#                    are now, and Open <name> gives the folder's URI to
#                    the handler for folders and closes the panel
#   G-QS-CLOUD-DRIVES-ABSENT  no tile without the service, while it lists
#                    no folder, and after it leaves the bus

CD_LOG="$ARTIFACTS/clouddrive-calls"
CD_OPENED="$ARTIFACTS/cloud-folder-opened"

# Before the shell starts: the private session's handler for folders
# records what it is asked to open. GIO turns a file: URI into a local path
# even for %u, unless the entry sets X-GIO-NoFuse; with it the handler gets
# the URI as the shell launched it.
cloud_drives_handler() {
    rm -f "$CD_OPENED"
    cat >"$ARTIFACTS/bin/tuna-folder-probe" <<CD_HANDLER
#!/bin/sh
printf '%s\\n' "\$@" >"$CD_OPENED"
CD_HANDLER
    chmod +x "$ARTIFACTS/bin/tuna-folder-probe"
    cat >"$XDG_DATA_HOME/applications/tuna-folder-probe.desktop" <<CD_ENTRY
[Desktop Entry]
Name=Tuna Folder Probe
Exec=$ARTIFACTS/bin/tuna-folder-probe %u
Type=Application
MimeType=inode/directory;
NoDisplay=true
X-GIO-NoFuse=true
CD_ENTRY
    # The file ends in its [Default Applications] group.
    echo 'inode/directory=tuna-folder-probe.desktop;' >>"$ARTIFACTS/config/mimeapps.list"
}

# cd_set GATE STATE FILES FOLDERS: change the stand-in's service.
cd_set() {
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.Set "$2" "$3" "$4" >/dev/null ||
        fail "$1" "could not set the cloud drive stand-in to $2"
}

# The tile showing with checked state $1 and subtitle $2.
cd_tile() {
    printf '(%s) and any(.[]; .name == "%s" and .role == "label" and .showing)' \
        "$(ak_toggle "Cloud Drives" "$1")" "$2"
}

# A showing menu item named $1.
cd_item() {
    printf 'any(.[]; .name == "%s" and .showing and (.role == "push button" or .role == "button"))' "$1"
}

# cd_called GATE PATTERN: the shell's own process made a call matching
# PATTERN.
cd_called() {
    for _ in $(seq 1 20); do
        grep -Eq " call $2 pid=[0-9]+ comm=tuna-shell-gtk\$" "$CD_LOG" 2>/dev/null && return 0
        sleep 0.25
    done
    fail "$1" "no '$2' call from tuna-shell-gtk; last was '$(tail -n 1 "$CD_LOG" 2>/dev/null)'"
}

cloud_drives_gates() {
    # A name that must be escaped in a URI.
    cd_root="$ARTIFACTS/Proof Drive #1 100%"
    mkdir -p "$cd_root"

    # G-QS-CLOUD-DRIVES-ABSENT, before the service and without a folder.
    ak_open_qs cloud-no-service G-QS-CLOUD-DRIVES-ABSENT
    jq -e "$(ak_absent "Cloud Drives")" "$ARTIFACTS/a11y-ak-cloud-no-service.json" >/dev/null ||
        fail G-QS-CLOUD-DRIVES-ABSENT "a tile shows without a cloud drive service"
    : >"$CD_LOG"
    "$PY" "$ROOT/scripts/lib/tuna-clouddrive-stub.py" "$CD_LOG" \
        >"$ARTIFACTS/clouddrive-stub.log" 2>&1 &
    CD_STUB_PID=$!
    for _ in $(seq 1 20); do grep -q ready "$ARTIFACTS/clouddrive-stub.log" 2>/dev/null && break; sleep 0.25; done
    grep -q ready "$ARTIFACTS/clouddrive-stub.log" ||
        fail G-QS-CLOUD-DRIVES-ABSENT "the cloud drive stand-in did not start"
    cd_called G-QS-CLOUD-DRIVES-ABSENT "ListFolders \(\)"
    cd_called G-QS-CLOUD-DRIVES-ABSENT "GetStatus \(\)"
    sleep 1
    ak_dump cloud-no-folder ||
        fail G-QS-CLOUD-DRIVES-ABSENT "could not read the shell's accessible tree"
    jq -e "($(ak_absent "Cloud Drives")) and (($(ak_toggle "Dark Style" false)) or ($(ak_toggle "Dark Style" true)))" \
        "$ARTIFACTS/a11y-ak-cloud-no-folder.json" >/dev/null ||
        fail G-QS-CLOUD-DRIVES-ABSENT "a tile shows for a service without a folder"

    # G-QS-CLOUD-DRIVES
    cd_set G-QS-CLOUD-DRIVES syncing 1 "[('First Name', '$cd_root')]"
    ak_until cloud-first "$(cd_tile true "Syncing 1 file")" ||
        fail G-QS-CLOUD-DRIVES "no checked tile with 'Syncing 1 file' once the service has a folder"
    cd_set G-QS-CLOUD-DRIVES up-to-date 0 "[('First Name', '$cd_root')]"
    ak_until cloud-up-to-date "$(cd_tile true "Up to date")" ||
        fail G-QS-CLOUD-DRIVES "the tile does not say 'Up to date'"
    ak_frame cloud-01-up-to-date
    cd_set G-QS-CLOUD-DRIVES syncing 3 "[('First Name', '$cd_root')]"
    ak_until cloud-syncing "$(cd_tile true "Syncing 3 files")" ||
        fail G-QS-CLOUD-DRIVES "the tile does not say 'Syncing 3 files'"
    ak_click cloud-click-pause "Cloud Drives" || fail G-QS-CLOUD-DRIVES "could not find the Cloud Drives tile"
    cd_called G-QS-CLOUD-DRIVES "SetPaused \(true,\)"
    ak_until cloud-paused "$(cd_tile false Paused)" ||
        fail G-QS-CLOUD-DRIVES "the tile is not unchecked with 'Paused'"
    ak_frame cloud-02-paused
    ak_click cloud-click-resume "Cloud Drives" || fail G-QS-CLOUD-DRIVES "could not find the Cloud Drives tile"
    cd_called G-QS-CLOUD-DRIVES "SetPaused \(false,\)"
    ak_until cloud-resumed "$(cd_tile true "Syncing 3 files")" ||
        fail G-QS-CLOUD-DRIVES "the tile is not checked again after resuming"
    [ "$(grep -c " call SetPaused " "$CD_LOG")" = 2 ] ||
        fail G-QS-CLOUD-DRIVES "two clicks did not make exactly two SetPaused calls"
    cd_set G-QS-CLOUD-DRIVES error 1 "[('First Name', '$cd_root')]"
    ak_until cloud-error "$(cd_tile true "Sync error")" ||
        fail G-QS-CLOUD-DRIVES "the tile does not say 'Sync error'"
    # The same status, so no signal: only opening the menu tells the name.
    cd_set G-QS-CLOUD-DRIVES error 1 "[('Proof Drive', '$cd_root')]"
    ak_click cloud-menu "Cloud Drives Menu" || fail G-QS-CLOUD-DRIVES "could not find the tile's menu button"
    ak_until cloud-menu-open "$(cd_item "Pause Syncing") and $(cd_item "Open Proof Drive")" ||
        fail G-QS-CLOUD-DRIVES "the menu does not list Pause Syncing and Open Proof Drive"
    ak_frame cloud-03-menu
    ak_click cloud-click-open "Open Proof Drive" || fail G-QS-CLOUD-DRIVES "could not find Open Proof Drive"
    for _ in $(seq 1 20); do [ -s "$CD_OPENED" ] && break; sleep 0.25; done
    cd_uri="$("$PY" -c 'import pathlib, sys; print(pathlib.Path(sys.argv[1]).as_uri())' "$cd_root")"
    [ "$(cat "$CD_OPENED" 2>/dev/null)" = "$cd_uri" ] ||
        fail G-QS-CLOUD-DRIVES "the folder handler got '$(cat "$CD_OPENED" 2>/dev/null)', not '$cd_uri'"
    ak_until cloud-panel-closed "$(ak_absent "Dark Style")" ||
        fail G-QS-CLOUD-DRIVES "quick settings stayed open after opening the folder"
    pass G-QS-CLOUD-DRIVES "(emulated service) the tile says Up to date, Syncing 3 files and Sync error as the service does; real clicks send SetPaused true then false from tuna-shell-gtk and the tile unchecks with Paused and checks again; the menu lists Pause Syncing and the current folder, and Open gives its escaped URI to the folder handler and closes the panel"

    # G-QS-CLOUD-DRIVES-ABSENT, after the service leaves.
    ak_open_qs cloud-reopened G-QS-CLOUD-DRIVES-ABSENT
    ak_until cloud-before-leaving "$(cd_tile true "Sync error")" ||
        fail G-QS-CLOUD-DRIVES-ABSENT "the tile was not showing before the service left"
    kill "$CD_STUB_PID"
    wait "$CD_STUB_PID" 2>/dev/null || true
    CD_STUB_PID=""
    ak_until cloud-left "$(ak_absent "Cloud Drives") and (($(ak_toggle "Dark Style" false)) or ($(ak_toggle "Dark Style" true)))" ||
        fail G-QS-CLOUD-DRIVES-ABSENT "the tile stayed after the service left the bus"
    ak_frame cloud-04-absent
    pass G-QS-CLOUD-DRIVES-ABSENT "(emulated service) no Cloud Drives tile without the service, while it lists no folder, or after it leaves the bus"
    xdotool key Escape
    sleep 1
}
