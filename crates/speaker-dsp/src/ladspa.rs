//! The LADSPA 1.1 interface, which PipeWire's filter-chain loads plugins
//! through. Written out here, as the whole of it is two structs.

use std::ffi::{c_char, c_int, c_ulong, c_void};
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

type Handle = *mut c_void;

#[repr(C)]
struct RangeHint {
    descriptor: c_int,
    lower: f32,
    upper: f32,
}

#[repr(C)]
pub struct Descriptor {
    unique_id: c_ulong,
    label: *const c_char,
    properties: c_int,
    name: *const c_char,
    maker: *const c_char,
    copyright: *const c_char,
    port_count: c_ulong,
    port_descriptors: *const c_int,
    port_names: *const *const c_char,
    port_range_hints: *const RangeHint,
    implementation_data: *mut c_void,
    instantiate: Option<unsafe extern "C" fn(*const Descriptor, c_ulong) -> Handle>,
    connect_port: Option<unsafe extern "C" fn(Handle, c_ulong, *mut f32)>,
    activate: Option<unsafe extern "C" fn(Handle)>,
    run: Option<unsafe extern "C" fn(Handle, c_ulong)>,
    run_adding: Option<unsafe extern "C" fn(Handle, c_ulong)>,
    set_run_adding_gain: Option<unsafe extern "C" fn(Handle, f32)>,
    deactivate: Option<unsafe extern "C" fn(Handle)>,
    cleanup: Option<unsafe extern "C" fn(Handle)>,
}

// SAFETY: it only points to constants, which nobody writes to.
unsafe impl Sync for Descriptor {}

struct Names([*const c_char; PORTS]);
// SAFETY: as above.
unsafe impl Sync for Names {}

static NAMES: Names = Names([
    c"In L".as_ptr(),
    c"In R".as_ptr(),
    c"Out L".as_ptr(),
    c"Out R".as_ptr(),
    c"Boost (dB)".as_ptr(),
    c"Ceiling".as_ptr(),
    c"Low cut (Hz)".as_ptr(),
    c"latency".as_ptr(),
]);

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
    label: c"tuna_speaker".as_ptr(),
    properties: HARD_RT_CAPABLE,
    name: c"Tuna speaker compressor".as_ptr(),
    maker: c"Tuna Desktop".as_ptr(),
    copyright: c"GPL-3.0-or-later".as_ptr(),
    port_count: PORTS as c_ulong,
    port_descriptors: KINDS.as_ptr(),
    port_names: NAMES.0.as_ptr(),
    port_range_hints: HINTS.as_ptr(),
    implementation_data: null_mut(),
    instantiate: Some(instantiate),
    connect_port: Some(connect_port),
    activate: Some(activate),
    run: Some(run),
    run_adding: None,
    set_run_adding_gain: None,
    deactivate: None,
    cleanup: Some(cleanup),
};

struct Instance {
    rate: f32,
    speaker: Speaker,
    ports: [*mut f32; PORTS],
}

/// The entry point of every LADSPA library: its plugins by number.
#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const Descriptor {
    match index {
        0 => &DESCRIPTOR,
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn instantiate(_: *const Descriptor, rate: c_ulong) -> Handle {
    // Outside of these the filters make no sense.
    if !(8_000..=768_000).contains(&rate) {
        return null_mut();
    }
    let rate = rate as f32;
    Box::into_raw(Box::new(Instance {
        rate,
        speaker: Speaker::new(rate),
        ports: [null_mut(); PORTS],
    }))
    .cast()
}

/// # Safety
/// `handle` is from [`instantiate`], and `data` is valid whenever `run` is called.
unsafe extern "C" fn connect_port(handle: Handle, port: c_ulong, data: *mut f32) {
    let instance = unsafe { &mut *handle.cast::<Instance>() };
    if let Some(slot) = instance.ports.get_mut(port as usize) {
        *slot = data;
    }
}

/// # Safety
/// `handle` is from [`instantiate`].
unsafe extern "C" fn activate(handle: Handle) {
    let instance = unsafe { &mut *handle.cast::<Instance>() };
    // LADSPA: nothing is left of what was played before.
    instance.speaker = Speaker::new(instance.rate);
}

/// # Safety
/// `handle` is from [`instantiate`]. Each port is null or connected: audio ports to `count`
/// samples, others to one. An output may be the same memory as an input.
unsafe extern "C" fn run(handle: Handle, count: c_ulong) {
    let Instance { speaker, ports, .. } = unsafe { &mut *handle.cast::<Instance>() };
    // A port the host left out reads as no number, which `set` replaces.
    let control = |port: usize| match ports[port] {
        p if p.is_null() => f32::NAN,
        p => unsafe { *p },
    };
    speaker.set(Settings {
        boost_db: control(BOOST),
        ceiling: control(CEILING),
        low_cut_hz: control(LOW_CUT),
    });
    if !ports[LATENCY].is_null() {
        unsafe { *ports[LATENCY] = speaker.latency() as f32 };
    }
    for i in 0..count as usize {
        let sample = IN.map(|port| match ports[port] {
            p if p.is_null() => 0.0,
            p => unsafe { *p.add(i) },
        });
        for (port, sample) in OUT.into_iter().zip(speaker.process(sample)) {
            if !ports[port].is_null() {
                unsafe { *ports[port].add(i) = sample };
            }
        }
    }
}

/// # Safety
/// `handle` is from [`instantiate`], and is not used again.
unsafe extern "C" fn cleanup(handle: Handle) {
    drop(unsafe { Box::from_raw(handle.cast::<Instance>()) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn a_host_finds_one_plugin_and_runs_it_in_place() {
        assert!(ladspa_descriptor(1).is_null());
        let d = unsafe { &*ladspa_descriptor(0) };
        assert_eq!(unsafe { CStr::from_ptr(d.label) }.to_str(), Ok(LABEL));
        assert!(unsafe { d.instantiate.unwrap()(d, 1) }.is_null());
        let handle = unsafe { d.instantiate.unwrap()(d, 48_000) };
        let mut sound: [Vec<f32>; 2] =
            [1.0, 0.5].map(|a| (0..4800).map(|i| a * (i as f32 * 0.13).sin()).collect());
        let (mut boost, mut ceiling, mut latency) = (9.0, 0.25, 0.0);
        unsafe {
            let connect = d.connect_port.unwrap();
            for (side, samples) in sound.iter_mut().enumerate() {
                connect(handle, IN[side] as c_ulong, samples.as_mut_ptr());
                connect(handle, OUT[side] as c_ulong, samples.as_mut_ptr());
            }
            connect(handle, BOOST as c_ulong, &mut boost);
            connect(handle, CEILING as c_ulong, &mut ceiling);
            connect(handle, LATENCY as c_ulong, &mut latency);
            // Not there: ignored.
            connect(handle, 99, null_mut());
            d.activate.unwrap()(handle);
            d.run.unwrap()(handle, 4800);
            d.cleanup.unwrap()(handle);
        }
        assert_eq!(latency, 144.0);
        let peak = |s: &[f32]| s.iter().fold(0f32, |p, s| p.max(s.abs()));
        let peaks = [peak(&sound[0]), peak(&sound[1])];
        assert!(peaks[0] <= 0.25 && peaks[0] > 0.2, "{peaks:?}");
        // The quieter side stays as much quieter.
        assert!((peaks[1] / peaks[0] - 0.5).abs() < 0.02, "{peaks:?}");
    }
}
