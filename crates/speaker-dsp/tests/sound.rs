//! What the chain does to sound, measured.

use tuna_speaker_dsp::{gain, Settings, Speaker};

const RATE: f32 = 48_000.0;

/// A tone of `seconds`, at an RMS level in dB below full scale.
fn tone(hz: f32, level: f32, seconds: f32) -> Vec<[f32; 2]> {
    let amplitude = gain(level) * std::f32::consts::SQRT_2;
    (0..(seconds * RATE) as usize)
        .map(|i| {
            let phase = f64::from(hz) * i as f64 / f64::from(RATE) * std::f64::consts::TAU;
            [amplitude * phase.sin() as f32; 2]
        })
        .collect()
}

fn play(speaker: &mut Speaker, sound: &[[f32; 2]]) -> Vec<[f32; 2]> {
    sound.iter().map(|s| speaker.process(*s)).collect()
}

fn peak(sound: &[[f32; 2]]) -> f32 {
    sound.iter().flatten().fold(0.0, |p, s| p.max(s.abs()))
}

/// The RMS level of the last half second, in dB below full scale.
fn level(sound: &[[f32; 2]]) -> f32 {
    let end = &sound[sound.len() - (RATE / 2.0) as usize..];
    let power: f32 = end.iter().map(|s| s[0] * s[0]).sum::<f32>() / end.len() as f32;
    10.0 * (power + 1e-20).log10()
}

/// How much louder a tone of a level gets.
fn louder(hz: f32, at: f32) -> f32 {
    level(&play(&mut Speaker::new(RATE), &tone(hz, at, 2.0))) - at
}

/// Noise that is the same every time, from -1 to 1.
fn noise(n: usize) -> Vec<f32> {
    let mut x = 0x2545_F491u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

#[test]
fn quiet_sound_gets_louder_and_loud_sound_hardly() {
    let quiet = louder(1000.0, -35.0);
    let speech = louder(1000.0, -24.0);
    let loud = louder(1000.0, -12.0);
    assert!((quiet - 9.0).abs() < 0.7, "{quiet}");
    assert!((speech - 7.2).abs() < 0.7, "{speech}");
    assert!((loud - 3.6).abs() < 0.7, "{loud}");
}

#[test]
fn hiss_between_sounds_is_left_alone() {
    let hiss = louder(1000.0, -78.0);
    assert!(hiss.abs() < 0.3, "{hiss}");
    let silence = play(&mut Speaker::new(RATE), &vec![[0.0; 2]; 48_000]);
    assert_eq!(peak(&silence), 0.0);
}

#[test]
fn nothing_passes_the_ceiling() {
    // Full scale clicks and bursts after silence, which a slow limiter would let through, and
    // more than full scale.
    let mut sound = vec![[0.0; 2]; 20_000];
    for (i, n) in noise(20_000).into_iter().enumerate() {
        let burst = (i / 700) % 3 == 0;
        let click = i % 977 == 0;
        sound[i] = match (click, burst) {
            (true, _) => [4.0, -1.0],
            (_, true) => [n, -n * 0.5],
            _ => [n * 0.001; 2],
        };
    }
    for ceiling in [0.89, 0.3, 0.05] {
        let mut speaker = Speaker::new(RATE);
        speaker.set(Settings {
            boost_db: 12.0,
            ceiling,
            ..Settings::default()
        });
        let out = play(&mut speaker, &sound);
        assert!(peak(&out) <= ceiling, "{} > {ceiling}", peak(&out));
        assert!(peak(&out) > ceiling * 0.8, "{}", peak(&out));
    }
}

/// The part of a tone's sound that isn't the tone, in dB below it.
fn distortion(sound: &[[f32; 2]], hz: f32) -> f32 {
    let end: Vec<f64> = sound[sound.len() - 24_000..]
        .iter()
        .map(|s| f64::from(s[0]))
        .collect();
    let (mut sin, mut cos, mut all) = (0.0, 0.0, 0.0);
    for (i, s) in end.iter().enumerate() {
        let (a, b) = (f64::from(hz) * i as f64 / f64::from(RATE) * std::f64::consts::TAU).sin_cos();
        sin += s * a;
        cos += s * b;
        all += s * s;
    }
    let n = end.len() as f64;
    let tone = (sin * sin + cos * cos) * 2.0 / n;
    (10.0 * ((all - tone).max(1e-20) / tone).log10()) as f32
}

#[test]
fn it_turns_down_instead_of_cutting_off() {
    // Twice as loud as fits. Cut off, that is distorted at about -12 dB.
    let sound = tone(1000.0, 3.0, 1.0);
    let cut: Vec<_> = sound
        .iter()
        .map(|s| s.map(|s| s.clamp(-0.89, 0.89)))
        .collect();
    let ours = play(&mut Speaker::new(RATE), &sound);
    let (cut, ours) = (distortion(&cut, 1000.0), distortion(&ours, 1000.0));
    assert!(cut > -15.0, "{cut}");
    assert!(ours < -40.0, "{ours}");
    // And at a normal level it's clean.
    let normal = play(&mut Speaker::new(RATE), &tone(300.0, -20.0, 2.0));
    let normal = distortion(&normal, 300.0);
    assert!(normal < -45.0, "{normal}");
}

#[test]
fn bass_that_only_moves_the_speaker_goes() {
    let bass = louder(40.0, -15.0) - louder(1000.0, -15.0);
    assert!(bass < -12.0, "{bass}");
    // Voices keep their lows.
    let voice = louder(250.0, -25.0) - louder(1000.0, -25.0);
    assert!(voice.abs() < 1.0, "{voice}");
}

#[test]
fn loud_sound_that_lasts_is_turned_down_for_the_speaker() {
    let most = 20.0 * 0.89f32.log10() - 5.0;
    for (at, ceiling) in [(-3.0, 0.89), (-10.0, 0.3)] {
        let mut speaker = Speaker::new(RATE);
        speaker.set(Settings {
            ceiling,
            ..Settings::default()
        });
        let out = play(&mut speaker, &tone(1000.0, at, 12.0));
        // An amplifier that makes up for the lowered ceiling plays no more than without one.
        let heard = level(&out) + 20.0 * (0.89 / ceiling).log10();
        assert!(heard <= most + 0.3, "{heard} > {most}");
        assert!(heard > most - 1.5, "{heard}");
    }
}

#[test]
fn a_bad_sample_is_forgotten() {
    let mut speaker = Speaker::new(RATE);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        speaker.process([bad, 0.5]);
    }
    speaker.set(Settings {
        boost_db: f32::NAN,
        ceiling: f32::INFINITY,
        low_cut_hz: -1.0,
    });
    let out = play(&mut speaker, &tone(1000.0, -20.0, 1.0));
    assert!(out.iter().flatten().all(|s| s.is_finite()));
    assert!(level(&out) > -20.0);
}

#[test]
fn it_works_at_other_rates() {
    for rate in [8_000.0, 44_100.0, 96_000.0, 192_000.0] {
        let mut speaker = Speaker::new(rate);
        let late = speaker.latency() as f32 / rate;
        assert!((late - 0.003).abs() < 0.0002, "{late}");
        let out: Vec<_> = noise(rate as usize)
            .into_iter()
            .map(|n| speaker.process([n; 2]))
            .collect();
        assert!(peak(&out) <= 0.89);
    }
}
