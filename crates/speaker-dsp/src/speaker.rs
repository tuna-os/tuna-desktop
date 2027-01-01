//! The chain for a pair of small speakers: low cut, compressor, a guard for
//! the speakers and a limiter.

use crate::{gain, Limiter};

/// What can be changed while it plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// How much louder quiet sound gets, in decibels.
    pub boost_db: f32,
    /// The highest sample that leaves, from 0 to 1. Whoever amplifies the sound
    /// afterwards lowers it by as much, so that the result doesn't clip.
    pub ceiling: f32,
    /// Sound below this frequency is turned down: small speakers can't play it,
    /// and it moves them the most.
    pub low_cut_hz: f32,
}

impl Settings {
    pub const MOST_BOOST_DB: f32 = 12.0;
    pub const LOWEST_CEILING: f32 = 0.05;
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            boost_db: 9.0,
            ceiling: 0.89,
            low_cut_hz: 120.0,
        }
    }
}

/// Sound this loud (RMS, in dB below full scale) or quieter gets the whole boost. From there to
/// full scale it shrinks to nothing.
const FULL_BOOST_DB: f32 = -30.0;
/// What is quieter than this is noise between sounds. The boost goes, until nothing is left of it
/// at the second.
const NOISE_DB: f32 = -60.0;
const SILENCE_DB: f32 = -75.0;
/// The compressor goes by the mean power over about this long, which is also how fast it hears
/// sound get louder. The limiter has what is faster.
const MEAN_S: f32 = 0.01;
/// How fast it hears sound get quieter.
const RELEASE_S: f32 = 0.2;
/// How long the sound has to stay loud before the guard turns it down. A voice coil heats up over
/// seconds.
const GUARD_S: f32 = 2.0;
/// The guard keeps the lasting level (RMS) this far below the ceiling, where loud pop music is
/// without any of this.
const GUARD_DB: f32 = -5.0;
/// The compressor picks a new gain this often, in samples, and glides to it.
const STEP: u32 = 16;

pub struct Speaker {
    rate: f32,
    settings: Settings,
    cut: LowCut,
    /// The mean power of the louder channel.
    mean: f32,
    /// The same, but slow to fall: what the compressor goes by.
    power: f32,
    /// The power that has lasted, as the compressor alone would leave it.
    lasting: f32,
    /// The compressor's own gain, before the guard.
    boosted: f32,
    gain: f32,
    /// What `gain` changes by with each sample.
    slope: f32,
    until: u32,
    averaging: f32,
    release: f32,
    guard: f32,
    limiter: Limiter,
}

/// A one-pole smoother's step for a time constant.
fn pace(seconds: f32, rate: f32) -> f32 {
    1.0 - (-1.0 / (seconds * rate)).exp()
}

impl Speaker {
    pub fn new(rate: f32) -> Self {
        let settings = Settings::default();
        Self {
            rate,
            settings,
            cut: LowCut::new(settings.low_cut_hz, rate),
            mean: 0.0,
            power: 0.0,
            lasting: 0.0,
            boosted: 1.0,
            gain: 1.0,
            slope: 0.0,
            until: 0,
            averaging: pace(MEAN_S, rate),
            release: pace(RELEASE_S, rate),
            guard: pace(GUARD_S, rate),
            limiter: Limiter::new(rate),
        }
    }

    /// Values out of range, or not a number, become the nearest or usual ones.
    pub fn set(&mut self, new: Settings) {
        let usual = Settings::default();
        let within = |v: f32, least: f32, most: f32, usual: f32| {
            if v.is_finite() {
                v.clamp(least, most)
            } else {
                usual
            }
        };
        let new = Settings {
            boost_db: within(new.boost_db, 0.0, Settings::MOST_BOOST_DB, usual.boost_db),
            ceiling: within(new.ceiling, Settings::LOWEST_CEILING, 1.0, usual.ceiling),
            low_cut_hz: within(new.low_cut_hz, 20.0, 400.0, usual.low_cut_hz),
        };
        if new.low_cut_hz != self.settings.low_cut_hz {
            self.cut.tune(new.low_cut_hz, self.rate);
        }
        self.settings = new;
    }

    /// How many samples the sound comes out late.
    pub fn latency(&self) -> usize {
        self.limiter.latency()
    }

    pub fn process(&mut self, sample: [f32; 2]) -> [f32; 2] {
        // One bad sample would stay in the filters for ever.
        let sample = sample.map(|s| if s.is_finite() { s } else { 0.0 });
        let sample = self.cut.process(sample);
        // Both channels get the same gain, or the sound would wander from side to side.
        let power = (sample[0] * sample[0]).max(sample[1] * sample[1]);
        self.mean += (power - self.mean) * self.averaging;
        self.power = self
            .mean
            .max(self.power + (self.mean - self.power) * self.release);
        self.lasting += (power * self.boosted * self.boosted - self.lasting) * self.guard;
        if self.until == 0 {
            self.until = STEP;
            self.slope = (self.wanted() - self.gain) / STEP as f32;
        }
        self.until -= 1;
        self.gain += self.slope;
        self.limiter
            .process(sample.map(|s| s * self.gain), self.settings.ceiling)
    }

    fn wanted(&mut self) -> f32 {
        // A little power, as silence has no level. It also keeps denormals away.
        let level = 10.0 * (self.power + 1e-12).log10();
        self.boosted = gain(boost(level, self.settings.boost_db));
        let most = self.settings.ceiling * gain(GUARD_DB);
        let lasting = (self.lasting + 1e-12).sqrt();
        if lasting > most {
            self.boosted * most / lasting
        } else {
            self.boosted
        }
    }
}

/// How much louder sound of a level gets, both in decibels.
fn boost(level: f32, most: f32) -> f32 {
    if level < NOISE_DB {
        most * ((level - SILENCE_DB) / (NOISE_DB - SILENCE_DB)).clamp(0.0, 1.0)
    } else {
        most * (level / FULL_BOOST_DB).clamp(0.0, 1.0)
    }
}

/// A second order Butterworth high-pass, for two channels.
struct LowCut {
    b: [f32; 3],
    a: [f32; 2],
    kept: [[f32; 2]; 2],
}

impl LowCut {
    fn new(hz: f32, rate: f32) -> Self {
        let mut cut = Self {
            b: [0.0; 3],
            a: [0.0; 2],
            kept: [[0.0; 2]; 2],
        };
        cut.tune(hz, rate);
        cut
    }

    fn tune(&mut self, hz: f32, rate: f32) {
        let (sin, cos) = (std::f32::consts::TAU * hz / rate).sin_cos();
        let alpha = sin * std::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        let b = (1.0 + cos) / a0;
        self.b = [b / 2.0, -b, b / 2.0];
        self.a = [-2.0 * cos / a0, (1.0 - alpha) / a0];
    }

    fn process(&mut self, sample: [f32; 2]) -> [f32; 2] {
        let mut out = sample;
        for (x, kept) in out.iter_mut().zip(&mut self.kept) {
            let y = self.b[0] * *x + kept[0];
            kept[0] = self.b[1] * *x - self.a[0] * y + kept[1];
            kept[1] = self.b[2] * *x - self.a[1] * y;
            for k in kept {
                if k.abs() < 1e-20 {
                    *k = 0.0;
                }
            }
            *x = y;
        }
        out
    }
}
