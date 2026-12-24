# Screenshot flash runtime proof

```sh
cargo build -p tuna-compositor --bin tuna-compositor --example tuna-color-cast-client
scripts/tuna-screenshot-flash-proof --compositor target/debug/tuna-compositor --artifacts <new-directory>
```

It needs system Python with Pillow and PyGObject, Xvfb, scrot, xdotool, and D-Bus. CI runs it in the gtk-shell lane, and the parity ledger reads its `assertions.txt` for P-AN-10.

The nested compositor supervises a fixture (`scripts/lib/tuna-screenshot-flash-client.py`) in the shell's place. The fixture opens the control session and declares its session-bus name there, as the shell does, and then calls the production screenshot service. `tuna-color-cast-client` encodes and decodes its control frames. A private display and bus isolate each run. The runtime directory is a new one in `/tmp`, removed at the end: below a CI checkout the control socket's path would pass the 108-byte limit. This exercises real rendered pixels and saved PNGs; it does not exercise the GTK screenshot picker or physical display hardware.

The gates:

- `G-SCREENSHOT-FLASH-CLOCK`: a flashing capture is white at once, has the opacity GNOME 51 drew at 125, 250 and 375 ms (`tests/gnome-reference/desktop-motion-reference.json`), and restores the background at 500 ms. The saved PNG excludes the flash, the reply waits for the fade, and a capture without the flash leaves the output unchanged.
- `G-SCREENSHOT-FLASH-AREA`: `FlashArea` fills its rectangle to the edge pixels, leaves the pixels beside it unchanged, and rejects an invalid area.
- `G-SCREENSHOT-FLASH-POLICY`: motion settings apply live. Reduced Motion keeps the fade, animations off draws none and replies with the clock frozen, and slow-down factor 2 takes 1000 ms.
- `G-SCREENSHOT-FLASH-DENIED`: an unrelated caller is refused, and a failed capture draws no flash.

The proof also checks that the running compositor is the given binary and that every owned process and the private runtime are gone. `manifest.json` records the source revision, the binary hashes and the sampled pixels.

The animation clock freezes at its actual initialization offset, and samples advance relative to that offset. Each polling capture uses a fresh filename: scrot preserves an existing destination by creating a numbered file, so rereading the original destination observes stale pixels.

GNOME performance comparisons, physical GPU output, GTK picker integration, and the full v1 release gates require their own evidence.
