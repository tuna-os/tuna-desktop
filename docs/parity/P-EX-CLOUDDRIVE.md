# P-EX-CLOUDDRIVE

**Behavior:** Cloud drives with files on demand (Tuna addition beyond GNOME 51, whose GVFS cloud locations work online only): list placeholders, keep a file on this device, free up its space, and keep both versions of a conflict

**Status:** partial

**Owner:** Deliberate addition; GNOME 51 behavior is unchanged. Owner: services; tracked in [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977)

**Tests:**

- proof:G-CLOUDDRIVE-PLACEHOLDER
- proof:G-CLOUDDRIVE-PIN
- proof:G-CLOUDDRIVE-CONFLICT
- proof:G-CLOUDDRIVE-RESTART
- proof:G-CLOUDDRIVE-NEWFILE
- proof:G-CLOUDDRIVE-WEB-URL
- proof:G-CLOUDDRIVE-VERSIONS
- proof:G-CLOUDDRIVE-WEB-ONLY
- proof:G-CLOUDDRIVE-FILES-MENU
- proof:G-CLOUDDRIVE-WEBDAV
- proof:G-CLOUDDRIVE-STATUS
- proof:G-CLOUDDRIVE-SCHEDULE
- proof:G-CLOUDDRIVE-AUTO-PAUSE
- proof:G-CLOUDDRIVE-ACCOUNT
- proof:G-CLOUDDRIVE-ACCOUNT-LIVE
- proof:G-CLOUDDRIVE-SERVICE
- proof:G-QS-CLOUD-DRIVES
- proof:G-QS-CLOUD-DRIVES-ABSENT
- proof:G-CLOUD-DRIVES-NOTIFY
- cargo:a_listed_item_is_an_online_only_placeholder_until_it_is_opened
- cargo:a_pinned_item_is_readable_offline_and_follows_the_remote
- cargo:free_up_space_drops_only_synced_content
- cargo:free_up_space_refuses_unsynced_changes
- cargo:free_up_space_refuses_when_the_remote_copy_is_not_confirmed
- cargo:a_two_sided_change_keeps_both_versions
- cargo:a_conflict_copy_never_takes_an_existing_name
- cargo:a_save_during_a_download_becomes_a_conflict_copy
- cargo:an_untracked_local_file_is_never_overwritten
- cargo:saves_during_free_up_space_are_both_kept_signalled_and_uploaded
- cargo:saves_during_a_remote_deletion_are_both_kept_signalled_and_uploaded
- cargo:a_remote_update_keeps_the_permissions_of_the_local_file
- cargo:hostile_remote_names_are_rejected
- cargo:nothing_is_written_through_a_symlink
- cargo:an_engine_error_text_never_reaches_the_bus
- cargo:a_pin_survives_a_restart_and_follows_the_remote
- cargo:a_local_edit_made_while_stopped_is_uploaded
- cargo:edits_on_both_sides_while_stopped_keep_both_versions
- cargo:a_remote_deletion_while_stopped_removes_only_an_unchanged_file
- cargo:a_store_of_another_account_is_kept_aside_and_loses_no_file
- cargo:a_damaged_store_is_kept_aside_and_loses_no_file
- cargo:an_out_of_date_store_loses_no_content
- cargo:a_store_inside_the_drive_is_refused
- cargo:a_failed_save_is_reported_and_leaves_no_pin
- cargo:a_new_local_file_is_uploaded_once
- cargo:a_new_file_made_while_offline_is_uploaded_once_online
- cargo:a_new_file_created_remotely_during_its_upload_keeps_both_versions
- cargo:links_special_files_and_temporary_files_are_not_uploaded
- cargo:a_name_that_is_not_utf8_is_reported_and_other_files_still_sync
- cargo:a_file_and_folder_clash_is_reported_and_changes_nothing
- cargo:a_deleted_or_renamed_local_file_does_not_delete_the_remote_one
- cargo:local_files_of_another_account_are_held_until_accepted
- cargo:a_held_file_that_differs_from_the_remote_one_is_left_alone
- cargo:a_held_file_is_not_uploaded_when_the_remote_one_is_deleted
- cargo:a_held_file_cannot_be_pinned_until_accepted
- cargo:a_file_saved_during_a_download_is_held_too
- cargo:a_synced_file_still_syncs_and_conflicts_while_others_are_held
- cargo:a_lost_store_over_a_folder_with_files_holds_them
- cargo:a_drive_that_started_empty_does_not_hold_after_a_restart
- cargo:a_failed_save_leaves_local_files_held
- cargo:a_web_address_leaves_a_placeholder_online_only
- cargo:a_file_without_a_web_address_and_a_folder_are_told_apart
- cargo:an_unsafe_web_address_is_refused_and_not_repeated
- cargo:a_web_address_does_not_wait_for_a_transfer
- cargo:earlier_versions_are_listed_newest_first
- cargo:a_file_without_earlier_versions_is_told_from_one_without_a_history
- cargo:listing_versions_leaves_a_placeholder_online_only
- cargo:a_bad_or_duplicate_version_id_is_refused_and_not_repeated
- cargo:versions_of_what_is_not_a_file_with_bytes_are_refused
- cargo:listing_versions_does_not_wait_for_a_transfer
- cargo:a_webdav_file_has_no_version_history_yet
- cargo:the_versions_of_a_file_are_listed_without_a_download_over_the_bus
- cargo:the_files_menu_opens_and_copies_the_web_address_over_the_bus
- cargo:a_web_only_item_is_never_downloaded
- cargo:an_item_that_becomes_web_only_after_the_listing_leaves_no_file
- cargo:a_pinned_item_that_becomes_web_only_during_a_sync_is_not_a_failure
- cargo:free_up_space_drops_the_old_pin_of_a_web_only_item
- cargo:a_local_file_in_the_place_of_a_web_only_item_is_kept
- cargo:free_up_space_notices_that_a_file_became_web_only
- cargo:an_upload_to_an_item_that_became_web_only_keeps_the_local_file
- cargo:a_web_only_item_is_not_stored_as_a_file_to_upload
- cargo:a_local_file_in_the_place_of_a_web_only_item_survives_a_restart
- cargo:a_failed_download_of_a_former_web_only_item_is_not_stored
- cargo:a_new_file_below_a_web_only_item_is_not_uploaded
- cargo:a_held_file_in_the_place_of_a_web_only_item_is_left_alone
- cargo:a_deleted_conflict_copy_that_became_web_only_is_not_stored
- cargo:a_webdav_drive_lists_downloads_and_uploads
- cargo:a_large_file_survives_the_round_trip
- cargo:a_stale_webdav_upload_is_refused_and_both_versions_are_kept
- cargo:a_file_created_on_the_webdav_server_meanwhile_is_not_overwritten
- cargo:names_with_special_characters_survive_webdav
- cargo:a_hostile_webdav_href_writes_nothing_outside_the_drive
- cargo:a_webdav_href_may_be_a_whole_address
- cargo:a_malformed_webdav_listing_fails
- cargo:a_webdav_redirect_is_not_followed
- cargo:a_truncated_webdav_download_leaves_the_local_file_unchanged
- cargo:a_webdav_upload_without_an_etag_in_the_answer_is_settled_by_the_next_sync
- cargo:a_weak_webdav_etag_is_refused
- cargo:a_webdav_error_status_removes_no_local_file
- cargo:an_unreachable_webdav_server_is_offline_and_a_tls_failure_is_not
- cargo:a_webdav_folder_is_not_a_file
- cargo:a_webdav_upload_sends_exactly_the_given_size
- cargo:an_unsafe_webdav_account_is_refused
- cargo:a_webdav_web_address_needs_a_nextcloud_file_id
- cargo:exactly_the_given_size_is_read
- cargo:a_file_that_grows_during_its_upload_is_sent_as_it_was_and_stays_unsynced
- cargo:a_file_that_shrinks_during_its_upload_fails_and_is_kept
- cargo:a_local_failure_is_not_blamed_on_the_webdav_server
- cargo:an_encoded_webdav_download_is_refused
- cargo:the_folders_of_a_new_webdav_file_are_created_safely
- cargo:a_webdav_file_that_is_deleted_or_changed_meanwhile_is_told_apart
- cargo:a_webdav_answer_about_another_item_is_refused
- cargo:a_path_outside_the_webdav_collection_is_never_requested
- cargo:a_proxy_never_sees_a_loopback_webdav_account
- cargo:a_webdav_server_that_stalls_is_given_up_as_offline
- cargo:a_paused_sync_transfers_nothing_and_the_next_one_catches_up
- cargo:a_pause_during_a_sync_stops_before_the_next_file
- cargo:explicit_requests_work_while_paused
- cargo:the_status_answers_during_a_transfer
- cargo:the_status_tells_errors_and_offline_until_they_are_over
- cargo:a_new_file_that_cannot_be_uploaded_is_an_error_in_the_status
- cargo:the_overall_status_and_pause_are_served_over_the_bus
- cargo:a_scheduled_sync_runs_without_a_call_over_the_bus
- cargo:scheduled_syncs_follow_changes_on_both_sides
- cargo:a_service_syncs_nothing_by_itself_until_told_to_start
- cargo:only_the_end_of_a_pause_starts_a_sync_at_once
- cargo:a_resume_during_a_running_sync_leads_to_one_more
- cargo:failed_syncs_come_ever_later_and_a_resume_retries_at_once
- cargo:dropping_the_handle_stops_syncing_and_releases_the_drives
- cargo:syncing_ends_when_the_connection_closes
- cargo:a_slow_drive_does_not_delay_another
- cargo:syncing_pauses_by_itself_on_a_metered_connection_and_in_power_saver_mode_over_the_bus
- cargo:a_user_pause_outlasts_the_automatic_ones_over_the_bus
- cargo:a_second_follower_replaces_the_first
- cargo:services_that_are_absent_leave_or_answer_wrongly_do_not_pause
- cargo:a_service_that_does_not_answer_holds_up_the_start_only_shortly
- cargo:following_ends_when_a_connection_closes
- cargo:each_pause_reason_applies_alone_and_ends
- cargo:the_first_of_several_pause_reasons_is_told
- cargo:a_pause_override_ends_with_its_reason
- cargo:a_reason_that_starts_during_a_pause_override_pauses
- cargo:a_user_pause_and_resume_under_a_condition
- cargo:a_resume_without_a_pause_stores_nothing
- cargo:a_nextcloud_account_gets_a_synced_folder_over_the_bus
- cargo:without_online_accounts_there_are_no_drives
- cargo:accounts_that_are_no_enabled_nextcloud_are_not_reported
- cargo:an_account_that_cannot_be_used_safely_is_skipped_without_its_password
- cargo:an_account_over_https_opens_without_contacting_its_server
- cargo:two_objects_with_one_account_id_do_not_share_a_folder
- cargo:an_existing_folder_is_never_adopted
- cargo:two_accounts_keep_their_folders_when_their_order_changes
- cargo:a_missing_or_replaced_folder_is_neither_recreated_nor_followed
- cargo:a_damaged_names_file_opens_no_drive_and_is_kept
- cargo:a_folder_whose_name_cannot_be_remembered_is_not_left_behind
- cargo:a_failing_password_leaves_no_folder_and_does_not_stop_another_account
- cargo:no_error_or_reason_names_the_account
- cargo:an_account_added_while_the_service_runs_gets_a_synced_folder
- cargo:an_account_removed_during_a_transfer_keeps_its_files_and_signals_no_more
- cargo:an_account_that_needs_attention_is_closed_until_it_does_not
- cargo:a_change_that_does_not_matter_neither_reopens_a_drive_nor_asks_again
- cargo:a_burst_of_changes_is_one
- cargo:a_restart_of_online_accounts_closes_nothing
- cargo:an_account_back_during_a_transfer_waits_for_the_end_of_its_old_drive
- cargo:an_account_added_while_paused_starts_paused
- cargo:a_stuck_account_does_not_delay_another
- cargo:an_account_switched_off_while_its_password_is_awaited_gets_no_folder
- cargo:a_changed_address_opens_the_folder_again_and_holds_its_files
- cargo:a_damaged_names_file_closes_only_what_is_gone_and_opens_nothing
- cargo:only_signals_of_online_accounts_count
- cargo:dropping_the_handle_stops_following_and_releases_the_connection
- cargo:following_ends_when_the_connection_closes
- cargo:an_account_switched_off_and_on_is_followed_without_a_restart_over_the_bus
- cargo:the_service_process_syncs_an_account_and_goes_on_after_a_restart_over_the_bus
- cargo:a_second_service_process_fails_before_it_reads_an_account_or_makes_a_folder
- cargo:the_service_process_ends_successfully_with_the_session_bus
- cargo:the_service_process_pauses_by_itself_if_there_is_a_system_bus
- cargo:the_folders_of_the_process_come_from_absolute_paths_only
- cargo:a_new_state_folder_and_its_parents_are_private
- cargo:the_permissions_of_a_wide_state_folder_are_narrowed
- cargo:a_state_folder_that_is_a_symlink_or_a_file_is_refused
- cargo:a_state_folder_of_another_user_is_refused_and_not_changed
- cargo:version_and_help_are_printed_without_a_bus
- cargo:a_wrong_start_fails_without_repeating_what_it_was_given
- cargo:the_unit_fits_the_service_and_nothing_starts_it
- cargo:the_delay_grows_with_the_duration_of_the_sync_between_its_limits
- cargo:failures_double_the_delay_up_to_the_limit_and_a_success_resets_it
- cargo:a_signal_given_before_the_wait_is_not_lost
- cargo:a_held_file_that_differs_is_downloaded_again_only_after_a_change
- cargo:cloud_drives_tile_tells_each_state
- cargo:cloud_drives_unknown_state_has_no_subtitle
- cargo:cloud_drives_tile_needs_an_owner_a_folder_and_a_status
- cargo:cloud_drives_click_sends_the_opposite
- cargo:cloud_drives_ignore_a_root_that_is_not_absolute
- cargo:cloud_drives_open_an_escaped_file_uri
- cargo:cloud_drives_conflict_must_lie_below_one_listed_root
- cargo:cloud_drives_conflicts_share_one_notification_with_a_count
- cargo:cloud_drives_conflict_names_stay_plain_text_without_paths
- cargo:cloud_drives_show_both_versions_by_escaped_uri
- cargo:cloud_drives_error_is_told_once_until_up_to_date
- cargo:cloud_drives_error_needs_the_tile_and_ends_with_the_service

**Evidence:**

The `org.tuna.CloudDrive1` D-Bus contract, the sync core and a WebDAV engine for Nextcloud exist (`crates/clouddrive`, which keeps pins and synced versions across a restart and uploads new local files), tested on a private bus against a mock remote and a small WebDAV test server.
The WebDAV engine has not been tested against a real Nextcloud.
The service can sync its drives by itself on a timer, which backs off after failures and respects the pause; there is no file watch.
A service binary, `tuna-clouddrive`, runs all of this for one person, and has a user unit (`share/systemd/user/tuna-clouddrive.service`). No package has either, and nothing starts or enables them. The built binary is tested as a child process on a private bus against stand-ins, not against a real GOA, a real Nextcloud or a real systemd user session.
The service can also pause by itself on a metered connection and in power-saver mode, gives the reason over D-Bus, and lets a person override it until the reason ends. This is tested only against stand-ins for NetworkManager and the power profiles service. The shell's tile shows such a pause as paused and can override it, but does not give the reason yet.
The service opens a drive, in a new folder of its own, for each Nextcloud account in GNOME Online Accounts (GOA) that has Files switched on. A running service follows accounts that are added, switched off or on, changed or removed, without a restart, and leaves the files of an account that is switched off or removed in place. This is tested only against a stand-in for GOA and the WebDAV test server.
The contract can give a file's web address, and a Files menu plugin (`share/nautilus-python/extensions/tuna-clouddrive.py`) uses it for Open in Browser and Copy Link on cloud items ([#1979](https://github.com/tuna-os/tuna-desktop/issues/1979)). The plugin's functions are tested against the service; it is not installed yet and has not been tested inside a running Nautilus.
The contract can list a file's earlier versions, but so far this works only against the mock remote: the WebDAV engine reports no version history, and no version can be restored.
Items without bytes, such as native Google Docs, are web-only: the core never downloads them as an empty file. Opening them in the browser by default still needs placeholders on disk.
The contract also gives the overall status and can pause syncing. The shell's Cloud Drives tile (`crates/shell-gtk/src/cloud_drives.rs`, [#1978](https://github.com/tuna-os/tuna-desktop/issues/1978)) shows it, pauses and resumes, and opens a drive's folder. The shell also shows a notification for conflicts, whose Show Conflict selects both versions in the file manager, and one when syncing fails. All of it is proved in the nested shell against a stand-in for the service (`scripts/tuna-gtk-shell-proof --cloud-drives-only`), and users see none of it yet, because no service is installed yet.
Nothing is installed or user-visible yet: no package has the service, and there is no question about unsynced changes when an account is switched off, no OneDrive or Google Drive engine, FUSE placeholders, emblems, Sign in again or Flatpak portal journey.
Contract, data-safety rules and open questions: [ADR 0020](../adr/0020-cloud-drive-service.md).
