//! Tests of the engine: timing to the sample, alone and on the recorder's timeline.

use assert_no_alloc::assert_no_alloc;

use crate::engine::{Clocking, Command, Engine, Grid, Remote, Report, engine};
use crate::kit::{INSTRUMENTS, Voicing};
use crate::pattern::{PATTERNS, Pattern};
use crate::sound::Sample;

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const FS: u32 = 48_000;
const BLOCK: usize = 256;
/// 120 BPM, sixteenths: 6000 frames a step.
const STEP: usize = 6000;

/// One-frame clicks, a different height per instrument, so each hit shows in the output.
fn clicks(remote: &mut Remote) {
    for i in 0..INSTRUMENTS {
        let mut d = vec![0.0f32; 64];
        d[0] = 0.01 * (i + 1) as f32;
        remote.send(Command::Sound(i, Some(Box::new(Sample::mono(d))), None));
    }
}

fn rig(bank: [Pattern; PATTERNS]) -> (Engine, Remote) {
    let (mut e, mut r) = engine(FS, &bank);
    clicks(&mut r);
    // Clean clicks: no reverb, the limiter far from them.
    r.send(Command::ReverbReturn(0.0));
    e.run(1);
    (e, r)
}

trait Run {
    fn run(&mut self, blocks: usize) -> Vec<f32>;
    fn run_at(&mut self, blocks: usize, timeline: impl FnMut(usize) -> Option<f64>) -> Vec<f32>;
}

impl Run for Engine {
    /// `blocks` blocks alone; the left output.
    fn run(&mut self, blocks: usize) -> Vec<f32> {
        self.run_at(blocks, |_| None)
    }

    /// `blocks` blocks with the recorder's timeline at each block's start.
    fn run_at(
        &mut self,
        blocks: usize,
        mut timeline: impl FnMut(usize) -> Option<f64>,
    ) -> Vec<f32> {
        let mut out = Vec::with_capacity(blocks * BLOCK);
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        for b in 0..blocks {
            let t = timeline(b);
            assert_no_alloc(|| self.process(std::iter::empty(), t, &mut l, &mut r));
            out.extend_from_slice(&l);
        }
        out
    }
}

/// Frames where a click of instrument `i` sounds (its height alone; pan centre gives
/// the level `pan_gains(0)`).
fn hits(out: &[f32], i: usize) -> Vec<usize> {
    let (g, _) = dsp::pan_gains(0.0);
    let want = 0.01 * (i + 1) as f32 * g;
    out.iter()
        .enumerate()
        .filter(|(_, v)| (**v - want).abs() < 1e-5)
        .map(|(k, _)| k)
        .collect()
}

fn latency() -> usize {
    dsp::Limiter::new(FS).latency()
}

fn four_on_the_floor() -> [Pattern; PATTERNS] {
    let mut bank = [Pattern::default(); PATTERNS];
    for k in [0, 4, 8, 12] {
        bank[0].set(0, k, 127);
    }
    bank[0].set(1, 2, 127);
    bank
}

#[test]
fn plays_alone_to_the_sample() {
    let (mut e, mut r) = rig(four_on_the_floor());
    r.send(Command::Play(true));
    let out = e.run(16 * STEP / BLOCK);
    let l = latency();
    assert_eq!(
        hits(&out, 0),
        vec![l, 4 * STEP + l, 8 * STEP + l, 12 * STEP + l]
    );
    assert_eq!(hits(&out, 1), vec![2 * STEP + l]);
    r.poll();
    assert_eq!(r.last.clocking, Clocking::Free);
    // Stopping stops it.
    r.send(Command::Play(false));
    let out = e.run(20 * STEP / BLOCK);
    assert!(hits(&out, 0).is_empty());
}

#[test]
fn swing_delays_the_off_beats() {
    let mut bank = [Pattern::default(); PATTERNS];
    bank[0].swing = 75.0;
    for k in 0..4 {
        bank[0].set(4, k, 127);
    }
    let (mut e, mut r) = rig(bank);
    r.send(Command::Play(true));
    let out = e.run(4 * STEP / BLOCK + 2);
    let l = latency();
    assert_eq!(
        hits(&out, 4),
        vec![l, STEP * 3 / 2 + l, 2 * STEP + l, STEP * 7 / 2 + l]
    );
}

#[test]
fn follows_the_recorders_timeline_and_bars() {
    let (mut e, mut r) = rig(four_on_the_floor());
    r.send(Command::Session(Some(Grid {
        bpm: 120.0,
        beats_per_bar: 4,
        origin: 0,
    })));
    r.send(Command::Play(true));
    // Nothing while the recorder is stopped.
    let out = e.run(40);
    assert!(hits(&out, 0).is_empty());
    // The recorder plays from the middle of bar 3 (timeline frame 2.5 bars), the drums
    // join in on its grid: the kick lands on its beats and the snare on the 3rd sixteenth.
    // (A step less than 30 ms before the start would still sound, late.)
    let bar = 16 * STEP;
    let from = 2 * bar + 8 * STEP + 2000;
    let out = e.run_at(20 * STEP / BLOCK, |b| Some((from + b * BLOCK) as f64));
    let on_timeline = |f: usize| from + f;
    let kicks: Vec<usize> = hits(&out, 0).into_iter().map(on_timeline).collect();
    let next_beat = 2 * bar + 12 * STEP;
    let beats: Vec<usize> = (0..5).map(|k| next_beat + k * 4 * STEP).collect();
    assert_eq!(kicks, beats);
    let snares: Vec<usize> = hits(&out, 1).into_iter().map(on_timeline).collect();
    assert_eq!(snares, vec![3 * bar + 2 * STEP]);
    r.poll();
    assert_eq!(r.last.clocking, Clocking::Recorder);
    // The recorder stops: so do the drums.
    let out = e.run(40);
    assert!(hits(&out, 0).is_empty());
}

#[test]
fn a_jump_on_the_timeline_does_not_play_the_steps_between() {
    let (mut e, mut r) = rig(four_on_the_floor());
    r.send(Command::Session(Some(Grid {
        bpm: 120.0,
        beats_per_bar: 4,
        origin: 0,
    })));
    r.send(Command::Play(true));
    let jump_at = 10;
    let out = e.run_at(40, |b| {
        let base = if b < jump_at {
            2000
        } else {
            16 * STEP * 10 - 3 * BLOCK
        };
        let rel = if b < jump_at { b } else { b - jump_at };
        Some((base + rel * BLOCK) as f64)
    });
    // One kick: the downbeat of bar 11, at its place after the jump.
    let kicks = hits(&out, 0);
    assert_eq!(kicks, vec![jump_at * BLOCK + 3 * BLOCK]);
}

#[test]
fn pads_record_into_the_pattern_without_double_hits() {
    let (mut e, mut r) = rig([Pattern::default(); PATTERNS]);
    r.send(Command::Play(true));
    r.send(Command::Record(true));
    let (mut l, mut rr) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut out = Vec::new();
    // A pad (snare, LPD8 pad 2) a little before step 4, and step 4 comes in later blocks.
    let hit_frame = 4 * STEP - 300;
    for b in 0..(8 * STEP / BLOCK) {
        let start = b * BLOCK;
        let note = [0x90u8, 37, 127];
        let event = (start..start + BLOCK)
            .contains(&hit_frame)
            .then(|| (hit_frame - start, &note[..]));
        assert_no_alloc(|| e.process(event.into_iter(), None, &mut l, &mut rr));
        out.extend_from_slice(&l);
    }
    // Heard once, when struck.
    assert_eq!(hits(&out, 1), vec![hit_frame + latency()]);
    let reports = r.poll();
    assert!(reports.contains(&Report::Recorded {
        pattern: 0,
        instrument: 1,
        step: 4,
        velocity: 127
    }));
    // The next time round the pattern plays it on the step.
    let out = e.run(16 * STEP / BLOCK);
    let at = hits(&out, 1);
    assert_eq!(at.len(), 1);
    let offset = 8 * STEP / BLOCK * BLOCK;
    assert_eq!(offset + at[0], 16 * STEP + 4 * STEP + latency());
}

#[test]
fn a_queued_pattern_starts_when_the_current_one_ends() {
    let mut bank = four_on_the_floor();
    bank[1].set(2, 0, 127);
    let (mut e, mut r) = rig(bank);
    r.send(Command::Play(true));
    e.run(4);
    r.send(Command::Select(1));
    // The window reads the status as it goes (the queue holds a fraction of a second).
    let mut out = Vec::new();
    for _ in 0..17 * STEP / BLOCK / 50 + 1 {
        out.extend(e.run(50));
        r.poll();
    }
    assert_eq!(hits(&out, 2), vec![16 * STEP + latency() - 4 * BLOCK]);
    assert_eq!(hits(&out, 0).len(), 3, "the rest of pattern A first");
    assert_eq!((r.last.pattern, r.last.queued), (1, None));
}

#[test]
fn closed_hat_chokes_the_open_one_and_mute_and_solo_work() {
    let (mut e, mut r) = rig([Pattern::default(); PATTERNS]);
    // A long open hat and a closed hat in one group.
    r.send(Command::Sound(
        5,
        Some(Box::new(Sample::mono(vec![0.5; 20_000]))),
        Some(1),
    ));
    r.send(Command::Sound(
        4,
        Some(Box::new(Sample::mono(vec![0.0; 10]))),
        Some(1),
    ));
    r.send(Command::Hit(5, 127));
    let out = e.run(8);
    assert!(out[BLOCK * 7] > 0.3);
    r.send(Command::Hit(4, 127));
    let out = e.run(8);
    assert!(out[BLOCK * 7].abs() < 1e-6, "the open hat was cut");
    // Mute and solo.
    r.send(Command::Voicing(
        0,
        Voicing {
            mute: true,
            ..Voicing::default()
        },
    ));
    r.send(Command::Hit(0, 127));
    r.send(Command::Hit(1, 127));
    let out = e.run(4);
    assert!(hits(&out, 0).is_empty());
    assert_eq!(hits(&out, 1).len(), 1);
    r.send(Command::Voicing(
        2,
        Voicing {
            solo: true,
            ..Voicing::default()
        },
    ));
    r.send(Command::Hit(1, 127));
    r.send(Command::Hit(2, 127));
    let out = e.run(4);
    assert!(hits(&out, 1).is_empty());
    assert_eq!(hits(&out, 2).len(), 1);
}

#[test]
fn tuning_and_decay_change_the_sound() {
    let (mut e, mut r) = rig([Pattern::default(); PATTERNS]);
    let ramp: Vec<f32> = (0..4800).map(|k| 0.1 + k as f32 * 1e-5).collect();
    r.send(Command::Sound(3, Some(Box::new(Sample::mono(ramp))), None));
    r.send(Command::Voicing(
        3,
        Voicing {
            tune: 12.0,
            ..Voicing::default()
        },
    ));
    r.send(Command::Hit(3, 127));
    let out = e.run(40);
    let l = latency();
    let (g, _) = dsp::pan_gains(0.0);
    // An octave up plays twice as fast: half as long.
    let len = out.iter().filter(|v| v.abs() > 1e-6).count();
    assert!((2398..=2401).contains(&len), "{len}");
    assert!((out[l + 100] - (0.1 + 200.0 * 1e-5) * g).abs() < 1e-5);
    // A short decay: the sound is gone long before its end.
    r.send(Command::Voicing(
        3,
        Voicing {
            decay: 0.1,
            ..Voicing::default()
        },
    ));
    r.send(Command::Hit(3, 127));
    let out = e.run(40);
    let loud = out.iter().filter(|v| v.abs() > 1e-3 * 0.1).count();
    assert!(loud < 600, "{loud}");
}
