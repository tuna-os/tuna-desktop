//! DPDFNet2, 48 kHz (Ceva, Apache-2.0): a small neural network that says, for
//! every 10 ms, what of the sound's spectrum is speech.

use std::ffi::{c_char, c_int, c_void};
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

/// `dpdfnet_model_info` in `dpdfnet.h`.
#[repr(C)]
struct Info {
    abi_version: u32,
    name: *const c_char,
    weights_sha256: *const c_char,
    sample_rate: u32,
    hop_samples: u32,
    spectrum_floats: usize,
    state_floats: usize,
    weight_floats: usize,
}

/// `dpdfnet_backend` in `backend.h`.
#[repr(C)]
struct Backend {
    info: Info,
    cpu_supported: unsafe extern "C" fn() -> c_int,
    create: unsafe extern "C" fn(*const f32, usize) -> *mut c_void,
    init_state: unsafe extern "C" fn(*mut f32) -> c_int,
    process: unsafe extern "C" fn(*mut c_void, *const f32, *const f32, *mut f32, *mut f32) -> c_int,
    owned_bytes: unsafe extern "C" fn(*const c_void) -> usize,
    destroy: unsafe extern "C" fn(*mut c_void),
}

extern "C" {
    fn dpdfnet_backend2() -> *const Backend;
}

pub struct DpdfNet {
    backend: &'static Backend,
    model: *mut c_void,
    state: Vec<f32>,
    window: [f32; FRAME],
    before: [f32; BLOCK],
    overlap: [f32; BLOCK],
    frame: Vec<f32>,
    bins: Vec<Complex<f32>>,
    spectrum: [f32; SPECTRUM],
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    forward_scratch: Vec<Complex<f32>>,
    inverse_scratch: Vec<Complex<f32>>,
}

// SAFETY: the model is this value's own memory and has no thread of its own.
unsafe impl Send for DpdfNet {}

impl DpdfNet {
    /// `weights` is the file `scripts/tuna-mic-model` installs.
    pub fn load(weights: &Path) -> Result<Self, String> {
        // SAFETY: returns a static.
        let backend = unsafe { &*dpdfnet_backend2() };
        // SAFETY: asks the CPU, nothing else.
        if unsafe { (backend.cpu_supported)() } == 0 {
            return Err("this CPU has no AVX2 and FMA".into());
        }
        let info = &backend.info;
        let right = info.abi_version == 1
            && info.sample_rate == 48000
            && info.hop_samples as usize == BLOCK
            && info.spectrum_floats == SPECTRUM;
        if !right {
            return Err("the runtime is not the one this was written for".into());
        }
        let name = weights.display();
        let bytes = std::fs::read(weights).map_err(|e| format!("{name}: {e}"))?;
        if bytes.len() != info.weight_floats * 4 {
            return Err(format!("{name} is not DPDFNet2's weights"));
        }
        let floats = bytes.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b));
        let floats: Vec<f32> = floats.collect();
        // SAFETY: as many floats as it asks for; it copies them.
        let model = unsafe { (backend.create)(floats.as_ptr(), floats.len()) };
        if model.is_null() {
            return Err(format!("{name}: the runtime refused the weights"));
        }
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
            model,
            state: vec![0.0; info.state_floats],
            window,
            before: [0.0; BLOCK],
            overlap: [0.0; BLOCK],
            frame: forward.make_input_vec(),
            bins: forward.make_output_vec(),
            spectrum: [0.0; SPECTRUM],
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
        let (spectrum, state) = (self.spectrum.as_mut_ptr(), self.state.as_mut_ptr());
        // SAFETY: both are as long as the runtime said, which `load` checked or
        // used, and it allows writing the results where the input was.
        unsafe { (self.backend.process)(self.model, spectrum, state, spectrum, state) };
        for (bin, [re, im]) in self.bins.iter_mut().zip(self.spectrum.as_chunks().0) {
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
        // SAFETY: as long as the runtime said.
        unsafe { (self.backend.init_state)(self.state.as_mut_ptr()) };
        self.before = [0.0; BLOCK];
        self.overlap = [0.0; BLOCK];
    }
}

impl Drop for DpdfNet {
    fn drop(&mut self) {
        // SAFETY: made by `create`, and not used again.
        unsafe { (self.backend.destroy)(self.model) };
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

    /// CI names the file `scripts/tuna-mic-model` downloads.
    #[test]
    #[ignore = "needs TUNA_MIC_MODEL, the weights' file"]
    fn steady_noise_goes() {
        let weights = std::env::var_os("TUNA_MIC_MODEL").expect("TUNA_MIC_MODEL");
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
