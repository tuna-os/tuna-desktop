#!/usr/bin/env bash
# tuna-baseline-live-customize.sh — live_customize for the GNOME 51
# baseline ISO (see scripts/tuna-baseline-build-iso).
#
# Runs inside a container of the Marlin GNOME image before tacklebox
# squashes it, after tacklebox's embedded live baseline. Its one job is
# to keep GNOME Initial Setup out of the live session.
#
# GNOME Initial Setup creates the first account on an INSTALLED system,
# which is why the GNOME images ship it. In the live session its
# first-login user unit starts it for any user whose
# ~/.config/gnome-initial-setup-done is missing — a fresh live user has
# none — and its Welcome window covers the whole session: a baseline
# capture without this script recorded seventeen frames of the setup
# wizard, with the journey keystrokes landing in its language search.
#
# The remedy is the one tunaOS's live customize uses
# (live-iso/common/src/customize-live.sh): stamp the setup done before
# it can start. The stamp names are read from the upgrade unit, so a new
# release needs no edit. /etc/skel covers a home created after this
# script runs; tacklebox's baseline creates the live user before it, so
# the existing home is stamped directly too. Live squash only: nothing
# here reaches an installed system.
set -euo pipefail

stamps() {
  echo "gnome-initial-setup-done"
  sed -n 's|^ConditionPathExists=!%E/\(gnome-initial-setup/.*-done\)$|\1|p' \
    /usr/lib/systemd/user/gnome-initial-setup-upgrade-login.service 2>/dev/null || true
}

install -d /etc/skel/.config/gnome-initial-setup
while read -r stamp; do
  [[ -n "$stamp" ]] || continue
  if [[ "$stamp" == "gnome-initial-setup-done" ]]; then
    echo yes >"/etc/skel/.config/${stamp}"
  else
    install -d "/etc/skel/.config/$(dirname "$stamp")"
    : >"/etc/skel/.config/${stamp}"
  fi
done < <(stamps)

if getent passwd liveuser >/dev/null; then
  home="$(getent passwd liveuser | cut -d: -f6)"
  uid="$(getent passwd liveuser | cut -d: -f3)"
  gid="$(getent passwd liveuser | cut -d: -f4)"
  if [[ -n "$home" && -d "$home" ]]; then
    install -d -o "$uid" -g "$gid" "$home/.config/gnome-initial-setup"
    while read -r stamp; do
      [[ -n "$stamp" ]] || continue
      if [[ "$stamp" == "gnome-initial-setup-done" ]]; then
        echo yes >"$home/.config/${stamp}"
        chown "$uid:$gid" "$home/.config/${stamp}"
      else
        install -d -o "$uid" -g "$gid" "$home/.config/$(dirname "$stamp")"
        install -o "$uid" -g "$gid" -m 644 /dev/null "$home/.config/${stamp}"
      fi
    done < <(stamps)
  fi
fi
