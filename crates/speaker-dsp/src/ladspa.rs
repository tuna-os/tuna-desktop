//! The LADSPA 1.1 interface, which PipeWire's filter-chain loads plugins
//! through. Written out here, as the whole of it is two structs.

use std::cell::Cell;
use std::ffi::{c_int, c_ulong};
use std::ptr::null_mut;

use crate::{Settings, Speaker};

/// What a filter-chain's configuration calls the plugin.
pub const LABEL: &str = "tuna_speaker";

/// The ports, in the order the host knows them by.
const IN: [usize; 2] = [0, 1];
const OUT: [usize; 2] = [2, 3];
const BOOST: usize = 4;
const CEILING: usize = 5;
const LOW_CUT: usize = 6;
const LATENCY: usize = 7;
const PORTS: usize = 8;

const INPUT: c_int = 1;
const OUTPUT: c_int = 2;
const CONTROL: c_int = 4;
const AUDIO: c_int = 8;
/// A port's range has a lower and an upper end.
const BOUNDED: c_int = 1 | 2;
/// A host that sets nothing starts at the upper end, or in the middle.
const STARTS_HIGH: c_int = 0x100;
const STARTS_MIDDLE: c_int = 0xC0;
/// The plugin never waits or allocates in `run`.
const HARD_RT_CAPABLE: c_int = 4;

/// A C string with room to spare, so that all of them are one type.
type Text = [u8; 24];

const fn text(s: &str) -> Text {
    let mut text = [0; 24];
    let mut i = 0;
    // The last byte stays zero: a longer name doesn't compile.
    while i < s.len() {
        assert!(i < 23);
        text[i] = s.as_bytes()[i];
        i += 1;
    }
    text
}

#[repr(C)]
struct RangeHint {
    descriptor: c_int,
    lower: f32,
    upper: f32,
}

/// What C knows as pointers are references and boxes here. They have the same
/// layout, and null is `None`.
#[repr(C)]
pub struct Descriptor {
    unique_id: c_ulong,
    label: &'static Text,
    properties: c_int,
    name: &'static Text,
    maker: &'static Text,
    copyright: &'static Text,
    port_count: c_ulong,
    port_descriptors: &'static [c_int; PORTS],
    port_names: &'static [&'static Text; PORTS],
    port_range_hints: &'static [RangeHint; PORTS],
    implementation_data: Option<&'static c_int>,
    instantiate: extern "C" fn(Option<&Descriptor>, c_ulong) -> Option<Box<Instance>>,
    connect_port: extern "C" fn(Option<&mut Instance>, c_ulong, *mut f32),
    activate: Option<extern "C" fn(Option<&mut Instance>)>,
    run: unsafe extern "C" fn(Option<&mut Instance>, c_ulong),
    run_adding: Option<unsafe extern "C" fn(Option<&mut Instance>, c_ulong)>,
    set_run_adding_gain: Option<extern "C" fn(Option<&mut Instance>, f32)>,
    deactivate: Option<extern "C" fn(Option<&mut Instance>)>,
    cleanup: extern "C" fn(Option<Box<Instance>>),
}

static NAMES: [&Text; PORTS] = [
    &text("In L"),
    &text("In R"),
    &text("Out L"),
    &text("Out R"),
    &text("Boost (dB)"),
    &text("Ceiling"),
    &text("Low cut (Hz)"),
    &text("latency"),
];

static KINDS: [c_int; PORTS] = [
    INPUT | AUDIO,
    INPUT | AUDIO,
    OUTPUT | AUDIO,
    OUTPUT | AUDIO,
    INPUT | CONTROL,
    INPUT | CONTROL,
    INPUT | CONTROL,
    OUTPUT | CONTROL,
];

const fn any() -> RangeHint {
    RangeHint {
        descriptor: 0,
        lower: 0.0,
        upper: 0.0,
    }
}

static HINTS: [RangeHint; PORTS] = [
    any(),
    any(),
    any(),
    any(),
    RangeHint {
        descriptor: BOUNDED | STARTS_MIDDLE,
        lower: 0.0,
        upper: Settings::MOST_BOOST_DB,
    },
    RangeHint {
        descriptor: BOUNDED | STARTS_HIGH,
        lower: Settings::LOWEST_CEILING,
        upper: 1.0,
    },
    RangeHint {
        descriptor: BOUNDED | STARTS_MIDDLE,
        lower: 20.0,
        upper: 400.0,
    },
    any(),
];

static DESCRIPTOR: Descriptor = Descriptor {
    // Below 1000: not registered. Hosts that matter go by the label.
    unique_id: 717,
    label: &text(LABEL),
    properties: HARD_RT_CAPABLE,
    name: &text("Tuna speaker compressor"),
    maker: &text("Tuna Desktop"),
    copyright: &text("GPL-3.0-or-later"),
    port_count: PORTS as c_ulong,
    port_descriptors: &KINDS,
    port_names: &NAMES,
    port_range_hints: &HINTS,
    implementation_data: None,
    instantiate,
    connect_port,
    activate: Some(activate),
    run,
    run_adding: None,
    set_run_adding_gain: None,
    deactivate: None,
    cleanup,
};

/// One running copy of the plugin: what the host holds a handle to.
struct Instance {
    rate: f32,
    speaker: Speaker,
    ports: [*mut f32; PORTS],
}

/// The entry point of every LADSPA library: its plugins by number.
#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> Option<&'static Descriptor> {
    (index == 0).then_some(&DESCRIPTOR)
}

extern "C" fn instantiate(_: Option<&Descriptor>, rate: c_ulong) -> Option<Box<Instance>> {
    // Outside of these the filters make no sense.
    if !(8_000..=768_000).contains(&rate) {
        return None;
    }
    let rate = rate as f32;
    Some(Box::new(Instance {
        rate,
        speaker: Speaker::new(rate),
        ports: [null_mut(); PORTS],
    }))
}

extern "C" fn connect_port(instance: Option<&mut Instance>, port: c_ulong, data: *mut f32) {
    if let Some(slot) = instance.and_then(|i| i.ports.get_mut(port as usize)) {
        *slot = data;
    }
}

extern "C" fn activate(instance: Option<&mut Instance>) {
    // LADSPA: nothing is left of what was played before.
    if let Some(instance) = instance {
        instance.speaker = Speaker::new(instance.rate);
    }
}

/// # Safety
/// Each port is null or connected: audio ports to `count` samples, others to
/// one. An output may be the same memory as an input.
unsafe extern "C" fn run(instance: Option<&mut Instance>, count: c_ulong) {
    let Some(Instance { speaker, ports, .. }) = instance else {
        return;
    };
    // Nothing for a port that the host left out. Cells, as ports may share memory.
    let memory = |port: usize, len: usize| -> &[Cell<f32>] {
        match ports[port].cast::<Cell<f32>>() {
            p if p.is_null() => &[],
            // SAFETY: the host's promise above. `Cell<f32>` is laid out as `f32`.
            p => unsafe { std::slice::from_raw_parts(p, len) },
        }
    };
    // No number if it isn't there, which `set` replaces.
    let control = |port| memory(port, 1).first().map_or(f32::NAN, Cell::get);
    speaker.set(Settings {
        boost_db: control(BOOST),
        ceiling: control(CEILING),
        low_cut_hz: control(LOW_CUT),
    });
    if let Some(latency) = memory(LATENCY, 1).first() {
        latency.set(speaker.latency() as f32);
    }
    let count = count as usize;
    let input = IN.map(|port| memory(port, count));
    let output = OUT.map(|port| memory(port, count));
    for i in 0..count {
        let sample = input.map(|side| side.get(i).map_or(0.0, Cell::get));
        for (side, sample) in output.into_iter().zip(speaker.process(sample)) {
            if let Some(slot) = side.get(i) {
                slot.set(sample);
            }
        }
    }
}

extern "C" fn cleanup(instance: Option<Box<Instance>>) {
    drop(instance);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn a_host_finds_one_plugin_and_runs_it_in_place() {
        assert!(ladspa_descriptor(1).is_none());
        let d = ladspa_descriptor(0).unwrap();
        let label = CStr::from_bytes_until_nul(d.label).unwrap();
        assert_eq!(label.to_str(), Ok(LABEL));
        assert!((d.instantiate)(Some(d), 1).is_none());
        let mut plugin = (d.instantiate)(Some(d), 48_000);
        let mut sound: [Vec<f32>; 2] =
            [1.0, 0.5].map(|a| (0..4800).map(|i| a * (i as f32 * 0.13).sin()).collect());
        let (mut boost, mut ceiling, mut latency) = (9.0, 0.25, 0.0);
        let mut connect = |port, data| (d.connect_port)(plugin.as_deref_mut(), port, data);
        for (side, samples) in sound.iter_mut().enumerate() {
            let samples = samples.as_mut_ptr();
            connect(IN[side] as c_ulong, samples);
            connect(OUT[side] as c_ulong, samples);
        }
        connect(BOOST as c_ulong, &mut boost);
        connect(CEILING as c_ulong, &mut ceiling);
        connect(LATENCY as c_ulong, &mut latency);
        // Not there: ignored.
        connect(99, null_mut());
        d.activate.unwrap()(plugin.as_deref_mut());
        unsafe { (d.run)(plugin.as_deref_mut(), 4800) };
        (d.cleanup)(plugin);
        assert_eq!(latency, 144.0);
        let peak = |s: &[f32]| s.iter().fold(0f32, |p, s| p.max(s.abs()));
        let peaks = [peak(&sound[0]), peak(&sound[1])];
        assert!(peaks[0] <= 0.25 && peaks[0] > 0.2, "{peaks:?}");
        // The quieter side stays as much quieter.
        assert!((peaks[1] / peaks[0] - 0.5).abs() < 0.02, "{peaks:?}");
    }
}
