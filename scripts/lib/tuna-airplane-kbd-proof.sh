# Sourced by tuna-gtk-shell-proof: the --airplane-kbd-only slice, GNOME
# 51's Airplane Mode and keyboard backlight toggles (P-PN-05, #1038;
# crates/shell-common/src/rfkill.rs and kbd_backlight.rs). Emulated: no
# radio or backlight exists in the nested session, so
# scripts/lib/tuna-gsd-rfkill-kbd-stub.py stands in for gsd-rfkill and
# for gsd-power's keyboard interface, which fronts UPower's KbdBacklight
# (three levels) in tuna-service-stubs.py, as gsd-power does. Every tile
# and menu press is a real pointer click at the control's on-screen
# centre; each write is read back from the daemon's log with the writer's
# process, and the tiles' state from the accessible tree.
#   G-QS-AIRPLANE    the Airplane Mode tile shows while gsd-rfkill has
#                    radios to show; a click writes AirplaneMode true,
#                    checks the tile and shows the panel's airplane icon;
#                    a second click writes false, unchecks it and hides
#                    the icon; ShouldShowAirplaneMode false hides the tile
#   G-QS-KBD-BACKLIGHT  the Keyboard tile shows for a backlight that is
#                    off, unchecked; a click writes Brightness 100 (UPower
#                    level 2 of 2) and checks it, a second writes 0 and
#                    unchecks it; its menu's level buttons (three UPower
#                    levels: Off, Low, High) show the level in the accent
#                    colour and write Low as 50 (level 1); a click off and
#                    on again restores 50, GNOME's _savedBrightness
#   G-QS-AIRPLANE-KBD-ABSENT  with the daemons gone from the bus both
#                    tiles hide
# Frames are airplane-kbd-<step>.png.

AK_LOG="$ARTIFACTS/gsd-rfkill-kbd-calls"

# ak_dump STEP: the shell's accessible tree now, as a11y-ak-STEP.json.
ak_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ak-$1.json" 20 >/dev/null
}

# ak_until STEP JQ [SECONDS]: dump until JQ holds over the tree.
ak_until() {
    ak_end=$(($(date +%s) + ${3:-10}))
    while :; do
        ak_dump "$1" && jq -e "$2" "$ARTIFACTS/a11y-ak-$1.json" >/dev/null 2>&1 && return 0
        [ "$(date +%s)" -lt "$ak_end" ] || return 1
        sleep 0.4
    done
}

# A showing toggle button named $1 whose checked state is $2.
ak_toggle() {
    printf 'any(.[]; .name == "%s" and .role == "toggle button" and .showing and .checked == %s)' "$1" "$2"
}
ak_absent() {
    printf '(any(.[]; .name == "%s" and .role == "toggle button" and .showing) | not)' "$1"
}

# ak_locate STEP NAME: "X Y W H" on screen of the showing toggle or push
# button named NAME in the quick-settings popover, from a fresh
# accessible tree and frame (airplane-kbd-at-STEP.png). GTK reports the
# popover's accessible bounds in its own frame, not where the compositor
# placed the popup, so that frame is pinned to the screen by the card:
# the card's scroll pane sits centred in it (equal padding), and the card
# is the wide block of non-wallpaper pixels below the bar.
ak_locate() {
    ak_dump "$1" || return 1
    scrot -o "$ARTIFACTS/airplane-kbd-at-$1.png" >/dev/null
    "$PY" - "$ARTIFACTS/airplane-kbd-at-$1.png" "$ARTIFACTS/a11y-ak-$1.json" "$2" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
nodes = json.load(open(sys.argv[2]))
name = sys.argv[3]
w, h = image.size
wall = image.getpixel((4, h - 4))
far = lambda p: sum(abs(a - b) for a, b in zip(p, wall)) > 60
# Rows and columns with a wide run of card pixels (the pointer and the
# card's soft shadow are neither).
px = image.load()
rows = [y for y in range(32, h) if sum(far(px[x, y]) for x in range(0, w, 2)) > 60]
cols = [x for x in range(w) if sum(far(px[x, y]) for y in rows[::2]) > 60]
if not rows or not cols:
    sys.exit("no quick-settings card on screen")
card = ((min(cols) + max(cols) + 1) / 2, (min(rows) + max(rows) + 1) / 2)
panes = [n for n in nodes if n.get("role") == "scroll pane" and n.get("showing") and n.get("bounds")]
targets = [n for n in nodes if n.get("showing") and n.get("name") == name and n.get("bounds")
           and n["bounds"][2] > 0 and n.get("role") in ("toggle button", "push button", "button")]
if len(panes) != 1 or not targets:
    sys.exit(f"{len(panes)} scroll panes, {len(targets)} controls named {name!r}")
px0, py0, pw, ph = panes[0]["bounds"]
dx, dy = card[0] - (px0 + pw / 2), card[1] - (py0 + ph / 2)
x, y, bw, bh = targets[0]["bounds"]
print(round(x + dx), round(y + dy), bw, bh)
PY
}

# ak_click STEP NAME: a real click at the centre of the control.
ak_click() {
    ak_at="$(ak_locate "$1" "$2")" || return 1
    read -r ak_x ak_y ak_w ak_h <<AK_AT
$ak_at
AK_AT
    xdotool mousemove --window "$WID" $((ak_x + ak_w / 2)) $((ak_y + ak_h / 2))
    sleep 0.3
    xdotool click 1
}

# ak_accent STEP NAME [not]: the round button named NAME is (or, with
# "not", is not) filled with a blue accent around its icon (GNOME's
# checked level button) in the frame ak_locate saves.
ak_accent() {
    # The pointer off the card, so its sprite covers no sample.
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    sleep 0.5
    ak_at="$(ak_locate "$1" "$2")" || return 1
    "$PY" - "$ARTIFACTS/airplane-kbd-at-$1.png" "$ak_at" "${3:-}" <<'PY'
import sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
x, y, w, h = (int(v) for v in sys.argv[2].split())
want = sys.argv[3] != "not"
cx, cy, r = x + w // 2, y + h // 2, min(w, h) // 2 - 4
points = [(cx - r, cy), (cx + r, cy), (cx, cy - r), (cx, cy + r)]
blue = [image.getpixel(p) for p in points]
accent = [b > 150 and b > r_ + 60 and b > g + 20 for r_, g, b in blue]
if (all(accent) if want else not any(accent)):
    sys.exit(0)
sys.exit(f"accent fill {'missing' if want else 'present'} at {points}: {blue}")
PY
}

ak_frame() {
    sleep 0.5
    scrot -o "$ARTIFACTS/airplane-kbd-$1.png" >/dev/null
}

# ak_prop OBJECT INTERFACE PROPERTY: the stub's property, as gdbus prints it.
ak_prop() {
    gdbus call --session --dest "$1" --object-path "$2" \
        --method org.freedesktop.DBus.Properties.Get "$3" "$4" 2>>"$ARTIFACTS/gsd-rfkill-kbd-stub.log"
}

# ak_wrote GATE PATTERN: the stub's log has a write matching PATTERN by
# the shell's own process, as its newest line.
ak_wrote() {
    for _ in $(seq 1 20); do
        tail -n 1 "$AK_LOG" 2>/dev/null | grep -Eq "$2 pid=[0-9]+ comm=tuna-shell-gtk\$" && return 0
        sleep 0.25
    done
    fail "$1" "no '$2' write from tuna-shell-gtk; last was '$(tail -n 1 "$AK_LOG" 2>/dev/null)'"
}

# ak_level GATE LEVEL: UPower's keyboard backlight was last set to LEVEL.
ak_level() {
    for _ in $(seq 1 20); do
        [ "$(tail -n 1 "$TUNA_STUB_KBD_LOG" 2>/dev/null | cut -d' ' -f2-)" = "SetBrightness $2" ] && return 0
        sleep 0.25
    done
    fail "$1" "UPower's KbdBacklight was not set to level $2; last was '$(tail -n 1 "$TUNA_STUB_KBD_LOG" 2>/dev/null)'"
}

ak_open_qs() {
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    ak_until "$1" "$(ak_toggle "Dark Style" false) or $(ak_toggle "Dark Style" true)" ||
        fail "$2" "quick settings did not open"
}

airplane_kbd_gates() {
    : >"$AK_LOG"
    "$PY" "$ROOT/scripts/lib/tuna-gsd-rfkill-kbd-stub.py" "$AK_LOG" \
        >"$ARTIFACTS/gsd-rfkill-kbd-stub.log" 2>&1 &
    AK_STUB_PID=$!
    for _ in $(seq 1 20); do grep -q ready "$ARTIFACTS/gsd-rfkill-kbd-stub.log" 2>/dev/null && break; sleep 0.25; done
    grep -q ready "$ARTIFACTS/gsd-rfkill-kbd-stub.log" ||
        fail G-QS-AIRPLANE "the gsd-rfkill/gsd-power stand-in did not start"

    # G-QS-AIRPLANE
    ak_open_qs airplane-open G-QS-AIRPLANE
    ak_until airplane-shown "$(ak_toggle "Airplane Mode" false)" ||
        fail G-QS-AIRPLANE "no unchecked Airplane Mode tile with gsd-rfkill's radios shown"
    ak_frame 01-airplane-off
    ak_click airplane-click-on "Airplane Mode" || fail G-QS-AIRPLANE "could not find the Airplane Mode tile"
    ak_wrote G-QS-AIRPLANE "set org.gnome.SettingsDaemon.Rfkill AirplaneMode true"
    ak_prop org.gnome.SettingsDaemon.Rfkill /org/gnome/SettingsDaemon/Rfkill \
        org.gnome.SettingsDaemon.Rfkill AirplaneMode | grep -q true ||
        fail G-QS-AIRPLANE "gsd-rfkill's AirplaneMode is not true after the click"
    ak_until airplane-on "$(ak_toggle "Airplane Mode" true)" ||
        fail G-QS-AIRPLANE "the tile is not checked with AirplaneMode true"
    # The panel's indicator is an image named for the toggle (its label
    # is a label of the same name).
    jq -e 'any(.[]; .name == "Airplane Mode" and .showing and .role == "image")' \
        "$ARTIFACTS/a11y-ak-airplane-on.json" >/dev/null ||
        fail G-QS-AIRPLANE "the panel's airplane icon is not showing with Airplane Mode on"
    ak_frame 02-airplane-on
    ak_click airplane-click-off "Airplane Mode" || fail G-QS-AIRPLANE "could not find the Airplane Mode tile"
    ak_wrote G-QS-AIRPLANE "set org.gnome.SettingsDaemon.Rfkill AirplaneMode false"
    ak_until airplane-off "$(ak_toggle "Airplane Mode" false)" ||
        fail G-QS-AIRPLANE "the tile is still checked with AirplaneMode false"
    jq -e 'any(.[]; .name == "Airplane Mode" and .showing and .role == "image") | not' \
        "$ARTIFACTS/a11y-ak-airplane-off.json" >/dev/null ||
        fail G-QS-AIRPLANE "the panel's airplane icon stayed with Airplane Mode off"
    gdbus call --session --dest org.gnome.SettingsDaemon.Rfkill --object-path /org/gnome/SettingsDaemon/Rfkill \
        --method org.tuna.Proof.Fixture.Set org.gnome.SettingsDaemon.Rfkill ShouldShowAirplaneMode '<false>' >/dev/null ||
        fail G-QS-AIRPLANE "could not clear ShouldShowAirplaneMode"
    ak_until airplane-unshown "$(ak_absent "Airplane Mode")" ||
        fail G-QS-AIRPLANE "the tile stayed with ShouldShowAirplaneMode false"
    pass G-QS-AIRPLANE "(emulated gsd-rfkill) real clicks write AirplaneMode true then false from tuna-shell-gtk; the tile checks and unchecks with it, the panel icon follows, and ShouldShowAirplaneMode false hides the tile"

    # G-QS-KBD-BACKLIGHT
    ak_until kbd-shown "$(ak_toggle Keyboard false)" ||
        fail G-QS-KBD-BACKLIGHT "no unchecked Keyboard tile for a backlight that is off"
    [ "$(ak_prop org.gnome.SettingsDaemon.Power /org/gnome/SettingsDaemon/Power \
        org.gnome.SettingsDaemon.Power.Keyboard Steps)" = "(<3>,)" ] ||
        fail G-QS-KBD-BACKLIGHT "gsd-power's stand-in does not report three steps"
    ak_frame 03-kbd-off
    ak_click kbd-click-on Keyboard || fail G-QS-KBD-BACKLIGHT "could not find the Keyboard tile"
    ak_wrote G-QS-KBD-BACKLIGHT "set org.gnome.SettingsDaemon.Power.Keyboard Brightness 100"
    ak_level G-QS-KBD-BACKLIGHT 2
    ak_until kbd-on "$(ak_toggle Keyboard true)" ||
        fail G-QS-KBD-BACKLIGHT "the tile is not checked with the backlight at full"
    ak_frame 04-kbd-on
    ak_click kbd-click-off Keyboard || fail G-QS-KBD-BACKLIGHT "could not find the Keyboard tile"
    ak_wrote G-QS-KBD-BACKLIGHT "set org.gnome.SettingsDaemon.Power.Keyboard Brightness 0"
    ak_level G-QS-KBD-BACKLIGHT 0
    ak_until kbd-off "$(ak_toggle Keyboard false)" ||
        fail G-QS-KBD-BACKLIGHT "the tile is still checked with the backlight off"
    # GNOME's DiscreteItem for three steps: Off, Low and High.
    ak_click kbd-menu "Open keyboard brightness menu" ||
        fail G-QS-KBD-BACKLIGHT "could not find the keyboard brightness menu button"
    ak_until kbd-levels "$(ak_toggle Off true) and $(ak_toggle Low false) and $(ak_toggle High false)" ||
        fail G-QS-KBD-BACKLIGHT "the menu does not show Off (checked), Low and High"
    ak_frame 05-kbd-menu
    ak_accent kbd-off-accent Off || fail G-QS-KBD-BACKLIGHT "the checked Off button is not drawn in the accent colour"
    ak_accent kbd-low-plain Low not || fail G-QS-KBD-BACKLIGHT "the unchecked Low button is drawn in the accent colour"
    ak_click kbd-click-low Low || fail G-QS-KBD-BACKLIGHT "could not find the Low level button"
    ak_wrote G-QS-KBD-BACKLIGHT "set org.gnome.SettingsDaemon.Power.Keyboard Brightness 50"
    ak_level G-QS-KBD-BACKLIGHT 1
    ak_until kbd-low "$(ak_toggle Low true) and $(ak_toggle Off false) and $(ak_toggle Keyboard true)" ||
        fail G-QS-KBD-BACKLIGHT "Low and the Keyboard tile are not checked at level 1"
    ak_frame 06-kbd-low
    ak_accent kbd-low-accent Low || fail G-QS-KBD-BACKLIGHT "the checked Low button is not drawn in the accent colour"
    ak_accent kbd-off-plain Off not || fail G-QS-KBD-BACKLIGHT "the unchecked Off button is still drawn in the accent colour"
    # GNOME's _savedBrightness: off, then back on to Low, not to full.
    ak_click kbd-menu-close "Open keyboard brightness menu" ||
        fail G-QS-KBD-BACKLIGHT "could not find the keyboard brightness menu button"
    ak_until kbd-menu-closed "$(ak_absent Low)" || fail G-QS-KBD-BACKLIGHT "the keyboard brightness menu stayed open"
    ak_click kbd-click-saved-off Keyboard || fail G-QS-KBD-BACKLIGHT "could not find the Keyboard tile"
    ak_wrote G-QS-KBD-BACKLIGHT "set org.gnome.SettingsDaemon.Power.Keyboard Brightness 0"
    ak_level G-QS-KBD-BACKLIGHT 0
    ak_until kbd-saved-off "$(ak_toggle Keyboard false)" ||
        fail G-QS-KBD-BACKLIGHT "the tile is still checked with the backlight off"
    ak_click kbd-click-saved-on Keyboard || fail G-QS-KBD-BACKLIGHT "could not find the Keyboard tile"
    ak_wrote G-QS-KBD-BACKLIGHT "set org.gnome.SettingsDaemon.Power.Keyboard Brightness 50"
    ak_level G-QS-KBD-BACKLIGHT 1
    ak_until kbd-saved-on "$(ak_toggle Keyboard true)" ||
        fail G-QS-KBD-BACKLIGHT "the tile is not checked with the backlight back at Low"
    ak_frame 07-kbd-saved
    pass G-QS-KBD-BACKLIGHT "(emulated gsd-power over UPower's KbdBacklight) real clicks on the Keyboard tile write Brightness 100 then 0 (UPower levels 2 and 0) from tuna-shell-gtk and check and uncheck it; the menu's Off, Low and High show the level in the accent colour and Low writes 50 (level 1); off and on again restores 50, GNOME's saved brightness"

    # G-QS-AIRPLANE-KBD-ABSENT
    gdbus call --session --dest org.gnome.SettingsDaemon.Rfkill --object-path /org/gnome/SettingsDaemon/Rfkill \
        --method org.tuna.Proof.Fixture.Set org.gnome.SettingsDaemon.Rfkill ShouldShowAirplaneMode '<true>' >/dev/null ||
        fail G-QS-AIRPLANE-KBD-ABSENT "could not set ShouldShowAirplaneMode"
    ak_until absent-before "$(ak_toggle "Airplane Mode" false) and $(ak_toggle Keyboard true)" ||
        fail G-QS-AIRPLANE-KBD-ABSENT "both tiles were not showing before the daemons left"
    kill "$AK_STUB_PID"
    wait "$AK_STUB_PID" 2>/dev/null || true
    ak_until absent-after "$(ak_absent "Airplane Mode") and $(ak_absent Keyboard)" ||
        fail G-QS-AIRPLANE-KBD-ABSENT "a tile stayed after gsd-rfkill and gsd-power left the bus"
    ak_frame 08-absent
    pass G-QS-AIRPLANE-KBD-ABSENT "(emulated) both tiles hide when gsd-rfkill and gsd-power leave the bus"
    xdotool key Escape
    sleep 1
}
