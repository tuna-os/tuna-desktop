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

## Seen in a VM with Snapshot

In the `media` leg of run 51859607353 (#3289), with a Vivid V4L2 camera and
the camera portal, all PipeWire and WirePlumber units were stopped and stayed
inactive. Snapshot 51 showed no message. Two screen frames taken 31 s apart
were identical, clock overlay included, and the same process answered
accessibility reads throughout with its normal camera controls. Run
51892865415 reached the same step and Snapshot did show "Could not play camera
stream", so the silence is intermittent.

## What this does not show

The reproduction uses no V4L2 camera, no camera portal and no Snapshot. Run
51859607353 recorded neither Snapshot's journal nor its thread states, so it
does not show that no bus error was logged there: the shell starts Snapshot
with its stdout and stderr on `/dev/null`, where its log goes. The leg now runs
that Snapshot under `systemd-cat` and accepts a missing message only after it
has seen both streams reach the journal, found no error there since the stop,
and found the main thread running or idle. No VM run has shown that result yet.
