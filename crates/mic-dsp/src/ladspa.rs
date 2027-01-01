//! The LADSPA 1.1 interface, which PipeWire's filter-chain loads plugins through: `ladspa.h`, as
//! much as it takes. Written as in `crates/speaker-dsp/src/ladspa.rs`.

use std::cell::Cell;
use std::ffi::{c_int, c_ulong};
use std::ptr::null_mut;

use crate::blocks::Blocks;

const RATE: c_ulong = 48000;
/// The ports, in the order the host knows them by.
const IN: usize = 0;
const OUT: usize = 1;
const LATENCY: usize = 2;
const PORTS: usize = 3;
const INPUT: c_int = 1;
const OUTPUT: c_int = 2;
const CONTROL: c_int = 4;
const AUDIO: c_int = 8;

/// A C string with room to spare, so that all of them are one type.
type Text = [u8; 40];

const fn text(s: &str) -> Text {
    let mut text = [0; 40];
    let mut i = 0;
    // The last byte stays zero: a longer name doesn't compile.
    while i < s.len() {
        assert!(i < 39);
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

static KINDS: [c_int; PORTS] = [INPUT | AUDIO, OUTPUT | AUDIO, OUTPUT | CONTROL];
// Hosts know the last one by its name, and tell apps how late the sound is.
static NAMES: [&Text; PORTS] = [&text("Input"), &text("Output"), &text("latency")];
const FREE: RangeHint = RangeHint {
    descriptor: 0,
    lower: 0.0,
    upper: 0.0,
};
static HINTS: [RangeHint; PORTS] = [FREE; PORTS];

static DESCRIPTOR: Descriptor = Descriptor {
    // Below 1000: not registered. Hosts that matter go by the label.
    unique_id: 617,
    label: &text("tuna_noise_suppressor"),
    properties: 0,
    name: &text("Tuna microphone noise suppression"),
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
    filter: Blocks,
    ports: [*mut f32; PORTS],
}

/// What a LADSPA host looks up.
#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> Option<&'static Descriptor> {
    (index == 0).then_some(&DESCRIPTOR)
}

extern "C" fn instantiate(_: Option<&Descriptor>, rate: c_ulong) -> Option<Box<Instance>> {
    if rate != RATE {
        eprintln!("tuna-mic-dsp: needs {RATE} Hz, not {rate}");
        return None;
    }
    Some(Box::new(Instance {
        filter: crate::filter(),
        ports: [null_mut(); PORTS],
    }))
}

extern "C" fn connect_port(instance: Option<&mut Instance>, port: c_ulong, data: *mut f32) {
    if let Some(slot) = instance.and_then(|i| i.ports.get_mut(port as usize)) {
        *slot = data;
    }
}

extern "C" fn activate(instance: Option<&mut Instance>) {
    if let Some(instance) = instance {
        instance.filter.reset();
    }
}

/// # Safety
/// Each port is null or connected: audio ports to `count` samples, the other to one. The output may
/// be the same memory as the input.
unsafe extern "C" fn run(instance: Option<&mut Instance>, count: c_ulong) {
    let Some(Instance { filter, ports }) = instance else {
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
    if let Some(latency) = memory(LATENCY, 1).first() {
        latency.set(filter.delay() as f32);
    }
    let count = count as usize;
    for (input, output) in memory(IN, count).iter().zip(memory(OUT, count)) {
        output.set(filter.step(input.get()));
    }
}

extern "C" fn cleanup(instance: Option<Box<Instance>>) {
    drop(instance);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_gets_sound_back_in_place() {
        // No weights beside the test program: RNNoise.
        assert!(ladspa_descriptor(1).is_none());
        let d = ladspa_descriptor(0).unwrap();
        assert!((d.instantiate)(Some(d), 44100).is_none());
        let mut plugin = (d.instantiate)(Some(d), 48000);
        assert!(plugin.is_some());
        let mut latency = 0.0;
        let mut heard = 0.0_f32;
        (d.connect_port)(plugin.as_deref_mut(), 2, &mut latency);
        // Not there: ignored.
        (d.connect_port)(plugin.as_deref_mut(), 99, null_mut());
        d.activate.unwrap()(plugin.as_deref_mut());
        for block in 0..50 {
            let mut sound: Vec<f32> = (0..1024)
                .map(|i| ((block * 1024 + i) as f32 * 0.03).sin() * 0.3)
                .collect();
            let samples = sound.as_mut_ptr();
            (d.connect_port)(plugin.as_deref_mut(), 0, samples);
            (d.connect_port)(plugin.as_deref_mut(), 1, samples);
            unsafe { (d.run)(plugin.as_deref_mut(), 1024) };
            assert!(sound.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            heard = sound.iter().fold(heard, |m, s| m.max(s.abs()));
        }
        (d.cleanup)(plugin);
        assert!(latency >= 480.0);
        assert!(heard > 0.0);
    }
}
