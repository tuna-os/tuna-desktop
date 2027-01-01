//! Cleans raw mono 48 kHz f32 sound from stdin to stdout, and says how long it
//! took: `clean WEIGHTS|rnnoise < in.f32 > out.f32`. The delay is taken out.

use std::io::{Read, Write};
use tuna_mic_dsp::blocks::{Blocks, BLOCK};

fn main() -> std::io::Result<()> {
    let model = std::env::args().nth(1).expect("the weights, or rnnoise");
    let weights = (model != "rnnoise").then(|| std::path::Path::new(&model));
    let mut filter = Blocks::new(tuna_mic_dsp::best(weights));
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes)?;
    let (samples, _) = bytes.as_chunks();
    let input: Vec<f32> = samples.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let delay = filter.delay();
    let silence = std::iter::repeat_n(&0.0, delay);
    let start = std::time::Instant::now();
    let output: Vec<f32> = input
        .iter()
        .chain(silence)
        .map(|s| filter.step(*s))
        .collect();
    let blocks = output.len() as f64 / BLOCK as f64;
    eprintln!(
        "{:.3} ms of CPU for each 10 ms, {} ms late",
        start.elapsed().as_secs_f64() * 1000.0 / blocks,
        delay / 48
    );
    let out: Vec<u8> = output[delay..]
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    std::io::stdout().write_all(&out)
}
