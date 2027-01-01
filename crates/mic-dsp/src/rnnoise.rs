//! RNNoise (Xiph, BSD-3-Clause) in Rust, its weights built in. It lets more
//! noise through than DPDFNet, and runs on any CPU.

use nnnoiseless::DenoiseState;

use crate::blocks::{Suppressor, BLOCK};

const _: () = assert!(DenoiseState::FRAME_SIZE == BLOCK);
/// It counts in 16-bit steps.
const SCALE: f32 = 32768.0;

pub struct RnNoise {
    state: Box<DenoiseState<'static>>,
    input: [f32; BLOCK],
}

impl Default for RnNoise {
    fn default() -> Self {
        Self {
            state: DenoiseState::new(),
            input: [0.0; BLOCK],
        }
    }
}

impl Suppressor for RnNoise {
    fn clean(&mut self, block: &mut [f32; BLOCK]) {
        for (i, s) in self.input.iter_mut().zip(block.iter()) {
            *i = s * SCALE;
        }
        self.state.process_frame(block, &self.input);
        block.iter_mut().for_each(|s| *s /= SCALE);
    }

    fn delay(&self) -> usize {
        BLOCK
    }

    fn reset(&mut self) {
        self.state = DenoiseState::new();
    }
}
