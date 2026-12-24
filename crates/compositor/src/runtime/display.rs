//! GNOME Settings' display configuration in the running session (#340):
//! the state `org.gnome.Mutter.DisplayConfig` reports, applying a
//! verified configuration to the backend, and Mutter's confirmation of
//! persistent changes (GNOME Shell's "Keep these display settings?",
//! reverted after 20 seconds unless kept).

use std::time::Duration;

use smithay::output::Scale;

use super::{clamp_scale, logical_size, Backend, Runtime};
use crate::display_config::{
    self, Confirmation, DisplayState, LogicalState, Method, ModeSpec, MonitorState, SwitchConfig,
};
use crate::monitors::{MonitorSpec, MonitorsConfig};
use crate::State;

/// Apply `layouts` to the outputs, around the DRM leases: those in the way
/// end first, since the layout is tested and committed on their CRTCs, and
/// monitors are offered for lease only once they are off. A refused layout
/// brings the previous offers back.
#[cfg(feature = "drm")]
fn apply_drm_layout(
    drm: &mut crate::drm::DrmBackend,
    mut lease: Option<&mut crate::drm::lease::LeaseDevice>,
    layouts: &[display_config::OutputLayout],
) -> Result<(), String> {
    if let Some(lease) = &mut lease {
        lease.make_way(&drm.lease_desktop_after(layouts));
    }
    let result = drm.apply_layout(layouts);
    if let Some(lease) = lease {
        lease.set_desktop(drm.lease_desktop());
    }
    result
}

impl Runtime {
    /// What GetCurrentState reports. The nested output is one monitor
    /// with one mode, the host window's size: a window cannot change
    /// the host's mode, be mirrored or switched off.
    pub(super) fn display_state(&self) -> DisplayState {
        match &self.backend {
            Backend::Winit(backend) => {
                let Some(output) = self.state.primary_output() else {
                    return DisplayState::default();
                };
                let name = output.name();
                let properties = output.physical_properties();
                let (size, refresh) = match output.current_mode() {
                    Some(mode) => (mode.size, mode.refresh),
                    None => (backend.window_size(), 60_000),
                };
                DisplayState {
                    serial: 0,
                    monitors: vec![MonitorState {
                        spec: MonitorSpec {
                            connector: name.clone(),
                            vendor: properties.make,
                            product: properties.model.clone(),
                            serial: name.clone(),
                        },
                        display_name: properties.model,
                        builtin: false,
                        width_mm: 0,
                        height_mm: 0,
                        modes: vec![ModeSpec {
                            width: size.w,
                            height: size.h,
                            refresh: refresh as f32 / 1000.0,
                            interlaced: false,
                        }],
                        preferred: 0,
                        current: Some(0),
                        color_mode: display_config::ColorMode::Default,
                        supported_color_modes: vec![display_config::ColorMode::Default],
                        privacy_screen: None,
                        for_lease: false,
                    }],
                    logical: vec![LogicalState {
                        x: 0,
                        y: 0,
                        scale: self.scale,
                        transform: 0,
                        primary: true,
                        monitors: vec![name],
                    }],
                }
            }
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => drm.display_state(),
        }
    }

    /// Republish the display state when the outputs may have changed
    /// (cheap otherwise); a new state bumps the serial and announces
    /// MonitorsChanged.
    pub(super) fn publish_display_state(&mut self) {
        #[cfg(feature = "drm")]
        let mut hardware_reverted = false;
        #[cfg(feature = "drm")]
        let mut hardware_committed = false;
        let key = match &mut self.backend {
            Backend::Winit(backend) => {
                let size = self
                    .state
                    .primary_output()
                    .and_then(|o| o.current_mode())
                    .map(|m| m.size)
                    .unwrap_or_else(|| backend.window_size());
                (size.w, size.h, self.scale.to_bits())
            }
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                // The layout to restore may light a monitor for lease.
                let mut lease = self.state.protocols.drm_lease.as_mut();
                if let (Some(lease), Some(layouts)) = (&mut lease, drm.layout_to_restore()) {
                    lease.make_way(&drm.lease_desktop_after(layouts));
                }
                if drm.take_mode_reverted() {
                    if let Some(lease) = lease {
                        lease.set_desktop(drm.lease_desktop());
                    }
                    self.display_published = None;
                    hardware_reverted = true;
                }
                // Hotplug invalidates pending confirmations too: never save
                // a pre-hotplug HDR request after a sink was replaced.
                hardware_reverted |= drm.take_connectors_changed();
                hardware_committed = !drm.configuration_pending();
                (0, 0, drm.layout_generation())
            }
        };
        #[cfg(feature = "drm")]
        if hardware_reverted {
            self.display_configs
                .hardware_reverted(self.display_state().live_config());
        }
        #[cfg(feature = "drm")]
        if hardware_committed {
            let confirmation = self.display_configs.hardware_committed();
            self.handle_display_confirmation(confirmation);
        }
        if self.display_published == Some(key) {
            return;
        }
        #[cfg(feature = "drm")]
        {
            self.sync_drm_outputs();
            if let Backend::Drm(drm) = &self.backend {
                for (name, params) in drm.output_colour_states() {
                    self.state.set_output_color_state(&name, params);
                }
            }
        }
        self.display_published = Some(key);
        self.wallpaper.monitors_changed();
        self.display_share.publish(self.display_state());
        self.update_monitor_switch();
    }

    /// GNOME's privacy screen setting (#356): a new read of
    /// `privacy-screen` switches the privacy screens; a hotkey's change
    /// writes it back. Neither waits on GSettings; a changed privacy
    /// screen bumps the layout generation, so the publish that follows
    /// announces MonitorsChanged.
    #[cfg(feature = "drm")]
    pub(super) fn privacy_screen_tick(&mut self) {
        let (Some(settings), Backend::Drm(drm)) =
            (&self.privacy_screen_settings, &mut self.backend)
        else {
            return;
        };
        if let Some(value) = settings.poll() {
            drm.privacy_setting_read(value);
        }
        if let Some(value) = drm.take_privacy_setting_write() {
            settings.write(value);
        }
    }

    /// `ApplyMonitorsConfig` with a verified configuration (method
    /// temporary or persistent), as Mutter's monitor manager applies it:
    /// a pending confirmation is cancelled first, the backend applies
    /// the configuration (refusing it whole if the hardware does), and
    /// a persistent one asks GNOME Shell to confirm.
    pub(super) fn on_apply_monitors(
        &mut self,
        config: MonitorsConfig,
        method: Method,
        reply: std::sync::mpsc::Sender<Result<(), String>>,
    ) {
        let result = self.apply_monitors_config(config, method);
        if result.is_ok() {
            // Another configuration is in effect: none of GNOME's
            // switch-monitor choices (`current_switch_config`).
            self.switch_config = None;
        }
        self.update_monitor_switch();
        let _ = reply.send(result);
    }

    /// The shared tail of `ApplyMonitorsConfig` and the switch-monitor
    /// popup: confirmation bookkeeping around the backend applying it.
    fn apply_monitors_config(
        &mut self,
        config: MonitorsConfig,
        method: Method,
    ) -> Result<(), String> {
        let live = self.display_state().live_config();
        self.display_configs.ensure_current(live);
        self.display_configs.cancel_confirmation();
        let result = self.apply_monitors(&config);
        match &result {
            Ok(()) => {
                // Keyed as Mutter keys it with the lid closed: a closed
                // panel is not among the disabled monitors.
                #[cfg(feature = "drm")]
                let config = display_config::without_closed_panels(config, &self.closed_panels());
                if let Some(generation) = self.display_configs.applied(config, method) {
                    self.request_display_confirmation(generation);
                }
            }
            Err(error) => eprintln!("tuna-compositor: display configuration refused: {error}"),
        }
        self.publish_display_state();
        result
    }

    /// GNOME's switch-monitor popup choice (`switch_config_idle_cb`,
    /// mutter 51 `meta-monitor-manager.c`): the layout for it, built from
    /// the monitors in effect, applied as a temporary configuration, so no
    /// confirmation is asked. Nothing happens when the monitors cannot be
    /// switched or no layout fits.
    pub(super) fn switch_monitor(&mut self, kind: SwitchConfig) {
        let state = self.display_state();
        let Some(config) = display_config::switch_config(&state, kind) else {
            eprintln!("tuna-compositor: no monitor layout for {kind:?}");
            return;
        };
        match self.apply_monitors_config(config, Method::Temporary) {
            Ok(()) => self.switch_config = Some(kind),
            Err(error) => {
                eprintln!("tuna-compositor: failed to use switch monitor configuration: {error}")
            }
        }
        self.update_monitor_switch();
    }

    /// Tell the shell what the switch-monitor popup reads
    /// (`can_switch_config`, `has_builtin_panel`, `get_switch_config`).
    fn update_monitor_switch(&mut self) {
        let state = self.display_share.snapshot();
        self.control
            .set_monitor_switch(crate::control::MonitorSwitchState {
                can_switch: display_config::can_switch(&state),
                has_builtin: display_config::has_builtin(&state),
                current: self.switch_config,
            });
    }

    /// Mutter's `request_persistent_confirmation`: revert after the
    /// timeout unless GNOME Shell's dialog keeps the change first.
    fn request_display_confirmation(&mut self, generation: u64) {
        let timeout = display_config::CONFIRMATION_TIMEOUT_SECS;
        if let Err(error) = self.arm_timer(Duration::from_secs(timeout.into()), move |rt| {
            rt.display_confirmation_timed_out(generation)
        }) {
            eprintln!("tuna-compositor: display confirmation timer: {error}");
        }
        self.control
            .queue_message(tuna_shell_control::Message::ConfirmDisplayChange {
                timeout_secs: timeout,
            });
    }

    fn display_confirmation_timed_out(&mut self, generation: u64) {
        if self.display_configs.timed_out(generation) {
            eprintln!("tuna-compositor: display change not kept; reverting");
            self.restore_previous_display_config();
        }
    }

    /// GNOME Shell's answer (`meta_monitor_manager_confirm_configuration`):
    /// "Keep Changes" saves the configuration, "Revert Settings"
    /// restores the previous one.
    pub(super) fn complete_display_change(&mut self, keep: bool) {
        // Consume failed native commits before a fast confirmation can save
        // a configuration that the kernel never displayed.
        self.publish_display_state();
        #[cfg(feature = "drm")]
        if keep && matches!(&self.backend, Backend::Drm(drm) if drm.configuration_pending()) {
            self.display_configs.defer_keep_until_commit();
            return;
        }
        let confirmation = self.display_configs.confirm(keep);
        self.handle_display_confirmation(confirmation);
    }

    fn handle_display_confirmation(&mut self, confirmation: Confirmation) {
        match confirmation {
            Confirmation::Ignored => {}
            Confirmation::Save(config) => match crate::monitors::save(&config) {
                Ok(path) => eprintln!(
                    "tuna-compositor: display settings saved to {}",
                    path.display()
                ),
                Err(e) => eprintln!("tuna-compositor: display settings not saved: {e}"),
            },
            Confirmation::Restore => self.restore_previous_display_config(),
        }
    }

    /// Mutter's `restore_previous_config`: the configuration before the
    /// unconfirmed one returns, as a temporary configuration.
    fn restore_previous_display_config(&mut self) {
        let Some(previous) = self.display_configs.pop_previous() else {
            return;
        };
        match self.apply_monitors(&previous) {
            Ok(()) => {
                self.display_configs.applied(previous, Method::Temporary);
                self.switch_config = None;
            }
            Err(error) => {
                eprintln!("tuna-compositor: the previous display configuration failed: {error}")
            }
        }
        self.publish_display_state();
    }

    /// A connector was plugged in or unplugged (Mutter's
    /// `meta_monitor_manager_reload`): the backend lights or drops the
    /// outputs, the new monitor set is configured as
    /// `meta_monitor_manager_ensure_configured` does (stored, then the
    /// current or previous configuration that covers it, then linear),
    /// and wl_outputs, windows and DisplayConfig follow.
    #[cfg(feature = "drm")]
    pub(super) fn on_drm_hotplug(&mut self) {
        // Leases and connectors for lease first, so the rescan sees the
        // CRTCs leases still hold.
        if let Some(lease) = self.state.protocols.drm_lease.as_mut() {
            lease.device_changed();
        }
        let live = self.display_state().live_config();
        let leased = self.leased_crtcs();
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let changes = drm.rescan_connectors(&leased);
        if changes.is_empty() {
            return;
        }
        eprintln!(
            "tuna-compositor: drm: hotplug: connected [{}], disconnected [{}]",
            changes.added.join(", "),
            changes.removed.join(", ")
        );
        self.configure_connected(live);
    }

    /// The CRTCs live DRM leases hold.
    #[cfg(feature = "drm")]
    pub(super) fn leased_crtcs(&self) -> Vec<smithay::reexports::drm::control::crtc::Handle> {
        self.state
            .protocols
            .drm_lease
            .as_ref()
            .map(|lease| lease.leased_crtcs())
            .unwrap_or_default()
    }

    /// Mutter's `lid-is-closed` changed (#1363's daily-driver cutline):
    /// with another monitor connected, closing the lid switches the
    /// laptop panel off and the remaining monitors are configured as a
    /// hotplug configures them; opening it brings the panel back as it
    /// was. Runs once per input dispatch, so a lid switch re-added in
    /// the same dispatch as its initial closed state does not flicker.
    /// While the session is away nothing changes; the devices libinput
    /// re-adds on activation dispatch again and catch up.
    #[cfg(feature = "drm")]
    pub(super) fn on_lid_maybe_changed(&mut self) {
        let Backend::Drm(drm) = &self.backend else {
            return;
        };
        if !drm.active || drm.lid_closed() == self.lid_applied {
            return;
        }
        eprintln!(
            "tuna-compositor: drm: lid {}",
            if drm.lid_closed() { "closed" } else { "opened" }
        );
        let live = self.display_state().live_config();
        self.configure_connected(live);
    }

    /// The laptop panels a closed lid switches off now
    /// ([`display_config::lid_split`]).
    #[cfg(feature = "drm")]
    pub(super) fn closed_panels(&self) -> Vec<String> {
        match &self.backend {
            Backend::Drm(drm) => {
                display_config::lid_split(&drm.startup_connectors(), drm.lid_closed()).1
            }
            _ => Vec::new(),
        }
    }

    /// Configure the connected monitors as
    /// `meta_monitor_manager_ensure_configured` does (stored, then the
    /// current or previous configuration that covers them, then linear),
    /// leaving a closed laptop panel off beside another monitor; then
    /// wl_outputs, windows and DisplayConfig follow.
    #[cfg(feature = "drm")]
    fn configure_connected(&mut self, live: MonitorsConfig) {
        self.display_configs.ensure_current(live);
        let primary = self.state.primary_output_name();
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let mut lease = self.state.protocols.drm_lease.as_mut();
        let lid_closed = drm.lid_closed();
        self.lid_applied = lid_closed;
        let connectors = drm.startup_connectors();
        let (_, closed) = display_config::lid_split(&connectors, lid_closed);
        if !connectors.is_empty() {
            let existing: Vec<&MonitorsConfig> = [
                self.display_configs.current(),
                self.display_configs.previous(),
            ]
            .into_iter()
            .flatten()
            .collect();
            let fallback = crate::drm::fallback_scale();
            let layouts = display_config::lid_aware_layouts(
                crate::monitors::load_exact,
                &existing,
                &connectors,
                primary.as_deref(),
                fallback,
                lid_closed,
            );
            if let Err(error) = apply_drm_layout(drm, lease.as_deref_mut(), &layouts) {
                eprintln!("tuna-compositor: drm: hotplug configuration not applied: {error}");
                let linear = display_config::lid_aware_layouts(
                    |_| None,
                    &[],
                    &connectors,
                    primary.as_deref(),
                    fallback,
                    lid_closed,
                );
                if let Err(error) = apply_drm_layout(drm, lease.as_deref_mut(), &linear) {
                    eprintln!("tuna-compositor: drm: linear configuration not applied: {error}");
                }
            }
        }
        // Also without a layout to apply: the rescan may have dropped outputs.
        if let Some(lease) = lease {
            lease.set_desktop(drm.lease_desktop());
        }
        drm.log_outputs();
        self.color.set_gamma_sizes(drm.gamma_sizes());
        let primary_scale = drm.outputs.first().map(|o| o.scale);
        self.sync_drm_outputs();
        if let Some(scale) = primary_scale {
            self.state.set_preferred_scale(scale);
        }
        self.on_display_hotplug_orientation();
        let live = self.display_state().live_config();
        self.display_configs
            .configured(display_config::without_closed_panels(live, &closed));
        // ensure_configured's linear or stored layout is no switch choice.
        self.switch_config = None;
        self.publish_display_state();
    }

    /// Apply a configuration live, with GNOME's ScreenTransition: the
    /// old layout is pictured first when the layout changes.
    pub(super) fn apply_monitors(&mut self, config: &MonitorsConfig) -> Result<(), String> {
        let before = (self.state.hot_corner_outputs(), self.scale.to_bits());
        let snapshots = if self.transitions.wants_screen_snapshot() {
            self.screen_snapshots()
        } else {
            Vec::new()
        };
        let result = self.arrange_monitors(config);
        if (self.state.hot_corner_outputs(), self.scale.to_bits()) != before {
            self.transitions.screen_changed(snapshots);
        }
        result
    }

    /// Each monitor's mode, scale, position and rotation; mirrors and
    /// switched-off monitors on hardware. Layout, rendering and the
    /// per-window client scale follow on the next frame. The sensor
    /// may immediately override a built-in panel's rotation while
    /// orientation lock is off (#345).
    fn arrange_monitors(&mut self, config: &MonitorsConfig) -> Result<(), String> {
        let primary = config
            .logical
            .iter()
            .find(|l| l.primary)
            .or_else(|| config.logical.first())
            .ok_or_else(|| "at least one output must stay on".to_owned())?;
        let primary_scale = clamp_scale(primary.scale);
        match &mut self.backend {
            Backend::Winit(backend) => {
                // One nested output: the verified configuration holds
                // exactly it, in its only mode.
                self.scale = primary_scale;
                if let Some(output) = self.state.primary_output() {
                    let scale = if self.scale == 1.0 {
                        Scale::Integer(1)
                    } else {
                        Scale::Fractional(self.scale)
                    };
                    output.change_current_state(None, None, Some(scale), None);
                }
                if primary.transform != 0 {
                    eprintln!(
                        "tuna-compositor: nested output cannot rotate; ignoring transform {}",
                        primary.transform
                    );
                }
                let size = backend.window_size();
                let (lw, lh) = logical_size(size.w, size.h, self.scale);
                self.state.set_output_size(lw, lh);
                // Anchored layer surfaces (the panel) follow the new
                // size now, not on their next commit.
                crate::layer::arrange_after_commit(&self.state);
            }
            #[cfg(feature = "drm")]
            Backend::Drm(drm) => {
                // A configuration applies as given; the sensor rotates
                // the built-in panel on its next change, as in Mutter.
                apply_drm_layout(
                    drm,
                    self.state.protocols.drm_lease.as_mut(),
                    &display_config::output_layouts(config),
                )?;
            }
        }
        #[cfg(feature = "drm")]
        self.sync_drm_outputs();
        self.state.set_preferred_scale(primary_scale);
        Ok(())
    }

    /// Mirror the hardware outputs into the window manager's output
    /// inventory: each lit leader is a wl_output at its position. Clones
    /// are not (Mutter advertises one per monitor, clones included: a
    /// known difference, see the ledger); switched
    /// off outputs are not (their windows move first). The primary
    /// leader is primary.
    #[cfg(feature = "drm")]
    fn sync_drm_outputs(&mut self) {
        let Backend::Drm(drm) = &self.backend else {
            return;
        };
        // (connector, output, layout position, logical size)
        type Leader = (String, smithay::output::Output, (i32, i32), (i32, i32));
        let leaders: Vec<Leader> = drm
            .outputs
            .iter()
            .filter(|o| o.is_leader())
            .map(|o| (o.name.clone(), o.output.clone(), o.loc, o.logical_size()))
            .collect();
        let gone: Vec<String> = self
            .state
            .outputs
            .iter()
            .map(|entry| entry.name.clone())
            .filter(|name| !leaders.iter().any(|(leader, ..)| leader == name))
            .collect();
        let primary_before = self.state.primary_output_name();
        let before = self.state.output_slices();
        for name in &gone {
            self.state.remove_output(name);
        }
        self.destroy_retired_output_globals_later();
        for (name, output, loc, (lw, lh)) in &leaders {
            let known = self.state.outputs.iter().any(|entry| &entry.name == name);
            self.state.add_output(name, Some(output.clone()), *lw, *lh);
            self.state.set_output_location(name, *loc);
            if !known {
                let global = output.create_global::<State>(&self.state.dh);
                self.state.note_output_global(name, global);
            }
        }
        if let Some((primary, ..)) = leaders.first() {
            self.state.set_primary(primary);
        }
        // Mutter re-homes every window when the monitors change
        // (`meta_window_update_for_monitors_changed`).
        let after = self.state.output_slices();
        if after != before || self.state.primary_output_name() != primary_before {
            eprintln!("tuna-compositor: outputs changed from {before:?} to {after:?}");
            self.manager
                .relocate_for_monitors_changed(&self.state, &before);
            self.manager.reapply_derived_layouts(&mut self.state);
        }
        // Anchored layer surfaces (the panel) follow a new mode now,
        // not on their next commit.
        crate::layer::arrange_after_commit(&self.state);
        self.refresh_colord_monitors();
    }

    /// Destroy the withdrawn wl_output globals of removed outputs once
    /// clients have long seen the removal: 10 seconds, as niri does
    /// (`Niri::remove_output`, GPL-3.0-or-later). A client binding one
    /// meanwhile gets an inert wl_output instead of a protocol error.
    #[cfg(feature = "drm")]
    fn destroy_retired_output_globals_later(&mut self) {
        let retired = self.state.take_retired_output_globals();
        if retired.is_empty() {
            return;
        }
        if let Err(error) = self.arm_timer(Duration::from_secs(10), move |rt| {
            for global in &retired {
                rt.state.dh.remove_global::<State>(global.clone());
            }
        }) {
            eprintln!("tuna-compositor: output global removal timer: {error}");
        }
    }

    /// The display configuration for the proof state file: the serial,
    /// whether a change awaits confirmation, and each connector's mode
    /// with the CRTC mode the kernel reports on hardware.
    pub(super) fn display_config_diagnostics(&self) -> serde_json::Value {
        let state = self.display_share.snapshot();
        #[cfg(feature = "drm")]
        let crtc_modes = match &self.backend {
            Backend::Drm(drm) => drm.crtc_modes(),
            Backend::Winit(_) => Vec::new(),
        };
        #[cfg(not(feature = "drm"))]
        let crtc_modes: Vec<(String, Option<String>)> = Vec::new();
        let monitors: Vec<serde_json::Value> = state
            .monitors
            .iter()
            .map(|m| {
                let logical = state.logical_of(&m.spec.connector);
                serde_json::json!({
                    "connector": m.spec.connector,
                    "mode": m.current.map(|index| m.modes[index].id()),
                    "modes": m.modes.len(),
                    "crtc_mode": crtc_modes
                        .iter()
                        .find(|(name, _)| *name == m.spec.connector)
                        .and_then(|(_, mode)| mode.clone()),
                    "scale": logical.map(|l| l.scale),
                    "transform": logical.map(|l| l.transform),
                    "builtin": m.builtin,
                    "for_lease": m.for_lease,
                    "position": logical.map(|l| [l.x, l.y]),
                    "mirrors": logical
                        .filter(|l| l.monitors.first() != Some(&m.spec.connector))
                        .and_then(|l| l.monitors.first().cloned()),
                })
            })
            .collect();
        serde_json::json!({
            "serial": state.serial,
            "awaiting_confirmation": self.display_configs.awaiting_confirmation(),
            "monitors": monitors,
        })
    }
}
