# tuna-ipp

CUPS IPP/1.1 wire codec, bounded HTTP/1.1 transport (`CupsClient`) and
print-queue domain model shared by `tuna-shell-gtk` and the fuzz
harness. Pure `std` + `libc`, with no GTK, GLib or D-Bus dependencies.

## Public API (`src/lib.rs`)

- **IPP/1.1 wire codec**: `encode_request`, `decode_response`,
  `IppMessage`, `IppAttr`, `IppValue`, `OutAttr`, and IPP tag/op/status
  constants.
- **HTTP/1.1 framing**: `build_post` and `parse_response_head`.
- **Bounded client**: `CupsClient`, `Endpoint`, `resolve_endpoints`,
  `resolve_endpoints_from`, `CupsError`, `CupsErrorKind`, plus
  `cups_user`, `natural_language`, `printer_uri`, `uri_escape`,
  `default_from_lpoptions`, `lpoptions_file_from_home`,
  `testprint_candidates` and `find_testprint`.
- **Print-queue model**: `Snapshot`, `PrinterEntry`, `Printer`,
  `PrintJob`, `Marker`, `PrinterState`, `JobState`, `reason_status`,
  `error_banner` and `valid_printer_name`.

Tests are inline in `src/lib.rs`.

## Dependents

- `tuna-shell-gtk` (`crates/shell-gtk/src/printers.rs`)
- `tuna-control-fuzz` (`fuzz/fuzz_targets/ipp_response.rs`)

Stability: internal, not published, no SemVer promise — see the
[API stability policy](../../docs/api-stability.md).
