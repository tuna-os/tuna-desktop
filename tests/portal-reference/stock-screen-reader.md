The separate stock-screen-reader session turns Orca on and off from the Screen
Reader switch of actual GNOME 51 Settings (Accessibility, Seeing), against the
packaged compositor and GTK shell, as an ordinary user with a private **dconf**
backend. `screen-reader-run.sh` starts the compositor nested with
`--screen-reader`, without which a nested session never runs Orca, and
`scripts/lib/tuna-stock-screen-reader-proof.py` drives Settings.

Orca is Fedora 45's own package (51, recorded in `runtime-versions.txt` with
speech-dispatcher and Settings). Speech goes through the real speech-dispatcher,
whose generic module writes each utterance to `spoken.log` instead of a
synthesizer, as in `scripts/tuna-orca-speech-proof`. It is started before the
compositor, so it outlives each Orca.

Every change is a real key event: Tab reaches the control found by its accessible
name, then Return opens the Seeing page or flips the switch (Space on a row starts
Settings' search). The proof never writes `screen-reader-enabled`; a separate `gsettings get` only reads it.
V-STOCK-SCREEN-READER checks, in order:

- **Off at first:** the key is false, the compositor reports the reader
  `disabled`, and no Orca process or bus name exists. As a negative control,
  opening the Seeing page changes none of that.
- **On:** the switch sets the key. Orca becomes `active` as a live child of the
  compositor that owns both `org.gnome.Orca1.Service` and the KeyboardMonitor.
  With Settings closed, Insert+H makes it say `Entering learn mode.` and Escape
  `Exiting learn mode.`.
- **Restart:** Settings, the compositor, the shell and Orca stop and start again
  on the same configuration directory. A new Orca becomes active and speaks with
  nobody touching the setting, and the reopened page shows the switch on.
- **Off:** the switch clears the key, the state is `disabled` and that Orca is gone.

Accessibility trees, compositor states, screenshots, logs and `spoken.log` stay in
the `stock-screen-reader` artifact subdirectory, including on failure.

This is a nested packaged session with Fedora 45's Orca, not the shipped image.
The Configure Screen Reader button, audible output, and a wider comparison with a
recorded GNOME 51 Orca session are not covered.

Primary control reference:
https://github.com/GNOME/gnome-control-center/blob/51.0/panels/universal-access/cc-ua-seeing-page.blp
