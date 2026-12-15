//! Sounds: a [`Sample`] is what an instrument plays, and [`built_in`] synthesizes the
//! built-in kit in the manner of the classic analog drum machines (sine drums with a
//! falling pitch, noise through filters, six detuned squares for the metal), so the
//! program plays without any sample files.
//!
//! Everything here runs outside the audio thread (it allocates).

use std::f32::consts::TAU;

use dsp::synth::{Noise, NoiseColor, Oscillator, Svf, SvfMode, Wave};

/// Sound data at the engine's sample rate; mono when `right` is empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    /// Left channel (the only one for mono sounds).
    pub left: Box<[f32]>,
    /// Right channel, empty for mono.
    pub right: Box<[f32]>,
}

impl Sample {
    /// A mono sample.
    pub fn mono(data: Vec<f32>) -> Sample {
        Sample {
            left: data.into_boxed_slice(),
            right: Box::new([]),
        }
    }

    /// A stereo sample (the channels are cut to the shorter one).
    pub fn stereo(mut left: Vec<f32>, mut right: Vec<f32>) -> Sample {
        let n = left.len().min(right.len());
        left.truncate(n);
        right.truncate(n);
        Sample {
            left: left.into_boxed_slice(),
            right: right.into_boxed_slice(),
        }
    }

    /// Length, frames.
    pub fn len(&self) -> usize {
        self.left.len()
    }

    /// No frames at all.
    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }

    /// Two channels.
    pub fn is_stereo(&self) -> bool {
        !self.right.is_empty()
    }

    /// Highest absolute value.
    pub fn peak(&self) -> f32 {
        self.left
            .iter()
            .chain(self.right.iter())
            .fold(0.0f32, |m, v| m.max(v.abs()))
    }
}

/// Instruments of the built-in kit, in the order of the pads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drum {
    /// Bass drum.
    Kick,
    /// Snare drum.
    Snare,
    /// Hand clap.
    Clap,
    /// Rim shot.
    Rim,
    /// Closed hi-hat.
    ClosedHat,
    /// Open hi-hat.
    OpenHat,
    /// Low tom.
    LowTom,
    /// Middle tom.
    MidTom,
    /// High tom.
    HighTom,
    /// Crash cymbal.
    Crash,
    /// Ride cymbal.
    Ride,
    /// Cowbell.
    Cowbell,
    /// Claves.
    Clave,
    /// Shaker.
    Shaker,
    /// Conga.
    Conga,
    /// Tambourine.
    Tambourine,
}

/// The built-in kit in pad order.
pub const DRUMS: [Drum; 16] = [
    Drum::Kick,
    Drum::Snare,
    Drum::Clap,
    Drum::Rim,
    Drum::ClosedHat,
    Drum::OpenHat,
    Drum::LowTom,
    Drum::MidTom,
    Drum::HighTom,
    Drum::Crash,
    Drum::Ride,
    Drum::Cowbell,
    Drum::Clave,
    Drum::Shaker,
    Drum::Conga,
    Drum::Tambourine,
];

impl Drum {
    /// The name shown in the window.
    pub fn name(self) -> &'static str {
        match self {
            Drum::Kick => "Stopa",
            Drum::Snare => "Werbel",
            Drum::Clap => "Klaśnięcie",
            Drum::Rim => "Rimshot",
            Drum::ClosedHat => "Hi-hat zamknięty",
            Drum::OpenHat => "Hi-hat otwarty",
            Drum::LowTom => "Tom niski",
            Drum::MidTom => "Tom średni",
            Drum::HighTom => "Tom wysoki",
            Drum::Crash => "Crash",
            Drum::Ride => "Ride",
            Drum::Cowbell => "Krowi dzwonek",
            Drum::Clave => "Klawesy",
            Drum::Shaker => "Shaker",
            Drum::Conga => "Konga",
            Drum::Tambourine => "Tamburyn",
        }
    }

    /// Instruments that cut each other off (the hi-hats).
    pub fn choke_group(self) -> Option<u8> {
        matches!(self, Drum::ClosedHat | Drum::OpenHat).then_some(1)
    }
}

/// Synthesizes one instrument of the built-in kit at `sample_rate`.
pub fn built_in(drum: Drum, sample_rate: u32) -> Sample {
    let sr = sample_rate.max(8000);
    let s = Synth::new(sr);
    let data = match drum {
        Drum::Kick => s.kick(),
        Drum::Snare => s.snare(),
        Drum::Clap => s.clap(),
        Drum::Rim => s.rim(),
        Drum::ClosedHat => s.hat(0.04, 0.25),
        Drum::OpenHat => s.hat(0.32, 1.4),
        Drum::LowTom => s.tom(85.0),
        Drum::MidTom => s.tom(125.0),
        Drum::HighTom => s.tom(180.0),
        Drum::Crash => s.crash(),
        Drum::Ride => s.ride(),
        Drum::Cowbell => s.cowbell(),
        Drum::Clave => s.clave(),
        Drum::Shaker => s.shaker(),
        Drum::Conga => s.conga(),
        Drum::Tambourine => s.tambourine(),
    };
    Sample::mono(data)
}

/// Peak level of each built-in sound: loud drums, quieter metal.
fn level(drum_peak: f32, data: &mut [f32]) {
    let peak = data.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if peak > 0.0 {
        let g = drum_peak / peak;
        data.iter_mut().for_each(|v| *v *= g);
    }
}

/// Frequencies of the six square oscillators of the analog "metal" (hi-hats, cymbals).
const METAL_HZ: [f32; 6] = [205.3, 304.4, 369.6, 522.7, 540.0, 800.0];

struct Synth {
    sr: u32,
    fs: f32,
}

impl Synth {
    fn new(sr: u32) -> Synth {
        Synth { sr, fs: sr as f32 }
    }

    /// `seconds` of sound from `f(t)`, with a short fade at the end and the given peak.
    fn render(&self, seconds: f32, peak: f32, mut f: impl FnMut(f32) -> f32) -> Vec<f32> {
        let n = (self.fs * seconds) as usize;
        let mut data: Vec<f32> = (0..n).map(|i| f(i as f32 / self.fs)).collect();
        let fade = ((self.fs * 0.005) as usize).min(n);
        for (k, v) in data.iter_mut().rev().take(fade).enumerate() {
            *v *= k as f32 / fade as f32;
        }
        level(peak, &mut data);
        data
    }

    fn svf(&self, mode: SvfMode) -> Svf {
        let mut f = Svf::new(self.sr);
        f.set_mode(mode);
        f
    }

    /// Sum of the six metal squares at `ratio` times their usual pitch.
    fn metal(&self, ratio: f32) -> impl FnMut() -> f32 + use<> {
        let mut oscs: Vec<(Oscillator, f32)> = METAL_HZ
            .iter()
            .enumerate()
            .map(|(k, hz)| {
                let mut o = Oscillator::new(Wave::Pulse);
                o.set_phase(k as f32 * 0.17);
                (o, hz * ratio / self.fs)
            })
            .collect();
        move || oscs.iter_mut().map(|(o, dt)| o.tick(*dt)).sum::<f32>() / 6.0
    }

    fn kick(&self) -> Vec<f32> {
        let mut phase = 0.0f32;
        let mut click = Noise::new(NoiseColor::White, 11);
        let mut lp = self.svf(SvfMode::LowPass);
        let fs = self.fs;
        self.render(0.9, 0.95, move |t| {
            // The pitch falls fast from a knock to the boom.
            let hz = 48.0 + 120.0 * (-t / 0.028).exp();
            phase = (phase + hz / fs).fract();
            let body = (phase * TAU).sin() * (-t / 0.3).exp();
            let knock = lp.process(click.white(), 3000.0, 0.0) * (-t / 0.003).exp();
            (1.6 * body + 0.5 * knock).tanh()
        })
    }

    fn snare(&self) -> Vec<f32> {
        let (mut p1, mut p2) = (0.0f32, 0.0f32);
        let mut noise = Noise::new(NoiseColor::White, 23);
        let mut hp = self.svf(SvfMode::HighPass);
        let mut lp = self.svf(SvfMode::LowPass);
        let fs = self.fs;
        self.render(0.45, 0.9, move |t| {
            let bend = 1.0 + 0.25 * (-t / 0.01).exp();
            p1 = (p1 + 185.0 * bend / fs).fract();
            p2 = (p2 + 330.0 * bend / fs).fract();
            let tone =
                (p1 * TAU).sin() * (-t / 0.07).exp() + 0.6 * (p2 * TAU).sin() * (-t / 0.045).exp();
            let n = lp.process(hp.process(noise.white(), 1600.0, 0.1), 9000.0, 0.0);
            0.5 * tone + 0.9 * n * (-t / 0.11).exp()
        })
    }

    fn clap(&self) -> Vec<f32> {
        let mut noise = Noise::new(NoiseColor::White, 37);
        let mut bp = self.svf(SvfMode::BandPass);
        self.render(0.55, 0.85, move |t| {
            // Several hands a few milliseconds apart, then the room.
            let bursts = [0.0f32, 0.009, 0.018, 0.026]
                .iter()
                .filter(|&&s| t >= s)
                .map(|&s| (-(t - s) / 0.005).exp())
                .fold(0.0f32, f32::max);
            let tail = if t >= 0.026 {
                0.7 * (-(t - 0.026) / 0.13).exp()
            } else {
                0.0
            };
            bp.process(noise.white(), 1150.0, 0.35) * bursts.max(tail)
        })
    }

    fn rim(&self) -> Vec<f32> {
        let (mut p1, mut p2) = (0.0f32, 0.0f32);
        let mut hp = self.svf(SvfMode::HighPass);
        let fs = self.fs;
        self.render(0.12, 0.8, move |t| {
            p1 = (p1 + 455.0 / fs).fract();
            p2 = (p2 + 1667.0 / fs).fract();
            let x = (p1 * TAU).sin() + 0.8 * (p2 * TAU).sin();
            hp.process(x, 400.0, 0.0) * (-t / 0.012).exp()
        })
    }

    fn hat(&self, decay: f32, seconds: f32) -> Vec<f32> {
        let mut metal = self.metal(1.0);
        let mut noise = Noise::new(NoiseColor::White, 41);
        let mut bp = self.svf(SvfMode::BandPass);
        let mut hp = self.svf(SvfMode::HighPass);
        self.render(seconds, 0.55, move |t| {
            let x = metal() + 0.15 * noise.white();
            let y = hp.process(bp.process(x, 10_000.0, 0.25), 7000.0, 0.1);
            y * (-t / decay).exp()
        })
    }

    fn tom(&self, hz: f32) -> Vec<f32> {
        let mut phase = 0.0f32;
        let mut noise = Noise::new(NoiseColor::Pink, 53);
        let mut lp = self.svf(SvfMode::LowPass);
        let fs = self.fs;
        let decay = 0.18 + 30.0 / hz;
        self.render(decay * 4.0, 0.85, move |t| {
            let f = hz * (1.0 + 0.5 * (-t / 0.06).exp());
            phase = (phase + f / fs).fract();
            let body = (phase * TAU).sin() * (-t / decay).exp();
            let skin = lp.process(noise.tick(), hz * 6.0, 0.0) * (-t / 0.02).exp();
            body + 0.25 * skin
        })
    }

    fn crash(&self) -> Vec<f32> {
        let mut metal = self.metal(1.47);
        let mut noise = Noise::new(NoiseColor::White, 61);
        let mut bp = self.svf(SvfMode::BandPass);
        let mut hp = self.svf(SvfMode::HighPass);
        self.render(3.0, 0.5, move |t| {
            let x = metal() + 0.6 * noise.white();
            let y = hp.process(bp.process(x, 6500.0, 0.1), 3500.0, 0.0);
            // A splash at the start, then the long wash.
            y * (0.5 * (-t / 0.05).exp() + 0.6 * (-t / 1.1).exp())
        })
    }

    fn ride(&self) -> Vec<f32> {
        let mut metal = self.metal(2.1);
        let mut noise = Noise::new(NoiseColor::White, 67);
        let mut bp = self.svf(SvfMode::BandPass);
        let mut hp = self.svf(SvfMode::HighPass);
        let mut ping = 0.0f32;
        let fs = self.fs;
        self.render(3.5, 0.45, move |t| {
            let x = metal() + 0.2 * noise.white();
            let wash = hp.process(bp.process(x, 5200.0, 0.45), 2500.0, 0.0);
            ping = (ping + 3150.0 / fs).fract();
            let bell = (ping * TAU).sin() * (-t / 0.4).exp();
            wash * (-t / 1.5).exp() + 0.12 * bell
        })
    }

    fn cowbell(&self) -> Vec<f32> {
        let (mut a, mut b) = (Oscillator::new(Wave::Pulse), Oscillator::new(Wave::Pulse));
        let mut bp = self.svf(SvfMode::BandPass);
        let fs = self.fs;
        self.render(0.6, 0.6, move |t| {
            let x = a.tick(540.0 / fs) + b.tick(800.0 / fs);
            let env = 0.6 * (-t / 0.015).exp() + 0.4 * (-t / 0.17).exp();
            bp.process(x, 2640.0, 0.3) * env
        })
    }

    fn clave(&self) -> Vec<f32> {
        let mut phase = 0.0f32;
        let fs = self.fs;
        self.render(0.15, 0.7, move |t| {
            phase = (phase + 2500.0 / fs).fract();
            (phase * TAU).sin() * (-t / 0.025).exp()
        })
    }

    fn shaker(&self) -> Vec<f32> {
        let mut noise = Noise::new(NoiseColor::White, 71);
        let mut hp = self.svf(SvfMode::HighPass);
        self.render(0.22, 0.5, move |t| {
            // Beads swing in, then hit the shell.
            let env = (t / 0.012).min(1.0) * (-(t - 0.012).max(0.0) / 0.05).exp();
            hp.process(noise.white(), 5500.0, 0.2) * env
        })
    }

    fn conga(&self) -> Vec<f32> {
        let mut phase = 0.0f32;
        let fs = self.fs;
        self.render(0.6, 0.8, move |t| {
            let hz = 330.0 * (1.0 + 0.15 * (-t / 0.012).exp());
            phase = (phase + hz / fs).fract();
            (phase * TAU).sin() * (-t / 0.16).exp()
        })
    }

    fn tambourine(&self) -> Vec<f32> {
        let mut metal = self.metal(3.3);
        let mut noise = Noise::new(NoiseColor::White, 79);
        let mut bp = self.svf(SvfMode::BandPass);
        self.render(0.8, 0.5, move |t| {
            // Jingles rattle in two waves.
            let env = (-t / 0.18).exp()
                + 0.5
                    * if t > 0.03 {
                        (-(t - 0.03) / 0.1).exp()
                    } else {
                        0.0
                    };
            bp.process(metal() + 0.5 * noise.white(), 9000.0, 0.3) * env
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_drum_sounds_and_ends_in_silence() {
        for drum in DRUMS {
            let s = built_in(drum, 48_000);
            assert!(s.len() > 48_000 / 20, "{drum:?} too short");
            assert!(!s.is_stereo());
            let peak = s.peak();
            assert!(peak > 0.3 && peak <= 1.0, "{drum:?} peak {peak}");
            assert!(s.left.iter().all(|v| v.is_finite()));
            assert_eq!(*s.left.last().unwrap(), 0.0, "{drum:?} ends with a click");
            // The sound decays: the last tenth is much quieter than the peak.
            let tail = &s.left[s.len() * 9 / 10..];
            let tail_peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(
                tail_peak < peak * 0.2,
                "{drum:?} does not decay: {tail_peak}"
            );
        }
    }

    #[test]
    fn kick_is_low_and_hi_hat_is_high() {
        // Zero crossings per second as a rough pitch: the kick's body is below 150 Hz,
        // the hi-hat's above 4 kHz.
        let rate = |s: &Sample, from: usize, to: usize| {
            let d = &s.left[from..to];
            let z = d
                .windows(2)
                .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
                .count();
            z as f32 / 2.0 / ((to - from) as f32 / 48_000.0)
        };
        let kick = built_in(Drum::Kick, 48_000);
        let hat = built_in(Drum::ClosedHat, 48_000);
        assert!(rate(&kick, 4800, 14_400) < 150.0);
        assert!(rate(&hat, 0, 1000) > 4000.0);
    }

    #[test]
    fn the_kit_follows_the_sample_rate() {
        let a = built_in(Drum::Snare, 44_100);
        let b = built_in(Drum::Snare, 96_000);
        assert!((a.len() as f32 / 44_100.0 - b.len() as f32 / 96_000.0).abs() < 0.001);
    }
}
