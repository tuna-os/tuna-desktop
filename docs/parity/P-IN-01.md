# P-IN-01

**Behavior:** IME composition in GTK apps

**Status:** partial

**Owner:** IBus deletions not touching the cursor are dropped, which is protocol parity with GNOME (text-input-v3 and input-method-v2 delete only around the cursor, and GNOME relays through the same protocols; not a gap); `SetCursorLocationRelative` is not applicable (only IBus's own GTK module sends it; the bridge sends global coordinates, as GNOME Shell does); the candidate popup has no on-screen-keyboard suggestions; listing and choosing the configured XKB/IBus input sources is covered by [P-IN-06](P-IN-06.md); an fcitx5-style input method takes over when it binds first; XWayland (XIM) composition is proven nested only; the installed-image gate runs on the source-built Marlin image, not a published one; the candidate popup's geometry and style are compared with one GNOME 51.2 capture (three candidates, one vertical page, scale 1), without a pixel comparison, and its distilled reference is not committed yet ([#592](https://github.com/tuna-os/tuna-desktop/issues/592))

**Tests:**

- cargo:an_input_method_types_into_the_focused_text_field
- cargo:a_click_on_the_focused_field_after_a_clipboard_round_trip_keeps_text_input_focus
- cargo:a_real_click_on_the_focused_field_after_clipboard_reads_keeps_focus_in_the_actual_runtime
- cargo:an_input_method_binding_late_reenters_the_focused_field_without_a_duplicate_enter
- proof:G-IME
- cargo:surrounding_offsets_count_characters_not_bytes
- cargo:ibus_deletions_become_byte_lengths_around_the_cursor
- cargo:surrounding_text_is_packed_as_an_ibus_text
- cargo:ibus_text_encoding_matches_the_libibus_wire_shape
- cargo:raw_and_nested_ibus_text_decode_without_native_type_assertions
- cargo:content_types_map_to_ibus_purposes_and_hints
- cargo:content_type_is_set_as_the_input_context_property
- cargo:the_bridge_hears_the_text_cursor_in_global_coordinates
- cargo:the_bridge_hears_a_popover_fields_caret_in_global_coordinates
- cargo:the_bridge_hears_a_popover_fields_caret_globally_at_fractional_scale
- proof:G-IME-SURROUNDING
- proof:G-IME-CURSOR
- proof:G-IME-CURSOR-MOVE
- proof:G-IME-ESCAPE
- proof:G-IME-SHELL-ESCAPE
- proof:G-IME-XIM
- runa:a_serialized_lookup_table_is_read_like_libibus
- runa:the_page_holds_the_cursor_with_gnome_index_labels
- runa:later_pages_and_labels_and_horizontal_tables
- runa:the_popup_sits_under_the_cursor_and_stays_on_the_monitor
- cargo:the_popup_is_placed_where_gnome_51_placed_it
- cargo:the_popup_is_styled_like_gnome_51s
- cargo:actual_gtk_candidate_rows_are_laid_out_like_gnome_51s
- cargo:a_press_never_gives_the_keyboard_to_a_surface_that_wants_none
- proof:G-IME-CANDIDATES
- proof:G-IME-PROPERTIES
- proof:G-IME-PROPERTIES-LIFECYCLE
- proof:G-IME-VARIANT-TYPES
- proof:G-IME-TRACE-PRIVATE
- cargo:ibus_properties::tests::typed_modern_and_explicit_legacy_properties
- cargo:ibus_properties::tests::radio_group_matches_visible_siblings_not_submenus_or_separators
- cargo:ibus_properties::tests::same_name_engine_and_same_path_focus_edges_retire_actions
- cargo:ibus_property_menu::tests::old_owner_replies_and_absent_or_replaced_owner_are_refused
- cargo:only_a_session_without_an_ibus_unit_gets_a_bridge_child
- cargo:a_down_unit_in_a_running_session_is_started_through_the_manager_once
- cargo:an_owned_daemon_comes_back_only_from_an_abnormal_exit
- cargo:an_owned_daemon_gets_the_start_up_gnomes_ibus_unit_gets
- cargo:a_bridge_that_dies_first_leaves_nothing_in_its_group
- cargo:session_end_retires_the_group_a_bridge_child_leads
- proof:G-IBUS-OWNER-OWN
- proof:G-IBUS-OWNER-RESTART
- proof:G-IBUS-OWNER-OWN-END
- proof:G-IBUS-OWNER-UNIT
- proof:G-IBUS-OWNER-UNIT-END
- proof:V-IME
- proof:S-RUNA-METHODS
- proof:S-RUNA-AIDS

**Evidence:**

text-input v3 and input-method v2 relay commits;
candidate popups tracked;
IBus as in GNOME: `tuna-ibus-bridge` is IBus's client (GNOME Shell's part), started by the compositor on a private socket when IBus is installed, starting `ibus-daemon --panel disable` itself;
one party owns the session's daemon (#1014; `scripts/tuna-ibus-owner-proof`, G-IBUS-OWNER-*): with no IBus unit the bridge's own non-daemonized child, replaced at once when a signal ends it but not after `ibus exit`, given GNOME's IBus unit start timeout (90 s) to come up, gone with a killed bridge (whose replacement starts its own);
with a unit only the unit's, started once through the user manager;
session end leaves no `ibus-*` process of the display;
preedit and commits reach the app, every key in a focused field goes through IBus;
unhandled keys return through a virtual keyboard only the bridge may hold, with the physical keymap preserved for GTK popovers;
ibus-x11 is supervised only against the private XWayland display;
window moves refresh the global caret;
the field's surrounding text (`SetSurroundingText`, in characters), content type (the input context's `ContentType` property, as libibus sets it, so engines leave password fields alone) and the engine's `DeleteSurroundingText` flow as GNOME Shell's do;
the text cursor reaches `SetCursorLocation` in global coordinates (the bridge holds a bufferless input popup and the compositor re-reports the cursor rectangle to it, and only it, globally; a GtkPopover field's caret from the popover's own origin, as Mutter maps it through the popup's actor);
the GTK shell is IBus's panel as GNOME Shell is (it owns `org.freedesktop.IBus.Panel` on IBus's bus, so the daemon started with `--panel disable` routes the lookup table, auxiliary text and cursor location to it) and draws GNOME 51's candidate popup (`ibusCandidatePopup.js`, `_ibus-popup.scss`): the page's candidates with index labels, the cursor's row highlighted, vertical or horizontal, page buttons, 6px under the cursor;
a click is `CandidateClicked` (the popup never takes the keyboard), the page buttons `PageUp`/`PageDown`, the wheel `CursorUp`/`CursorDown`;
the popup was compared with a GNOME 51.2 capture (`gnome-reference-capture` run 51494957184): recorded geometry and style, not a pixel diff ([measured against Tuna](../gnome-parity.md#ibus-candidate-popup-p-in-01));
unit tests hold its place under the caret, padding, border width, radii, colours and font to the measured figures, a GTK test the real popup's row and label positions and the index text at the top of its row (the `gtk-shell` job runs it under Xvfb), and G-IME-CANDIDATES the live rows' height and pitch to the padding plus the label's height;
the panel also consumes IBus engine properties as GNOME 51's `keyboard.js` does (`crates/shell-gtk/src/ibus_property_menu.rs`, `crates/ibus/src/ibus_properties.rs`): toggles, radio groups, submenus and actions with hidden/disabled state, an InputMode symbol on the indicator, provenance-pinned daemon peers and actions retired on engine/context/owner/lock changes (G-IME-PROPERTIES, G-IME-PROPERTIES-LIFECYCLE; [scope](../testing/ibus-properties.md));
the installed-image gate V-IME (`marlin-vm-integration`, source-built Marlin image) requires that real QEMU keys and clicks compose, delete around the cursor, move the caret with the window and choose a candidate in a GTK 4 entry through the image's own IBus daemon and bridge ([docs/testing.md](../testing.md#marlin-vm-lane))
In a headless Runa session: an input method composes in an app's field and in the overview's search (S-RUNA-METHODS, `runa/methods`).
In a headless Runa session: the menu of an input method of IBus's own daemon shows in the bar (S-RUNA-AIDS, `runa/aids`).
