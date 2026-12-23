The separate stock-sound session runs actual GNOME 51 Settings' Sound panel
against the packaged compositor and GTK shell, as an ordinary user with a private
PipeWire, WirePlumber and pipewire-pulse (Settings' mixer library speaks the
PulseAudio protocol). `sound-run.sh` creates two stereo null sinks and two null
sources with distinct descriptions and levels, and sets the first of each as the
default. It also starts two PulseAudio clients that play a tone at different
levels. `scripts/lib/tuna-stock-sound-proof.py` then drives the panel.

Every change under test is a real key event: Tab reaches the named control, and
Return, the arrow keys and Return pick a device, or arrow keys move the Balance
slider, the System Sounds or an application's slider or the shell's volume slider. `wpctl` only sets
the baseline, `pw-dump` only reads results, and `pw-cli` creates the devices and
removes one. The journey checks:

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
- **Persistence:** with the second pair chosen, that balance and level, Settings,
  the compositor, the shell and the audio daemons stop. They start again on the
  same state directory with the same named nodes, and both defaults and every
  channel volume return. Settings then shows them and changes nothing. The next
  alerts sound at the System Sounds level set before, and its slider shows it.
- **Unavailable device:** the selected sink's node is destroyed with Settings open.
  The default, Settings and the shell slider move to the remaining sink, and
  Settings and the shell keep their processes.

The artifact directory `stock-sound` keeps the PipeWire readings, accessibility
trees and a screenshot per case. A pass writes `V-STOCK-SOUND-MIXER`,
`V-STOCK-SOUND-BALANCE` and `V-STOCK-SOUND-ALERT-VOLUME` to `assertions.txt`.

These are null devices in a container and a nested session, not real hardware:
they have no device route, so the shell's route write has unit tests only.
Device profiles (#1733), fade and subwoofer and the alert chooser (#2365) are not
driven here.
