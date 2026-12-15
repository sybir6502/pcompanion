//! Renders patterns to a WAV file without JACK or a window, to hear the kit:
//! `cargo run --release --example render -- out.wav [tempo] [kit folder]`
//! plays each starter pattern of the bank (A-D) for two bars, built-in kit by default.

use pcompanion::engine::{Command, engine};
use pcompanion::kit::{INSTRUMENTS, Kit};
use pcompanion::pattern::{PATTERNS, starters};

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "pcompanion.wav".into());
    let tempo: f32 = args.next().and_then(|t| t.parse().ok()).unwrap_or(100.0);
    let kit = match args.next() {
        Some(dir) => Kit::load(dir.as_ref(), RATE)?,
        None => Kit::built_in(RATE),
    };
    let bank = starters();
    let (mut e, mut r) = engine(RATE, &bank);
    for i in 0..INSTRUMENTS {
        let sound = kit.samples.get(i).cloned().flatten().map(Box::new);
        r.send(Command::Sound(i, sound, kit.choke[i]));
    }
    let defaults = pcompanion::config::Config::default();
    for (i, v) in defaults.voicing.iter().enumerate() {
        r.send(Command::Voicing(i, *v));
    }
    r.set_reverb(&defaults.reverb);
    r.send(Command::ReverbReturn(defaults.reverb_return));
    r.send(Command::Tempo(tempo));
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&out, spec)?;
    let bar = (RATE as f32 * 60.0 / tempo * 4.0) as usize;
    let (mut left, mut right) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut render = |e: &mut pcompanion::engine::Engine, frames: usize| -> anyhow::Result<()> {
        for _ in 0..frames.div_ceil(BLOCK) {
            e.process(std::iter::empty(), None, &mut left, &mut right);
            for (l, r) in left.iter().zip(&right) {
                w.write_sample((l.clamp(-1.0, 1.0) * 32767.0) as i16)?;
                w.write_sample((r.clamp(-1.0, 1.0) * 32767.0) as i16)?;
            }
        }
        Ok(())
    };
    let used: Vec<usize> = (0..PATTERNS).filter(|&p| !bank[p].is_empty()).collect();
    r.send(Command::Select(used[0]));
    r.send(Command::Play(true));
    for k in 0..used.len() {
        render(&mut e, bar)?;
        // The next one starts when this one ends.
        if let Some(&next) = used.get(k + 1) {
            r.send(Command::Select(next));
        }
        render(&mut e, bar)?;
        let _ = r.poll();
    }
    r.send(Command::Play(false));
    render(&mut e, RATE as usize * 2)?;
    w.finalize()?;
    println!(
        "Zapisano {out}: wzorce {} w tempie {tempo} BPM, zestaw {}",
        used.len(),
        kit.info.name
    );
    Ok(())
}
