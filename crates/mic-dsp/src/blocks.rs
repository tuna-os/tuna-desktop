//! Fits a suppressor that works on fixed blocks to a host that asks for any
//! number of samples. Nothing here allocates once it is made, so it is safe on
//! PipeWire's data thread.

/// 10 ms at 48 kHz: what the suppression models take at a time.
pub const BLOCK: usize = 480;

/// Something that cleans one block of 48 kHz mono sound in place.
pub trait Suppressor: Send {
    fn clean(&mut self, block: &mut [f32; BLOCK]);
    /// How far what comes out lags behind what went in, in samples.
    fn delay(&self) -> usize;
    /// Forget the sound heard so far.
    fn reset(&mut self);
}

pub struct Blocks {
    suppressor: Box<dyn Suppressor>,
    /// Filled from the front; what was in the same places has been handed out.
    block: [f32; BLOCK],
    at: usize,
}

impl Blocks {
    pub fn new(suppressor: Box<dyn Suppressor>) -> Self {
        Self {
            suppressor,
            block: [0.0; BLOCK],
            at: 0,
        }
    }

    /// One block of waiting, and the suppressor's own.
    pub fn delay(&self) -> usize {
        BLOCK + self.suppressor.delay()
    }

    pub fn reset(&mut self) {
        self.suppressor.reset();
        self.block = [0.0; BLOCK];
        self.at = 0;
    }

    /// The next sample out for the next one in.
    pub fn step(&mut self, sample: f32) -> f32 {
        // One bad sample would stay in a model's memory for good.
        let sample = if sample.is_finite() { sample } else { 0.0 };
        let out = std::mem::replace(&mut self.block[self.at], sample);
        self.at += 1;
        if self.at == BLOCK {
            self.at = 0;
            self.suppressor.clean(&mut self.block);
            for s in &mut self.block {
                *s = if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Half(usize);
    impl Suppressor for Half {
        fn clean(&mut self, block: &mut [f32; BLOCK]) {
            self.0 += 1;
            block.iter_mut().for_each(|s| *s *= 0.5);
        }
        fn delay(&self) -> usize {
            0
        }
        fn reset(&mut self) {
            self.0 = 0;
        }
    }

    #[test]
    fn every_sample_comes_out_once_and_one_block_late() {
        let mut blocks = Blocks::new(Box::new(Half(0)));
        let input: Vec<f32> = (0..2000).map(|i| i as f32 / 4000.0).collect();
        let output: Vec<f32> = input.iter().map(|s| blocks.step(*s)).collect();
        let delay = blocks.delay();
        assert_eq!(delay, BLOCK);
        assert!(output[..delay].iter().all(|s| *s == 0.0));
        for (i, s) in output[delay..].iter().enumerate() {
            assert_eq!(*s, input[i] * 0.5);
        }
    }

    #[test]
    fn a_bad_sample_is_silence_and_a_reset_forgets() {
        let mut blocks = Blocks::new(Box::new(Half(0)));
        for s in [f32::NAN, f32::INFINITY, 0.5] {
            blocks.step(s);
        }
        assert_eq!(blocks.block[..3], [0.0, 0.0, 0.5]);
        blocks.reset();
        assert!((0..BLOCK).all(|_| blocks.step(0.0) == 0.0));
    }
}
