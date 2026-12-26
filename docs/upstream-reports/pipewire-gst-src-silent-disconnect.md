# pipewiresrc: a lost daemon connection stops the stream without a bus message

For the PipeWire issue tracker (gitlab.freedesktop.org/pipewire/pipewire),
component GStreamer elements. Not filed yet.

## Summary

When the PipeWire daemon goes away while `pipewiresrc` is streaming, buffers
stop and the element posts neither an error nor EOS. An application that
relies on the bus cannot tell that the stream is gone. Snapshot 51 shows
"Could not play camera stream" only for a bus error (aperture
`viewfinder.rs`, `on_pipeline_error`).

The device provider reports no `device-removed` either when the daemon stops.
It does report one when the process that owns the node exits while the daemon
is still running.

## Cause, from the source

- `stream.c` `on_core_error`: `-EPIPE` on the core sets the stream to
  `UNCONNECTED`, not `ERROR`.
- `gstpipewiresrc.c` `on_state_changed` does nothing for `UNCONNECTED`, and
  `create` returns `GST_FLOW_FLUSHING`, which pauses the task silently.

## Reproduction

PipeWire 1.6.12 and WirePlumber 0.5.19 (Fedora 44 packages), with a
`videotestsrc ! pipewiresink mode=provide` video source and
`pipewiresrc ! videoconvert ! fakesink` as the consumer, both run by
`gst-launch-1.0`. Stopping WirePlumber, PipeWire, or both stopped the buffers;
five seconds later the consumer was still running and had logged no error or
EOS.

## What this does not show

The reproduction uses no V4L2 camera, no camera portal and no Snapshot. It
does not explain what Snapshot did in the `media` leg of run 51859607353
(#3289). There WirePlumber owns the camera node and systemd stops it before
PipeWire, so a removed camera would be expected. The leg's
`camera-pipewire-loss-diagnostic` now records Snapshot's thread states and
journal to settle that.
