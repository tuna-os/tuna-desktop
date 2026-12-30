# Sourced by tuna-gtk-shell-proof: the --cloud-drives-only slice, Tuna's
# Cloud Drives tile and notifications (P-EX-CLOUDDRIVE, #1978;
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
#   G-QS-CLOUD-DRIVES-REASON  a pause the service made by itself unchecks the
#                    tile, which names a metered connection or power saver
#                    and follows a change of the reason alone; a click sends
#                    one SetPaused false and the tile checks again
#   G-QS-CLOUD-DRIVES-ABSENT  no tile without the service, while it lists
#                    no folder, and after it leaves the bus
#   G-CLOUD-DRIVES-NOTIFY  a conflict below a drive's folder shows a banner
#                    whose Show Conflict has the shell ask the file manager
#                    (the same stand-in) for both versions; one outside
#                    shows nothing; two share one notification with their
#                    count; a repeated error shows one, gone once up to date
#   G-CLOUD-DRIVES-HELD  held files show a notification and a menu item;
#                    both open a dialog that lists them; Not Now and Escape
#                    send nothing; Upload sends one AcceptLocalFiles with
#                    exactly those paths, and the item goes away
#   G-CLOUD-DRIVES-UNSYNCED  with no folder listed and no tile, a count of 0
#                    shows that the account is no longer connected; a count
#                    of 2 replaces it, naming the folder; so does -1, without
#                    Remove Folder, and it stays after the service leaves
#   G-CLOUD-DRIVES-REMOVE  Remove Folder, also in the date menu after the
#                    banner timed out, opens a dialog that lists the
#                    unsynced files; Cancel and Escape send no RemoveFolder;
#                    after the list changed, Move to Trash removes nothing
#                    and Review Again lists anew; then it sends exactly the
#                    listed paths, once, and the notification goes
# The notification gate finds, expands and clicks its banners with
# tuna-gtk-notifications-proof.sh's gn_* helpers, whose dumps are named
# a11y-gtk-notify-cloud-<step>.json. The tile's gates run with banners off:
# ak_locate finds the quick settings card by its pixels.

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

# cd_reason GATE REASON: change only the stand-in's pause reason.
cd_reason() {
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.SetPauseReason "$2" >/dev/null ||
        fail "$1" "could not set the cloud drive stand-in's pause reason to $2"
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

# cd_start GATE LOG: start the stand-in, its output in LOG, and wait until
# the shell has asked it for everything.
cd_start() {
    : >"$CD_LOG"
    "$PY" "$ROOT/scripts/lib/tuna-clouddrive-stub.py" "$CD_LOG" >"$2" 2>&1 &
    CD_STUB_PID=$!
    for _ in $(seq 1 20); do grep -q ready "$2" 2>/dev/null && break; sleep 0.25; done
    grep -q ready "$2" || fail "$1" "the cloud drive stand-in did not start"
    cd_called "$1" "ListFolders \(\)"
    cd_called "$1" "GetStatus \(\)"
}

cd_stop() {
    kill "$CD_STUB_PID"
    wait "$CD_STUB_PID" 2>/dev/null || true
    CD_STUB_PID=""
}

# cd_conflict FILE COPY: the stand-in signals a conflict.
cd_conflict() {
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.Conflict "$1" "$2" >/dev/null ||
        fail G-CLOUD-DRIVES-NOTIFY "could not signal a conflict"
}

cd_uri() {
    "$PY" -c 'import pathlib, sys; print(pathlib.Path(sys.argv[1]).as_uri())' "$1"
}

# Open the date menu, whose list shows every notification.
cd_open_list() {
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    ak_until "$1" 'any(.[]; .name == "Clear all notifications" and .showing)' ||
        fail G-CLOUD-DRIVES-NOTIFY "the date menu lists no notification ($1)"
}

# The list shows one card titled $1 and no group, which would hide others.
cd_only() {
    printf '([.[] | select(.role == "label" and .showing and .name == "%s")] | length == 1) and (any(.[]; .showing and (.description | endswith("notifications, collapsed"))) | not)' "$1"
}

# Empty the open list, close it and take the pointer off the banners.
cd_clear_list() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ak-$1.json" 20 --press "Clear all notifications" ||
        fail G-CLOUD-DRIVES-NOTIFY "could not press Clear ($1)"
    ak_until "$1" 'any(.[]; .name == "No Notifications" and .showing)' ||
        fail G-CLOUD-DRIVES-NOTIFY "Clear did not empty the list ($1)"
    cd_close_list "$1"
}

cd_close_list() {
    xdotool key Escape
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    ak_until "$1" 'any(.[]; .name == "No Notifications" and .showing) | not' ||
        fail G-CLOUD-DRIVES-NOTIFY "the date menu stayed open ($1)"
}

cloud_drives_notify_gate() {
    cd_one="Two Versions of a File Were Kept"
    cd_two="Two Versions of 2 Files Were Kept"
    cd_failed="Cloud Drives Could Not Sync"
    tuna_gsettings_set org.gnome.desktop.notifications show-banners true
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    cd_start G-CLOUD-DRIVES-NOTIFY "$ARTIFACTS/clouddrive-notify-stub.log"
    # The status stays up to date, so only the conflict's own read of the
    # folders tells the shell of this one.
    cd_set G-CLOUD-DRIVES-NOTIFY up-to-date 0 "[('Proof Drive', '$cd_root')]"

    # Outside the folder, in a sibling whose name starts the same.
    : >"$CD_LOG"
    cd_conflict "$cd_root other/a.txt" "$cd_root other/a conflict.txt"
    cd_called G-CLOUD-DRIVES-NOTIFY "ListFolders \(\)"
    sleep 1
    gn_dump cloud-outside G-CLOUD-DRIVES-NOTIFY
    jq -e 'any(.[]; .showing and (.name | startswith("Two Versions"))) | not' \
        "$ARTIFACTS/a11y-gtk-notify-cloud-outside.json" >/dev/null ||
        fail G-CLOUD-DRIVES-NOTIFY "a conflict outside the drive's folder was shown"

    # Names that must be escaped in a URI and in markup.
    cd_file="$cd_root/sub/Report <b> #1.txt"
    cd_copy="$cd_root/sub/Report <b> #1 conflict.txt"
    cd_conflict "$cd_file" "$cd_copy"
    gn_wait_banner G-CLOUD-DRIVES-NOTIFY cloud-one "$cd_one"
    showing "$ARTIFACTS/a11y-gtk-notify-cloud-one.json" "Report <b> #1.txt and Report <b> #1 conflict.txt" ||
        fail G-CLOUD-DRIVES-NOTIFY "the banner does not give the two file names"
    showing "$ARTIFACTS/a11y-gtk-notify-cloud-one.json" "Cloud Drives" ||
        fail G-CLOUD-DRIVES-NOTIFY "the banner is not from Cloud Drives"
    gn_expand G-CLOUD-DRIVES-NOTIFY cloud-one "$cd_one" "Show Conflict"
    ak_frame cloud-05-conflict
    gn_at="$(gn_point cloud-one-expanded "Show Conflict")" ||
        fail G-CLOUD-DRIVES-NOTIFY "Show Conflict has no place on screen"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    cd_called G-CLOUD-DRIVES-NOTIFY "ShowItems .*"
    cd_shown="call ShowItems (['$(cd_uri "$cd_file")', '$(cd_uri "$cd_copy")'], '') pid="
    if [ "$(grep -c " call ShowItems " "$CD_LOG")" != 1 ] || ! grep -Fq "$cd_shown" "$CD_LOG"; then
        fail G-CLOUD-DRIVES-NOTIFY "not one '$cd_shown' but '$(grep " call ShowItems " "$CD_LOG")'"
    fi
    # Acted on from its banner, it left the date menu too. An empty list
    # has no Clear button.
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    ak_until cloud-list-shown "any(.[]; (.name == \"Clear all notifications\" or .name == \"No Notifications\") and .showing) and (any(.[]; .showing and .name == \"$cd_one\") | not)" ||
        fail G-CLOUD-DRIVES-NOTIFY "the notification acted on stayed in the date menu"
    if jq -e 'any(.[]; .name == "No Notifications" and .showing)' "$ARTIFACTS/a11y-ak-cloud-list-shown.json" >/dev/null; then
        cd_close_list cloud-list-cleared
    else
        cd_clear_list cloud-list-cleared
    fi

    # That one was acted on, so these two count from one.
    cd_conflict "$cd_root/b.txt" "$cd_root/b conflict.txt"
    cd_conflict "$cd_root/c.txt" "$cd_root/c conflict.txt"
    gn_wait_banner G-CLOUD-DRIVES-NOTIFY cloud-two "$cd_two"
    showing "$ARTIFACTS/a11y-gtk-notify-cloud-two.json" "Newest: c.txt" ||
        fail G-CLOUD-DRIVES-NOTIFY "the banner does not name the newest file"
    ak_frame cloud-06-conflicts
    cd_open_list cloud-list-two
    ak_until cloud-list-two "$(cd_only "$cd_two") and (any(.[]; .showing and .name == \"$cd_one\") | not)" ||
        fail G-CLOUD-DRIVES-NOTIFY "two conflicts did not share one notification"
    cd_clear_list cloud-list-two-cleared

    cd_set G-CLOUD-DRIVES-NOTIFY error 1 "[('Proof Drive', '$cd_root')]"
    gn_wait_banner G-CLOUD-DRIVES-NOTIFY cloud-error "$cd_failed"
    ak_frame cloud-07-error
    cd_set G-CLOUD-DRIVES-NOTIFY syncing 1 "[('Proof Drive', '$cd_root')]"
    cd_set G-CLOUD-DRIVES-NOTIFY error 1 "[('Proof Drive', '$cd_root')]"
    sleep 1
    cd_open_list cloud-list-error
    ak_until cloud-list-error "$(cd_only "$cd_failed")" ||
        fail G-CLOUD-DRIVES-NOTIFY "error, syncing, error did not leave one notification"
    cd_set G-CLOUD-DRIVES-NOTIFY up-to-date 0 "[('Proof Drive', '$cd_root')]"
    ak_until cloud-list-over "any(.[]; .name == \"No Notifications\" and .showing) and (any(.[]; .showing and .name == \"$cd_failed\") | not)" ||
        fail G-CLOUD-DRIVES-NOTIFY "the error notification stayed once up to date"
    cd_close_list cloud-list-closed
    cd_stop
    pass G-CLOUD-DRIVES-NOTIFY "(emulated service and file manager) a conflict below the drive's folder shows a banner with both file names, and a real click on Show Conflict makes tuna-shell-gtk call ShowItems with the two escaped URIs; one outside the folder shows nothing; two conflicts share one notification that counts 2 files; error, syncing, error shows one notification, which goes at up to date"
}

# The number of the shell's modal dialogs on screen.
cd_dialogs() {
    cstate "([.layers[] | select(.namespace == \"tuna-mount-operation\")] | length) == $1" \
        "$1 cloud drive dialogs" 10
}

# cd_dialog_click STEP NAME: a real click on the dialog's button NAME.
cd_dialog_click() {
    ak_dump "$1" || return 1
    cd_at="$(jq -r --arg n "$2" '[.[] | select(.name == $n and .showing and .bounds != null and (.role == "push button" or .role == "button"))][0]
        | select(. != null) | "\(.bounds[0] + .bounds[2] / 2 | floor) \(.bounds[1] + .bounds[3] / 2 | floor)"' \
        "$ARTIFACTS/a11y-ak-$1.json")"
    cd_layer="$(jq -r '.layers[] | select(.namespace == "tuna-mount-operation") | "\(.rect[0]) \(.rect[1])"' "$CSTATE")"
    [ -n "$cd_at" ] && [ -n "$cd_layer" ] || return 1
    read -r cd_x cd_y cd_lx cd_ly <<CD_AT
$cd_at $cd_layer
CD_AT
    xdotool mousemove --window "$WID" $((cd_x + cd_lx)) $((cd_y + cd_ly))
    sleep 0.3
    xdotool click 1
}

# A showing label named $1.
cd_label() {
    printf 'any(.[]; .name == "%s" and .role == "label" and .showing)' "$1"
}

# cd_dialog_lists STEP: the dialog is up and names the drive and both files.
cd_dialog_lists() {
    cd_dialogs 1 || fail G-CLOUD-DRIVES-HELD "no dialog ($1)"
    ak_until "$1" "$(cd_label "Upload Held Files to Proof Drive?") and $(cd_label "a.txt") and $(cd_label "sub/<b> #1.txt") and $(cd_item "Not Now") and $(cd_item "Upload")" ||
        fail G-CLOUD-DRIVES-HELD "the dialog does not list the held files ($1)"
    # The fade in.
    sleep 0.5
}

cd_accepts() {
    grep -c " call AcceptLocalFiles " "$CD_LOG" || true
}

# Open the tile's menu in quick settings.
cd_open_menu() {
    ak_open_qs "$1" G-CLOUD-DRIVES-HELD
    ak_click "$1-menu" "Cloud Drives Menu" ||
        fail G-CLOUD-DRIVES-HELD "could not find the tile's menu button ($1)"
}

cloud_drives_held_gate() {
    cd_held="2 Files in Proof Drive Are Held"
    cd_review="Review 2 Held Files in Proof Drive"
    cd_paths="['$cd_root/a.txt', '$cd_root/sub/<b> #1.txt']"
    tuna_gsettings_set org.gnome.desktop.notifications show-banners true
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    cd_start G-CLOUD-DRIVES-HELD "$ARTIFACTS/clouddrive-held-stub.log"
    cd_set G-CLOUD-DRIVES-HELD up-to-date 0 "[('Proof Drive', '$cd_root')]"
    # The status does not change, so only HeldFilesChanged tells of these.
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.Hold "$cd_root" "$cd_paths" >/dev/null ||
        fail G-CLOUD-DRIVES-HELD "could not hold files"
    gn_wait_banner G-CLOUD-DRIVES-HELD cloud-held "$cd_held"
    gn_expand G-CLOUD-DRIVES-HELD cloud-held "$cd_held" "Review"
    ak_frame cloud-10-held
    gn_at="$(gn_point cloud-held-expanded "Review")" ||
        fail G-CLOUD-DRIVES-HELD "Review has no place on screen"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    cd_dialog_lists cloud-held-dialog
    ak_frame cloud-11-held-dialog
    cd_dialog_click cloud-held-not-now "Not Now" || fail G-CLOUD-DRIVES-HELD "could not click Not Now"
    cd_dialogs 0 || fail G-CLOUD-DRIVES-HELD "Not Now left the dialog up"
    sleep 1
    [ "$(cd_accepts)" = 0 ] || fail G-CLOUD-DRIVES-HELD "Not Now sent AcceptLocalFiles"

    tuna_gsettings_set org.gnome.desktop.notifications show-banners false
    cd_open_menu cloud-held-escape
    ak_until cloud-held-item "$(cd_item "$cd_review")" ||
        fail G-CLOUD-DRIVES-HELD "the menu has no '$cd_review'"
    ak_frame cloud-12-held-menu
    ak_click cloud-held-open-1 "$cd_review" || fail G-CLOUD-DRIVES-HELD "could not find $cd_review"
    cd_dialog_lists cloud-held-dialog-2
    xdotool key Escape
    cd_dialogs 0 || fail G-CLOUD-DRIVES-HELD "Escape left the dialog up"
    sleep 1
    [ "$(cd_accepts)" = 0 ] || fail G-CLOUD-DRIVES-HELD "Escape sent AcceptLocalFiles"

    cd_open_menu cloud-held-upload
    ak_click cloud-held-open-2 "$cd_review" || fail G-CLOUD-DRIVES-HELD "could not find $cd_review"
    cd_dialog_lists cloud-held-dialog-3
    cd_dialog_click cloud-held-click-upload "Upload" || fail G-CLOUD-DRIVES-HELD "could not click Upload"
    cd_called G-CLOUD-DRIVES-HELD "AcceptLocalFiles .*"
    cd_dialogs 0 || fail G-CLOUD-DRIVES-HELD "Upload left the dialog up"
    cd_sent="call AcceptLocalFiles ('$cd_root', $cd_paths) pid="
    sleep 1
    if [ "$(cd_accepts)" != 1 ] || ! grep -Fq "$cd_sent" "$CD_LOG"; then
        fail G-CLOUD-DRIVES-HELD "not one '$cd_sent' but '$(grep " call AcceptLocalFiles " "$CD_LOG")'"
    fi
    cd_open_menu cloud-held-after
    ak_until cloud-held-gone "$(cd_item "Open Proof Drive") and (any(.[]; .showing and (.name | startswith(\"Review \"))) | not)" ||
        fail G-CLOUD-DRIVES-HELD "the Review item stayed after Upload"
    xdotool key Escape
    ak_until cloud-held-closed "$(ak_absent "Dark Style")" ||
        fail G-CLOUD-DRIVES-HELD "quick settings stayed open after Escape"
    cd_stop
    pass G-CLOUD-DRIVES-HELD "(emulated service) held files show a banner and a menu item that names the drive; real clicks on Review and the item open a dialog listing the paths; Not Now and Escape send nothing; Upload makes tuna-shell-gtk call AcceptLocalFiles once with exactly those paths, and the item goes away"
}

# cd_unsynced ROOT FILES: the stand-in signals what was left unsynced.
cd_unsynced() {
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.Unsynced "$1" "int64 $2" >/dev/null ||
        fail G-CLOUD-DRIVES-UNSYNCED "could not signal a count of $2"
}

cloud_drives_unsynced_gate() {
    cd_count="2 Files in Proof Drive #1 100% Are Not Synced"
    cd_unknown="Could Not Check Proof Drive #1 100% for Unsynced Files"
    tuna_gsettings_set org.gnome.desktop.notifications show-banners true
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    # The stand-in lists no folder, as once the last drive is gone.
    cd_start G-CLOUD-DRIVES-UNSYNCED "$ARTIFACTS/clouddrive-unsynced-stub.log"

    cd_unsynced "$cd_root" 0
    gn_wait_banner G-CLOUD-DRIVES-UNSYNCED cloud-unsynced-none "Proof Drive #1 100% Is No Longer Connected"

    cd_unsynced "$cd_root" 2
    gn_wait_banner G-CLOUD-DRIVES-UNSYNCED cloud-unsynced "$cd_count"
    showing "$ARTIFACTS/a11y-gtk-notify-cloud-unsynced.json" "They stay in the folder on this device." ||
        fail G-CLOUD-DRIVES-UNSYNCED "the banner does not say that the files stay"
    ak_frame cloud-13-unsynced
    cd_open_list cloud-list-unsynced
    ak_until cloud-list-unsynced "$(cd_only "$cd_count")" ||
        fail G-CLOUD-DRIVES-UNSYNCED "the date menu does not list the count once"
    cd_close_list cloud-list-unsynced-closed

    cd_unsynced "$cd_root" -1
    gn_wait_banner G-CLOUD-DRIVES-UNSYNCED cloud-unknown "$cd_unknown"
    ak_frame cloud-14-unsynced-unknown
    cd_stop
    sleep 1
    cd_open_list cloud-list-unknown
    ak_until cloud-list-unknown "$(cd_only "$cd_unknown") and (any(.[]; .showing and .name == \"$cd_count\") | not)" ||
        fail G-CLOUD-DRIVES-UNSYNCED "the newer notification did not replace the count and stay without the service"
    cd_clear_list cloud-list-unknown-cleared
    pass G-CLOUD-DRIVES-UNSYNCED "(emulated service) with no folder listed, a count of 0 shows that the account is no longer connected; a count of 2 shows a banner that names the folder and says the files stay; -1 for the same folder replaces it, and that stays after the service leaves the bus"
}

cd_removes() {
    grep -c " call RemoveFolder " "$CD_LOG" || true
}

# cd_set_unsynced PATHS: what the stand-in's ListUnsynced gives.
cd_set_unsynced() {
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.SetUnsynced "$cd_root" "$1" >/dev/null ||
        fail G-CLOUD-DRIVES-REMOVE "could not set the unsynced files"
}

# cd_banner_action STEP TITLE ACTION: a real click on a banner's action.
cd_banner_action() {
    gn_wait_banner G-CLOUD-DRIVES-REMOVE "$1" "$2"
    gn_expand G-CLOUD-DRIVES-REMOVE "$1" "$2" "$3"
    gn_at="$(gn_point "$1-expanded" "$3")" ||
        fail G-CLOUD-DRIVES-REMOVE "$3 has no place on screen ($1)"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
}

# cd_banner_gone STEP TITLE: the banner titled TITLE timed out. The pointer
# moves, away from it, as its time runs only for a user who is there.
cd_banner_gone() {
    gn_wait_banner G-CLOUD-DRIVES-REMOVE "$1" "$2"
    cd_end=$(($(date +%s) + 30))
    while showing "$ARTIFACTS/a11y-gtk-notify-$1.json" "$2"; do
        [ "$(date +%s)" -le "$cd_end" ] || fail G-CLOUD-DRIVES-REMOVE "the banner did not time out ($1)"
        xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
        sleep 0.5
        xdotool mousemove --window "$WID" $((WIDTH / 3 + 20)) $((HEIGHT / 2))
        sleep 0.5
        gn_dump "$1" G-CLOUD-DRIVES-REMOVE
    done
}

# cd_list_press STEP NAME: press NAME in the date menu, as a screen reader
# user would.
cd_list_press() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ak-$1.json" 20 --press "$2" >/dev/null ||
        fail G-CLOUD-DRIVES-REMOVE "could not press $2 ($1)"
    sleep 0.5
}

# cd_remove_lists STEP FILE: the dialog is up and lists FILE among the rest.
cd_remove_lists() {
    cd_dialogs 1 || fail G-CLOUD-DRIVES-REMOVE "no dialog ($1)"
    ak_until "$1" "$(cd_label "Remove the Folder Proof Drive #1 100%?") and $(cd_label "a.txt") and $(cd_label "sub/<b> #1.txt") and $(cd_label "$2") and $(cd_item "Cancel") and $(cd_item "Move to Trash")" ||
        fail G-CLOUD-DRIVES-REMOVE "the dialog does not list the unsynced files ($1)"
    # The fade in.
    sleep 0.5
}

cloud_drives_remove_gate() {
    cd_count="2 Files in Proof Drive #1 100% Are Not Synced"
    cd_paths="['$cd_root/a.txt', '$cd_root/sub/<b> #1.txt']"
    cd_more="['$cd_root/a.txt', '$cd_root/sub/<b> #1.txt', '$cd_root/new.txt']"
    tuna_gsettings_set org.gnome.desktop.notifications show-banners true
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    cd_start G-CLOUD-DRIVES-REMOVE "$ARTIFACTS/clouddrive-remove-stub.log"
    cd_set_unsynced "$cd_paths"

    # Its banner has timed out: the listed card still opens the dialog.
    cd_unsynced "$cd_root" 2
    cd_banner_gone cloud-remove-expired "$cd_count"
    cd_open_list cloud-list-expired
    cd_list_press cloud-list-expand "Expand"
    cd_list_press cloud-list-press "Remove Folder…"
    cd_remove_lists cloud-remove-dialog "a.txt"
    ak_frame cloud-15-remove-dialog
    cd_dialog_click cloud-remove-cancel "Cancel" || fail G-CLOUD-DRIVES-REMOVE "could not click Cancel"
    cd_dialogs 0 || fail G-CLOUD-DRIVES-REMOVE "Cancel left the dialog up"
    sleep 1
    [ "$(cd_removes)" = 0 ] || fail G-CLOUD-DRIVES-REMOVE "Cancel sent RemoveFolder"

    cd_unsynced "$cd_root" 2
    cd_banner_action cloud-remove-2 "$cd_count" "Remove Folder…"
    cd_remove_lists cloud-remove-dialog-2 "a.txt"
    xdotool key Escape
    cd_dialogs 0 || fail G-CLOUD-DRIVES-REMOVE "Escape left the dialog up"
    sleep 1
    [ "$(cd_removes)" = 0 ] || fail G-CLOUD-DRIVES-REMOVE "Escape sent RemoveFolder"

    cd_unsynced "$cd_root" 2
    cd_banner_action cloud-remove-3 "$cd_count" "Remove Folder…"
    cd_remove_lists cloud-remove-dialog-3 "a.txt"
    cd_set_unsynced "$cd_more"
    cd_dialog_click cloud-remove-stale "Move to Trash" || fail G-CLOUD-DRIVES-REMOVE "could not click Move to Trash"
    cd_called G-CLOUD-DRIVES-REMOVE "RemoveFolder .*"
    cd_dialogs 0 || fail G-CLOUD-DRIVES-REMOVE "Move to Trash left the dialog up"
    cd_banner_action cloud-remove-changed "Folder Was Not Removed" "Review Again"
    cd_remove_lists cloud-remove-dialog-4 "new.txt"
    ak_frame cloud-16-remove-again
    [ "$(cd_removes)" = 1 ] || fail G-CLOUD-DRIVES-REMOVE "a changed list was sent again by itself"

    : >"$CD_LOG"
    cd_dialog_click cloud-remove-confirm "Move to Trash" || fail G-CLOUD-DRIVES-REMOVE "could not click Move to Trash"
    cd_called G-CLOUD-DRIVES-REMOVE "RemoveFolder .*"
    cd_dialogs 0 || fail G-CLOUD-DRIVES-REMOVE "Move to Trash left the dialog up"
    cd_sent="call RemoveFolder ('$cd_root', $cd_more) pid="
    sleep 1
    if [ "$(cd_removes)" != 1 ] || ! grep -Fq "$cd_sent" "$CD_LOG"; then
        fail G-CLOUD-DRIVES-REMOVE "not one '$cd_sent' but '$(grep " call RemoveFolder " "$CD_LOG")'"
    fi
    # Not cd_open_list, which waits for a listed notification.
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    ak_until cloud-list-removed 'any(.[]; .name == "No Notifications" and .showing)' ||
        fail G-CLOUD-DRIVES-REMOVE "a notification stayed after the removal"
    cd_close_list cloud-list-removed-closed
    cd_stop
    pass G-CLOUD-DRIVES-REMOVE "(emulated service) after its banner timed out, the listed card's Remove Folder still opens the dialog; a real click on Remove Folder opens a dialog listing the unsynced files; Cancel and Escape send no RemoveFolder; after the list changed, Move to Trash removes nothing and Review Again lists anew; then tuna-shell-gtk sends exactly the listed paths once, which leaves no notification"
}

# The share prompter (ADR 0020) refuses callers that are not the installed
# service: one that does not own org.tuna.CloudDrive (gdbus), and the
# stand-in, which owns it but is another executable.
cloud_drives_share_prompt_gate() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-REFUSED member reply
    local denied="org.freedesktop.DBus.Error.AccessDenied"
    local values="{'operation': <'share'>, 'recipient-kind': <'public-link'>, 'file-name': <'plan.odt'>, 'path': <'plan.odt'>, 'drive': <'Proof Drive'>, 'host': <'cloud.example'>, 'new-access': <'view'>}"
    cd_start "$gate" "$ARTIFACTS/clouddrive-share-prompt-stub.log"
    for member in Confirm Cancel ShowLink Warn; do
        case "$member" in
            Confirm) set -- "$values" ;;
            Cancel) set -- ;;
            ShowLink) set -- https://cloud.example/s/proof ;;
            Warn) set -- "{'file-name': <'plan.odt'>}" ;;
        esac
        if reply="$(gdbus call --session --timeout 10 --dest org.tuna.Shell.SharePrompter \
            --object-path /org/tuna/Shell/SharePrompter \
            --method "org.tuna.Shell.SharePrompter1.$member" "$@" 2>&1)"; then
            fail "$gate" "$member answered a caller without the service's name: $reply"
        fi
        case "$reply" in
            *"$denied"*) ;;
            *) fail "$gate" "$member from gdbus was not refused as denied: $reply" ;;
        esac
        reply="$(gdbus call --session --timeout 15 --dest org.tuna.CloudDrive \
            --object-path /org/tuna/CloudDrive \
            --method org.tuna.Proof.Fixture.CallPrompter "$member")" ||
            fail "$gate" "the stand-in could not call $member"
        [ "$reply" = "('$denied',)" ] ||
            fail "$gate" "$member from the stand-in was not refused as denied: $reply"
    done
    ak_dump cloud-share-refused || fail "$gate" "could not read the shell's accessible tree"
    jq -e 'any(.[]; .showing and (.name == "Share" or .name == "Anyone with the link")) | not' \
        "$ARTIFACTS/a11y-ak-cloud-share-refused.json" >/dev/null ||
        fail "$gate" "a refused call showed a dialog"
    cd_stop
    pass "$gate" "Confirm, Cancel, ShowLink and Warn of org.tuna.Shell.SharePrompter1 are each refused as AccessDenied to gdbus and to a stand-in that owns org.tuna.CloudDrive but is not the installed service, and no dialog shows"
}

cloud_drives_gates() {
    # A name that must be escaped in a URI.
    cd_root="$ARTIFACTS/Proof Drive #1 100%"
    mkdir -p "$cd_root"
    tuna_gsettings_set org.gnome.desktop.notifications show-banners false

    cloud_drives_share_prompt_gate

    # G-QS-CLOUD-DRIVES-ABSENT, before the service and without a folder.
    ak_open_qs cloud-no-service G-QS-CLOUD-DRIVES-ABSENT
    jq -e "$(ak_absent "Cloud Drives")" "$ARTIFACTS/a11y-ak-cloud-no-service.json" >/dev/null ||
        fail G-QS-CLOUD-DRIVES-ABSENT "a tile shows without a cloud drive service"
    cd_start G-QS-CLOUD-DRIVES-ABSENT "$ARTIFACTS/clouddrive-stub.log"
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
    cd_root_uri="$(cd_uri "$cd_root")"
    [ "$(cat "$CD_OPENED" 2>/dev/null)" = "$cd_root_uri" ] ||
        fail G-QS-CLOUD-DRIVES "the folder handler got '$(cat "$CD_OPENED" 2>/dev/null)', not '$cd_root_uri'"
    ak_until cloud-panel-closed "$(ak_absent "Dark Style")" ||
        fail G-QS-CLOUD-DRIVES "quick settings stayed open after opening the folder"
    pass G-QS-CLOUD-DRIVES "(emulated service) the tile says Up to date, Syncing 3 files and Sync error as the service does; real clicks send SetPaused true then false from tuna-shell-gtk and the tile unchecks with Paused and checks again; the menu lists Pause Syncing and the current folder, and Open gives its escaped URI to the folder handler and closes the panel"

    # G-QS-CLOUD-DRIVES-REASON, the reason before the status as the service
    # sends them.
    ak_open_qs cloud-reason-open G-QS-CLOUD-DRIVES-REASON
    : >"$CD_LOG"
    cd_reason G-QS-CLOUD-DRIVES-REASON metered
    cd_set G-QS-CLOUD-DRIVES-REASON paused 3 "[('Proof Drive', '$cd_root')]"
    ak_until cloud-metered "$(cd_tile false "Metered")" ||
        fail G-QS-CLOUD-DRIVES-REASON "the tile is not unchecked with 'Metered'"
    ak_frame cloud-08-metered
    # The state stays paused, so only PauseReasonChanged is sent.
    cd_reason G-QS-CLOUD-DRIVES-REASON power-saver
    ak_until cloud-power-saver "$(cd_tile false "Power saver")" ||
        fail G-QS-CLOUD-DRIVES-REASON "the tile is not unchecked with 'Power saver'"
    ak_frame cloud-09-power-saver
    ak_click cloud-click-override "Cloud Drives" ||
        fail G-QS-CLOUD-DRIVES-REASON "could not find the Cloud Drives tile"
    cd_called G-QS-CLOUD-DRIVES-REASON "SetPaused \(false,\)"
    ak_until cloud-overridden "$(cd_tile true "Syncing 3 files") and (any(.[]; .role == \"label\" and .showing and (.name == \"Paused\" or .name == \"Metered\" or .name == \"Power saver\")) | not)" ||
        fail G-QS-CLOUD-DRIVES-REASON "the tile is not checked again without a pause subtitle after the click"
    [ "$(grep -c " call SetPaused " "$CD_LOG")" = 1 ] ||
        fail G-QS-CLOUD-DRIVES-REASON "one click did not make exactly one SetPaused call"
    # As the next gate expects it: an error, and quick settings closed.
    cd_set G-QS-CLOUD-DRIVES-REASON error 1 "[('Proof Drive', '$cd_root')]"
    xdotool key Escape
    ak_until cloud-reason-closed "$(ak_absent "Dark Style")" ||
        fail G-QS-CLOUD-DRIVES-REASON "quick settings stayed open after Escape"
    pass G-QS-CLOUD-DRIVES-REASON "(emulated service) an automatic pause unchecks the tile, which says Metered, then Power saver when only the reason changes; a real click sends one SetPaused false from tuna-shell-gtk and the tile checks again"

    # G-QS-CLOUD-DRIVES-ABSENT, after the service leaves.
    ak_open_qs cloud-reopened G-QS-CLOUD-DRIVES-ABSENT
    ak_until cloud-before-leaving "$(cd_tile true "Sync error")" ||
        fail G-QS-CLOUD-DRIVES-ABSENT "the tile was not showing before the service left"
    cd_stop
    ak_until cloud-left "$(ak_absent "Cloud Drives") and (($(ak_toggle "Dark Style" false)) or ($(ak_toggle "Dark Style" true)))" ||
        fail G-QS-CLOUD-DRIVES-ABSENT "the tile stayed after the service left the bus"
    ak_frame cloud-04-absent
    pass G-QS-CLOUD-DRIVES-ABSENT "(emulated service) no Cloud Drives tile without the service, while it lists no folder, or after it leaves the bus"
    xdotool key Escape
    sleep 1

    cloud_drives_notify_gate
    cloud_drives_held_gate
    cloud_drives_unsynced_gate
    cloud_drives_remove_gate
}
