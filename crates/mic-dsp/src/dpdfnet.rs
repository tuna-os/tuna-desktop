//! DPDFNet2, 48 kHz (Ceva, Apache-2.0): a small neural network that says, for
//! every 10 ms, what of the sound's spectrum is speech.

use std::ffi::{c_char, c_int};
use std::path::Path;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::blocks::{Suppressor, BLOCK};

const FRAME: usize = 2 * BLOCK;
/// Real and imaginary parts of each frequency.
const SPECTRUM: usize = 2 * (BLOCK + 1);
/// What its API.md calls the algorithmic delay: 50 ms.
const DELAY: usize = 2400;
/// How many numbers the model is, and what it remembers of the sound before.
const WEIGHTS: usize = 2_582_444;
const STATE: usize = 56_436;

/// `dpdfnet_model_info` in `dpdfnet.h`.
#[repr(C)]
struct Info {
    abi_version: u32,
    name: &'static c_char,
    weights_sha256: &'static c_char,
    sample_rate: u32,
    hop_samples: u32,
    spectrum_floats: usize,
    state_floats: usize,
    weight_floats: usize,
}

/// The runtime's own memory for a model, which only it looks into.
#[repr(C)]
struct Model {
    _private: [u8; 0],
}

/// `dpdfnet_backend` in `backend.h`. The types say what the C code expects of each pointer: how much
/// is behind it, and that nothing else uses it meanwhile. A model from `create` is the caller's until
/// it is given to `destroy`.
#[repr(C)]
struct Backend {
    info: Info,
    cpu_supported: extern "C" fn() -> c_int,
    create: extern "C" fn(&[f32; WEIGHTS], usize) -> Option<&'static mut Model>,
    init_state: extern "C" fn(&mut [f32; STATE]) -> c_int,
    process: extern "C" fn(
        &mut Model,
        &[f32; SPECTRUM],
        &[f32; STATE],
        &mut [f32; SPECTRUM],
        &mut [f32; STATE],
    ) -> c_int,
    owned_bytes: extern "C" fn(&Model) -> usize,
    destroy: extern "C" fn(&'static mut Model),
}

// SAFETY: it returns a constant, laid out as above.
unsafe extern "C" {
    safe fn dpdfnet_backend2() -> &'static Backend;
}

pub struct DpdfNet {
    backend: &'static Backend,
    /// There until it is dropped.
    model: Option<&'static mut Model>,
    state: Box<[f32; STATE]>,
    next_state: Box<[f32; STATE]>,
    window: [f32; FRAME],
    before: [f32; BLOCK],
    overlap: [f32; BLOCK],
    frame: Vec<f32>,
    bins: Vec<Complex<f32>>,
    spectrum: [f32; SPECTRUM],
    cleaned: [f32; SPECTRUM],
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    forward_scratch: Vec<Complex<f32>>,
    inverse_scratch: Vec<Complex<f32>>,
}

impl DpdfNet {
    /// `weights` is the file `scripts/tuna-mic-model` installs.
    pub fn load(weights: &Path) -> Result<Self, String> {
        let backend = dpdfnet_backend2();
        if (backend.cpu_supported)() == 0 {
            return Err("this CPU has no AVX2 and FMA".into());
        }
        let info = &backend.info;
        let right = info.abi_version == 1
            && info.sample_rate == 48000
            && info.hop_samples as usize == BLOCK
            && info.spectrum_floats == SPECTRUM
            && info.state_floats == STATE
            && info.weight_floats == WEIGHTS;
        if !right {
            return Err("the runtime is not the one this was written for".into());
        }
        let name = weights.display();
        let bytes = std::fs::read(weights).map_err(|e| format!("{name}: {e}"))?;
        let (floats, rest) = bytes.as_chunks();
        let floats: Vec<f32> = floats.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let floats = Box::<[f32; WEIGHTS]>::try_from(floats).ok();
        let Some(floats) = floats.filter(|_| rest.is_empty()) else {
            return Err(format!("{name} is not DPDFNet2's weights"));
        };
        // It copies them.
        let Some(model) = (backend.create)(&floats, WEIGHTS) else {
            return Err(format!("{name}: the runtime refused the weights"));
        };
        let silence = || Box::try_from(vec![0.0; STATE]).expect("as long");
        let mut planner = RealFftPlanner::new();
        let (forward, inverse) = (
            planner.plan_fft_forward(FRAME),
            planner.plan_fft_inverse(FRAME),
        );
        let window = std::array::from_fn(|n| {
            use std::f64::consts::{FRAC_PI_2, PI};
            let s = (PI * (n as f64 + 0.5) / FRAME as f64).sin();
            (FRAC_PI_2 * s * s).sin() as f32
        });
        let mut new = Self {
            backend,
            model: Some(model),
            state: silence(),
            next_state: silence(),
            window,
            before: [0.0; BLOCK],
            overlap: [0.0; BLOCK],
            frame: forward.make_input_vec(),
            bins: forward.make_output_vec(),
            spectrum: [0.0; SPECTRUM],
            cleaned: [0.0; SPECTRUM],
            forward_scratch: forward.make_scratch_vec(),
            inverse_scratch: inverse.make_scratch_vec(),
            forward,
            inverse,
        };
        new.reset();
        Ok(new)
    }
}

impl Suppressor for DpdfNet {
    fn clean(&mut self, block: &mut [f32; BLOCK]) {
        self.frame[..BLOCK].copy_from_slice(&self.before);
        self.frame[BLOCK..].copy_from_slice(block);
        self.before = *block;
        for (s, w) in self.frame.iter_mut().zip(&self.window) {
            *s *= w;
        }
        // The lengths are the plan's own, so neither transform can fail.
        let _ = self.forward.process_with_scratch(
            &mut self.frame,
            &mut self.bins,
            &mut self.forward_scratch,
        );
        for (pair, bin) in self.spectrum.as_chunks_mut().0.iter_mut().zip(&self.bins) {
            *pair = [bin.re, bin.im];
        }
        if let Some(model) = &mut self.model {
            (self.backend.process)(
                model,
                &self.spectrum,
                &self.state,
                &mut self.cleaned,
                &mut self.next_state,
            );
            std::mem::swap(&mut self.state, &mut self.next_state);
        }
        for (bin, [re, im]) in self.bins.iter_mut().zip(self.cleaned.as_chunks().0) {
            *bin = Complex::new(*re, *im);
        }
        // A real signal has none there, and the transform insists.
        self.bins[0].im = 0.0;
        self.bins[BLOCK].im = 0.0;
        let _ = self.inverse.process_with_scratch(
            &mut self.bins,
            &mut self.frame,
            &mut self.inverse_scratch,
        );
        for (s, w) in self.frame.iter_mut().zip(&self.window) {
            *s *= w / FRAME as f32;
        }
        for (i, out) in block.iter_mut().enumerate() {
            *out = self.overlap[i] + self.frame[i];
        }
        self.overlap.copy_from_slice(&self.frame[BLOCK..]);
    }

    fn delay(&self) -> usize {
        DELAY
    }

    fn reset(&mut self) {
        (self.backend.init_state)(&mut self.state);
        self.before = [0.0; BLOCK];
        self.overlap = [0.0; BLOCK];
    }
}

impl Drop for DpdfNet {
    fn drop(&mut self) {
        // Called directly: before Rust 1.101 a C function with a reference in
        // its signature can't stand in for a closure, and packages build with
        // their distribution's Rust.
        if let Some(model) = self.model.take() {
            (self.backend.destroy)(model);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::Blocks;

    #[test]
    fn a_wrong_file_is_refused() {
        let wrong = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(DpdfNet::load(&wrong).is_err());
        assert!(DpdfNet::load(Path::new("/nonexistent")).is_err());
    }

    /// `TUNA_MIC_MODEL` is the file `scripts/tuna-mic-model` downloads.
    #[test]
    fn steady_noise_goes() {
        let Some(weights) = std::env::var_os("TUNA_MIC_MODEL") else {
            return println!("not checked: TUNA_MIC_MODEL isn't set");
        };
        let net = DpdfNet::load(Path::new(&weights)).expect("the model");
        let mut filter = Blocks::new(Box::new(net));
        assert_eq!(filter.delay(), 2880);
        let mut seed = 1_u32;
        let mut power = [0.0_f64; 2];
        for i in 0..48000 * 4 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1 << 24) as f32 * 0.1 - 0.05;
            let out = filter.step(noise);
            if i >= 48000 * 2 {
                power[0] += f64::from(noise * noise);
                power[1] += f64::from(out * out);
            }
        }
        let quieter = 10.0 * (power[0] / power[1].max(1e-12)).log10();
        assert!(quieter > 20.0, "only {quieter:.1} dB quieter");
    }
}
