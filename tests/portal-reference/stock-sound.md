The separate stock-sound session runs actual GNOME 51 Settings' Sound panel
against the packaged compositor and GTK shell, as an ordinary user with a private
PipeWire, WirePlumber and pipewire-pulse (Settings' mixer library speaks the
PulseAudio protocol). `sound-run.sh` creates two stereo null sinks and two null
sources with distinct descriptions and levels, and sets the first of each as the
default. It also starts two PulseAudio clients that play a tone at different
levels. `scripts/lib/tuna-stock-sound-proof.py` then drives the panel.

Every change under test is a real key event: Tab reaches the named control, and
Return, the arrow keys and Return pick a device, or arrow keys move the Balance,
Fade or Subwoofer slider, the System Sounds or an application's slider, the alert list or the shell's
volume slider. `wpctl` only sets
the baselines, `pw-dump` only reads results, and `pw-cli` creates the devices,
sets the six-channel one's baseline and removes one. The journey checks:

- **Negative control:** opening and closing the panel changes no default and no
  channel volume.
- **Per-app volume:** with both applications playing, arrow keys on the first
  one's slider, found by its row's label on the Volume Levels page, change only that
  stream. The devices and the second stream keep their volumes. As a negative
  control, opening that page and leaving it alone changes nothing.
- **Alert volume:** arrow keys on the same page's System Sounds slider set the
  level of the next alerts: the compositor's bell, rung by a GTK client, and the
  shell's sound for a notification with a `sound-name`. Settings stores the level as
  PulseAudio's `sink-input-by-media-role:event` stream-restore entry, which
  pipewire-pulse keeps in the `route-settings` metadata and WirePlumber applies to
  each new `Notification` stream. `pw-dump --monitor` records the level of the
  stream libcanberra's PulseAudio backend opens. The devices and both applications
  keep their volumes. Before that, opening the page and leaving it alone stores
  nothing and leaves the alerts at 100%.
- **Alert sound:** before the Alert Sound page is ever opened, a bell asks for the
  original sound theme. On the page, arrow keys and Return choose Hum by its radio
  button's name. Settings itself writes `theme-name` `__custom` and links that theme's
  `bell-window-system` to the Hum file; the proof only reads them. The next bell
  makes exactly one player call, for `__custom`. Devices and streams never change.
  As a negative control, opening the page and leaving it alone changes neither the
  setting nor any theme file (their modification times included), and the next bell
  asks for the same theme. That control starts from a stored alert, because
  Settings 51 stores Click itself the first time the page opens without one; the
  proof records that first opening as its own case.
- **Output:** the second output becomes PipeWire's default sink, and the shell's
  quick-settings slider, opened by a real click and read from its accessibility
  tree, moves to its level.
- **Input:** the second input becomes the default source.
- **Balance:** moving Balance right lowers only the chosen sink's left channel.
  The shell slider stays at the loudest channel, as GNOME's does. The centre makes
  the channels equal again, and the other devices never change.
- **Shell slider:** with Settings closed and the balance off centre, Tab and arrow
  keys lower the shell's quick-settings slider. The loudest channel follows it, the
  left/right ratio stays, and the other devices and both defaults never change.
  The keys then take the slider to zero, where both channels are silent, and back
  up to 50%, where the ratio returns. GNOME 51 loses it there: its slider sets the
  stream to 0, and `pa_cvolume_scale` gives silent channels one level.
- **Persistence:** with the second pair chosen, that balance and level, Settings,
  the compositor, the shell and the audio daemons stop. They start again on the
  same state directory with the same named nodes, and both defaults and every
  channel volume return. Settings then shows them and changes nothing. The alert's
  setting and theme files are the same, the new session's first bell asks for that
  theme, and the Alert Sound page shows Hum selected. The next alerts sound at the
  System Sounds level set before, and its slider shows it.
- **Unavailable device:** the selected sink's node is destroyed with Settings open.
  The default, Settings and the shell slider move to the remaining sink, and
  Settings and the shell keep their processes.
- **Fade and subwoofer:** last, as the separate phase `surround` in
  the same session, `pw-cli` adds a null sink with the channels FL, FR,
  FC, LFE, RL and RR, all at one level, while the stereo sink is the configured
  default. It writes all six volumes itself: WirePlumber gives a new node that has no
  format yet two volumes, and `wpctl` would only set those two. As a negative control, the panel
  shows Balance but neither Fade nor Subwoofer for the stereo sink. Return and the arrow keys then choose the new sink,
  and both sliders show; as a second control, opening the panel and leaving it alone
  changes nothing. Moving Fade left of its centre lowers only FL, FR and FC, the shell
  slider stays at the loudest channel, and the centre restores the levels. Moving
  Subwoofer lowers only LFE. Channels are read by name from the node's own channel
  map, again after a second, and the other devices and both defaults never change.

The artifact directory `stock-sound` keeps the PipeWire readings, accessibility
trees and a screenshot per case. For each alert case it also keeps the setting
with the theme files, and the bell count with the themes asked for. A pass writes
`V-STOCK-SOUND-MIXER`, `V-STOCK-SOUND-BALANCE`, `V-STOCK-SOUND-ALERT-VOLUME`,
`V-STOCK-SOUND-ALERT` and, after the surround phase, `V-STOCK-SOUND-SURROUND` to
`assertions.txt`.

Every phase blocks: a failed one prints its `journey-*.log` and fails the stage,
whose error annotation is the log's last line. While the six-channel sink is not at its
starting level, the log names each different reading once. When a surround step fails, the log
also says, before that line, which Output Device Settings shows, the name, value,
visibility and focus of each of its sliders, and the six channel volumes with both
defaults. A reading that fails itself is named there and does not replace the error.

A bell is one `gdk_display_beep` from a GTK client without a window, which reaches
the compositor as xdg-system-bell. The desktop's `canberra-gtk-play` is a wrapper
that logs its arguments and then runs the real player. The alert sound cases read
that log, so they prove which sound is asked for; the alert volume cases read the
level of the stream the real player opens.

These are null devices in a container and a nested session, not real hardware:
they have no device route, so the shell's route write has unit tests only.
Device profiles (#1733) are not driven here.
