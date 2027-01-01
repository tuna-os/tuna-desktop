//! Noise suppression for microphones: a LADSPA plugin with one mono filter,
//! `tuna_noise_suppressor`, which Runa has PipeWire's filter-chain load for
//! each microphone the user chose (`runa/src/mic_tuning.rs`).
//!
//! DPDFNet2 does the work where the CPU has AVX2 and its weights are
//! installed, RNNoise everywhere else.

pub mod blocks;
#[cfg(dpdfnet)]
pub mod dpdfnet;
mod ladspa;
pub mod rnnoise;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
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

/// Where the weights are: beside the file this code was loaded from.
fn weights() -> Option<PathBuf> {
    let maps = std::fs::read("/proc/self/maps").ok()?;
    Some(loaded_from(&maps, weights as fn() -> _ as usize)?.with_file_name(WEIGHTS))
}

/// The file mapped at an address, going by lines such as
/// `7f0c8a000000-7f0c8a021000 r-xp 00000000 fe:00 1234    /usr/lib/a library.so`.
fn loaded_from(maps: &[u8], address: usize) -> Option<&Path> {
    maps.split(|b| *b == b'\n').find_map(|line| {
        let path = &line[line.iter().position(|b| *b == b'/')?..];
        let range = std::str::from_utf8(line.split(|b| *b == b' ').next()?).ok()?;
        let (start, end) = range.split_once('-')?;
        let [start, end] = [start, end].map(|n| usize::from_str_radix(n, 16));
        (start.ok()?..end.ok()?)
            .contains(&address)
            .then(|| Path::new(OsStr::from_bytes(path)))
    })
}

/// The filter for one microphone.
fn filter() -> Blocks {
    Blocks::new(best(weights().as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weights_are_beside_the_program_that_has_this_code() {
        let program = std::env::current_exe().unwrap();
        assert_eq!(weights(), Some(program.with_file_name(WEIGHTS)));
    }

    #[test]
    fn an_address_belongs_to_one_file() {
        let maps = b"10-20 r-xp 0 fe:00 1    /lib/one.so\n20-30 rw-p 0 00:00 0 \n\
            30-40 r-xp 0 fe:00 2    /my lib/two.so\n";
        let found = |at| loaded_from(maps, at).map(|p| p.to_str().unwrap());
        assert_eq!(found(0x1f), Some("/lib/one.so"));
        assert_eq!(found(0x25), None);
        assert_eq!(found(0x30), Some("/my lib/two.so"));
    }
}
