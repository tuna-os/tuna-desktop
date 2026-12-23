# P-OV-02

**Behavior:** Overview shows the workspace strip with thumbnails; drag or click switches

**Status:** pass (nested)

**Owner:** none: insertion gaps show the 18px marker, shift later thumbnails by 24px, and insert/move with dynamic workspace pruning; frame 16b thumbnail strip is 3.6% off, marker-only crop 0.0% off

**Tests:**

- proof:G-WS-THUMBS
- proof:G-OV-DND
- proof:G-WS-INSERT
- cargo:thumbnails_strip_matches_gnome_51
- cargo:two_workspaces_have_no_strip
- cargo:thumbnail_decor_rounds_and_rings
- cargo:a_dragged_preview_shrinks_fades_and_follows_the_pointer
- cargo:drops_land_on_thumbnails_and_neighbor_cards
- proof:V-OVERVIEW-PICKER

**Evidence:**

three or more workspaces show GNOME 51's strip (43x26 thumbnails, an indicator in GNOME's accent-color, card shrunk to 849x509) and a click switches;
a window preview drags (shrunk to 256px, faded) onto a thumbnail or neighbor card to move the window (`overview.rs`);
parity frame 16-overview-workspaces is 1.4% off GNOME;
on the installed Marlin image V-OVERVIEW-PICKER checks the strip, card, accent ring, a thumbnail click and a preview drag onto a thumbnail with real QMP input (`scripts/lib/vm_shell_gates.py`)
