//! The LADSPA 1.1 face of the filter: `ladspa.h`, as much as it takes.

use std::ffi::{c_char, c_int, c_ulong, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null, null_mut};

use crate::blocks::Blocks;

const RATE: c_ulong = 48000;
const PORTS: usize = 3;
const INPUT: c_int = 1;
const OUTPUT: c_int = 2;
const CONTROL: c_int = 4;
const AUDIO: c_int = 8;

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
    instantiate: unsafe extern "C" fn(*const Descriptor, c_ulong) -> *mut c_void,
    connect_port: unsafe extern "C" fn(*mut c_void, c_ulong, *mut f32),
    activate: unsafe extern "C" fn(*mut c_void),
    run: unsafe extern "C" fn(*mut c_void, c_ulong),
    run_adding: *const c_void,
    set_run_adding_gain: *const c_void,
    deactivate: *const c_void,
    cleanup: unsafe extern "C" fn(*mut c_void),
}

struct Names([*const c_char; PORTS]);
// SAFETY: both only point to constants.
unsafe impl Sync for Names {}
unsafe impl Sync for Descriptor {}

static KINDS: [c_int; PORTS] = [INPUT | AUDIO, OUTPUT | AUDIO, OUTPUT | CONTROL];
// Hosts know the last one by its name, and tell apps how late the sound is.
static NAMES: Names = Names([c"Input".as_ptr(), c"Output".as_ptr(), c"latency".as_ptr()]);
const FREE: RangeHint = RangeHint {
    descriptor: 0,
    lower: 0.0,
    upper: 0.0,
};
static HINTS: [RangeHint; PORTS] = [FREE; PORTS];

static DESCRIPTOR: Descriptor = Descriptor {
    // Of the range ladspa.h leaves for plugins nobody else needs to find.
    unique_id: 617,
    label: c"tuna_noise_suppressor".as_ptr(),
    properties: 0,
    name: c"Tuna microphone noise suppression".as_ptr(),
    maker: c"Tuna Desktop".as_ptr(),
    copyright: c"GPL-3.0-or-later".as_ptr(),
    port_count: PORTS as c_ulong,
    port_descriptors: KINDS.as_ptr(),
    port_names: NAMES.0.as_ptr(),
    port_range_hints: HINTS.as_ptr(),
    implementation_data: null_mut(),
    instantiate,
    connect_port,
    activate,
    run,
    run_adding: null(),
    set_run_adding_gain: null(),
    deactivate: null(),
    cleanup,
};

struct Instance {
    filter: Blocks,
    ports: [*mut f32; PORTS],
}

unsafe extern "C" fn instantiate(_: *const Descriptor, rate: c_ulong) -> *mut c_void {
    if rate != RATE {
        eprintln!("tuna-mic-dsp: needs {RATE} Hz, not {rate}");
        return null_mut();
    }
    let new = catch_unwind(|| {
        Box::new(Instance {
            filter: crate::filter(),
            ports: [null_mut(); PORTS],
        })
    });
    new.map_or(null_mut(), |i| Box::into_raw(i).cast())
}

unsafe extern "C" fn connect_port(instance: *mut c_void, port: c_ulong, data: *mut f32) {
    // SAFETY: the host passes what `instantiate` returned.
    let instance = unsafe { &mut *instance.cast::<Instance>() };
    if let Some(slot) = instance.ports.get_mut(port as usize) {
        *slot = data;
    }
}

unsafe extern "C" fn activate(instance: *mut c_void) {
    // SAFETY: as in `connect_port`.
    let instance = unsafe { &mut *instance.cast::<Instance>() };
    let _ = catch_unwind(AssertUnwindSafe(|| instance.filter.reset()));
}

unsafe extern "C" fn run(instance: *mut c_void, count: c_ulong) {
    // SAFETY: as in `connect_port`.
    let instance = unsafe { &mut *instance.cast::<Instance>() };
    let [input, output, latency] = instance.ports;
    if !latency.is_null() {
        // SAFETY: a control port is one value.
        unsafe { *latency = instance.filter.delay() as f32 };
    }
    if input.is_null() || output.is_null() {
        return;
    }
    let filter = &mut instance.filter;
    let _ = catch_unwind(AssertUnwindSafe(|| {
        for i in 0..count as usize {
            // SAFETY: both hold `count` samples. They may be the same memory,
            // so each is read before it is written, and no slices are made.
            unsafe { *output.add(i) = filter.step(*input.add(i)) };
        }
    }));
}

unsafe extern "C" fn cleanup(instance: *mut c_void) {
    // SAFETY: the host gives back what `instantiate` made, once.
    drop(unsafe { Box::from_raw(instance.cast::<Instance>()) });
}

/// What a LADSPA host looks up.
#[no_mangle]
pub extern "C" fn ladspa_descriptor(index: c_ulong) -> *const Descriptor {
    if index == 0 {
        &DESCRIPTOR
    } else {
        null()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_gets_sound_back_in_place() {
        // No weights beside the test program: RNNoise.
        let d = unsafe { &*ladspa_descriptor(0) };
        assert!(ladspa_descriptor(1).is_null());
        assert!(unsafe { (d.instantiate)(d, 44100) }.is_null());
        let instance = unsafe { (d.instantiate)(d, 48000) };
        assert!(!instance.is_null());
        let mut latency = 0.0;
        let mut heard = 0.0_f32;
        unsafe { (d.connect_port)(instance, 2, &mut latency) };
        unsafe { (d.activate)(instance) };
        for block in 0..50 {
            let mut sound: Vec<f32> = (0..1024)
                .map(|i| ((block * 1024 + i) as f32 * 0.03).sin() * 0.3)
                .collect();
            unsafe {
                (d.connect_port)(instance, 0, sound.as_mut_ptr());
                (d.connect_port)(instance, 1, sound.as_mut_ptr());
                (d.run)(instance, 1024);
            }
            assert!(sound.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
            heard = sound.iter().fold(heard, |m, s| m.max(s.abs()));
        }
        assert!(latency >= 480.0);
        assert!(heard > 0.0);
        unsafe { (d.cleanup)(instance) };
    }
}
