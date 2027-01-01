//! A stereo peak limiter that looks ahead.

/// How far it looks ahead, which is also how much it delays the sound.
const LOOK_AHEAD_S: f32 = 0.003;
/// How long it takes to let go.
const RELEASE_S: f32 = 0.08;

/// Keeps every sample at or below a ceiling by turning the sound down just
/// before a peak, instead of cutting the peak off.
///
/// The gain is the smallest one that any sample of the window needs, averaged
/// over as long a window. Every average that a peak leaves through is made of
/// values no larger than the peak needs, so it never passes the ceiling.
pub struct Limiter {
    /// The sound of the last window.
    delay: Vec<[f32; 2]>,
    /// The gains of the last window, whose mean is the gain in use.
    held: Vec<f32>,
    sum: f64,
    /// The smallest gains of the window, in order: the sample each belongs to, and the gain.
    /// A ring of fixed size, as nothing may be allocated while sound plays.
    lows: Vec<(u64, f32)>,
    first: usize,
    count: usize,
    at: u64,
    envelope: f32,
    release: f32,
}

impl Limiter {
    pub fn new(rate: f32) -> Self {
        let window = ((rate * LOOK_AHEAD_S) as usize).max(1);
        Self {
            delay: vec![[0.0; 2]; window],
            held: vec![1.0; window],
            sum: window as f64,
            lows: vec![(0, 1.0); window + 2],
            first: 0,
            count: 0,
            at: 0,
            envelope: 1.0,
            release: 1.0 - (-1.0 / (RELEASE_S * rate)).exp(),
        }
    }

    /// How many samples the sound comes out late.
    pub fn latency(&self) -> usize {
        self.delay.len()
    }

    /// Takes a sample and returns the one from a window ago.
    pub fn process(&mut self, sample: [f32; 2], ceiling: f32) -> [f32; 2] {
        let window = self.delay.len();
        let peak = sample[0].abs().max(sample[1].abs());
        let needed = if peak > ceiling { ceiling / peak } else { 1.0 };
        let lowest = self.lowest(needed, window as u64);
        let risen = self.envelope + (1.0 - self.envelope) * self.release;
        self.envelope = lowest.min(risen);

        let slot = (self.at % window as u64) as usize;
        self.sum += f64::from(self.envelope) - f64::from(self.held[slot]);
        self.held[slot] = self.envelope;
        let gain = (self.sum / window as f64) as f32;
        let out = std::mem::replace(&mut self.delay[slot], sample);
        self.at += 1;
        // Only for rounding, and for a ceiling that was lowered a moment ago.
        out.map(|s| (s * gain).clamp(-ceiling, ceiling))
    }

    /// The smallest of the gains needed by this sample and the `window` before it.
    fn lowest(&mut self, needed: f32, window: u64) -> f32 {
        let size = self.lows.len();
        while self.count > 0 && self.lows[(self.first + self.count - 1) % size].1 >= needed {
            self.count -= 1;
        }
        self.lows[(self.first + self.count) % size] = (self.at, needed);
        self.count += 1;
        while self.lows[self.first].0 + window < self.at {
            self.first = (self.first + 1) % size;
            self.count -= 1;
        }
        self.lows[self.first].1
    }
}
