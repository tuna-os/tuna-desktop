# Taildrive lists peers that cannot share

For the Tailscale issue tracker (github.com/tailscale/tailscale). Filed as
[tailscale/tailscale#23481](https://github.com/tailscale/tailscale/issues/23481).
Found in #3599; the user-facing explanation is in
[troubleshooting](../troubleshooting.md#tailnet-files).

## Summary

The Taildrive WebDAV root (`http://100.100.100.100:8080/<tailnet>/`) can list
a peer that cannot share anything, such as an Android phone. Opening it fails
with `404 Not Found`:

```text
gio: dav://100.100.100.100:8080/<tailnet>/pixel-9a-1: HTTP Error: Not Found
```

Tailscale's documentation says Android and iOS devices cannot share folders,
so the peer should not be listed.

## Cause, from the source

Read at commit `b3c6c817`; not reproduced against a debug build.

- `ipn/ipnlocal/drive.go`, `driveRemoteSource.Remotes`: a peer is
  `Available` when it is online, has a PeerAPI address and has the
  `TaildriveSharer` peer capability. Nothing checks that its platform can
  share.
- `drive/driveimpl/dirfs`: the root lists every available peer.
- `ipn/ipnlocal/peerapi_drive.go`, `handleServeDrive`, on the peer: it
  answers 404 `taildrive not enabled` without the `drive:share` node
  attribute, and 404 `taildrive not supported on platform` when no
  `DriveForRemote` is set. `cmd/tailscaled` sets it; the Android phone in
  #3599 was not checked for which of the two it answered.

## Suggested fix

List a peer only when it can serve Taildrive, for example by leaving out
Android and iOS peers by their `Hostinfo.OS`.
