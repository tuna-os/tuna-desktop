//! Noise suppression for microphones: a LADSPA plugin with one mono filter,
//! `tuna_noise_suppressor`, which Runa has PipeWire's filter-chain load for
//! each microphone the user chose (`crates/shell-common/src/mic_tuning.rs`).
//!
//! DPDFNet2 does the work where the CPU has AVX2 and its weights are
//! installed, RNNoise everywhere else.

pub mod blocks;
#[cfg(dpdfnet)]
pub mod dpdfnet;
mod ladspa;
pub mod rnnoise;

use std::path::{Path, PathBuf};

use blocks::{Blocks, Suppressor};

/// The weights' file, beside the plugin.
pub const WEIGHTS: &str = "dpdfnet2_48khz_hr.f32";

/// The best suppressor this computer can run.
pub fn best(weights: Option<&Path>) -> Box<dyn Suppressor> {
    dpdfnet(weights).unwrap_or_else(|why| {
        eprintln!("tuna-mic-dsp: using RNNoise: {why}");
        Box::new(rnnoise::RnNoise::default())
    })
}

#[cfg(dpdfnet)]
fn dpdfnet(weights: Option<&Path>) -> Result<Box<dyn Suppressor>, String> {
    let weights = weights.ok_or("no model file")?;
    Ok(Box::new(dpdfnet::DpdfNet::load(weights)?))
}

#[cfg(not(dpdfnet))]
fn dpdfnet(_: Option<&Path>) -> Result<Box<dyn Suppressor>, String> {
    Err("DPDFNet needs an x86-64 CPU".into())
}

/// Where the weights are, going by where this library was loaded from.
fn weights() -> Option<PathBuf> {
    // SAFETY: `info` is only read when dladdr says it filled it in, and the
    // name it points to lasts as long as the library is loaded.
    let file = unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        let here = weights as fn() -> Option<PathBuf> as *const libc::c_void;
        if libc::dladdr(here, &mut info) == 0 || info.dli_fname.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr(info.dli_fname)
    };
    use std::os::unix::ffi::OsStrExt;
    let file = Path::new(std::ffi::OsStr::from_bytes(file.to_bytes()));
    Some(file.with_file_name(WEIGHTS))
}

/// The filter for one microphone.
fn filter() -> Blocks {
    Blocks::new(best(weights().as_deref()))
}
