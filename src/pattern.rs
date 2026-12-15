//! Patterns: a grid of steps (columns) for each instrument (rows), as on the classic step
//! sequencers. A step holds a velocity (0: off). A pattern loops; the patterns of a song
//! are the bank's slots A-H.
//!
//! Patterns travel to the audio thread by value, so they are plain arrays.

use serde::{Deserialize, Serialize};

use crate::kit::{INSTRUMENTS, fix};

/// Most steps in a pattern (4 bars of sixteenths).
pub const MAX_STEPS: usize = 64;
/// Patterns in the bank (A-H).
pub const PATTERNS: usize = 8;
/// Velocities of a step set by clicking: soft, normal and accent.
pub const SOFT: u8 = 64;
/// See [`SOFT`].
pub const NORMAL: u8 = 100;
/// See [`SOFT`].
pub const ACCENT: u8 = 127;
/// Swing range, %: 50 is straight, 66 a triplet feel, 75 a dotted one.
pub const SWING: (f32, f32) = (50.0, 75.0);

/// Steps in a beat: sixteenths, triplet eighths or eighths.
pub const RESOLUTIONS: [u8; 3] = [4, 3, 2];

/// One pattern.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pattern {
    /// Steps before it loops, 1..=[`MAX_STEPS`].
    pub length: u8,
    /// Steps in a beat (a quarter note), one of [`RESOLUTIONS`].
    pub steps_per_beat: u8,
    /// Swing, % ([`SWING`]): every second step comes later.
    pub swing: f32,
    /// Velocity of each step of each instrument (0: off).
    pub notes: [[u8; MAX_STEPS]; INSTRUMENTS],
}

impl Default for Pattern {
    /// One bar of sixteenths, empty.
    fn default() -> Self {
        Pattern {
            length: 16,
            steps_per_beat: 4,
            swing: 50.0,
            notes: [[0; MAX_STEPS]; INSTRUMENTS],
        }
    }
}

impl Pattern {
    /// Every value in range.
    pub fn clamped(&self) -> Pattern {
        let mut p = *self;
        p.length = p.length.clamp(1, MAX_STEPS as u8);
        if !RESOLUTIONS.contains(&p.steps_per_beat) {
            p.steps_per_beat = 4;
        }
        p.swing = fix(p.swing, 50.0, SWING.0, SWING.1);
        for row in p.notes.iter_mut() {
            for v in row.iter_mut() {
                *v = (*v).min(127);
            }
        }
        p
    }

    /// Velocity of `instrument` at `step` (0 outside the pattern).
    pub fn get(&self, instrument: usize, step: usize) -> u8 {
        if step < self.length as usize {
            self.notes
                .get(instrument)
                .and_then(|r| r.get(step))
                .copied()
                .unwrap_or(0)
        } else {
            0
        }
    }

    /// Sets a step (ignored outside the grid).
    pub fn set(&mut self, instrument: usize, step: usize, velocity: u8) {
        if let Some(v) = self.notes.get_mut(instrument).and_then(|r| r.get_mut(step)) {
            *v = velocity.min(127);
        }
    }

    /// No step is on.
    pub fn is_empty(&self) -> bool {
        self.notes
            .iter()
            .all(|r| r[..self.length as usize].iter().all(|&v| v == 0))
    }

    /// Delay of the second step of each pair, as a fraction of a step.
    pub fn swing_delay(&self) -> f64 {
        ((self.swing.clamp(SWING.0, SWING.1) as f64 - 50.0) / 50.0).max(0.0)
    }

    /// Where step `n` (counted from the start of the grid) sounds, in steps: the swung
    /// steps come later.
    pub fn step_time(&self, n: i64) -> f64 {
        let d = if n.rem_euclid(2) == 1 {
            self.swing_delay()
        } else {
            0.0
        };
        n as f64 + d
    }

    /// The pattern made longer to `length` steps by repeating what it has (e.g. one bar
    /// copied into the second when it grows from 16 to 32 steps), or cut shorter.
    pub fn resized(&self, length: u8) -> Pattern {
        let length = length.clamp(1, MAX_STEPS as u8);
        let old = self.length.max(1) as usize;
        let mut p = *self;
        p.length = length;
        if length as usize > old {
            for row in p.notes.iter_mut() {
                for k in old..length as usize {
                    row[k] = row[k % old];
                }
            }
        }
        p
    }
}

/// A pattern as stored on disk: only its steps, row by row.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PatternFile {
    /// Steps.
    pub length: u8,
    /// Steps per beat.
    pub steps_per_beat: u8,
    /// Swing, %.
    pub swing: f32,
    /// Velocities of each instrument (trailing silence left out).
    pub rows: Vec<Vec<u8>>,
}

impl From<&Pattern> for PatternFile {
    fn from(p: &Pattern) -> Self {
        let rows = p
            .notes
            .iter()
            .map(|r| {
                let mut v = r[..p.length as usize].to_vec();
                while v.last() == Some(&0) {
                    v.pop();
                }
                v
            })
            .collect::<Vec<_>>();
        let mut rows = rows;
        while rows.last().is_some_and(Vec::is_empty) {
            rows.pop();
        }
        PatternFile {
            length: p.length,
            steps_per_beat: p.steps_per_beat,
            swing: p.swing,
            rows,
        }
    }
}

impl From<&PatternFile> for Pattern {
    fn from(f: &PatternFile) -> Self {
        let mut p = Pattern {
            length: f.length,
            steps_per_beat: f.steps_per_beat,
            swing: f.swing,
            ..Pattern::default()
        };
        for (row, src) in p.notes.iter_mut().zip(&f.rows) {
            for (v, s) in row.iter_mut().zip(src) {
                *v = *s;
            }
        }
        p.clamped()
    }
}

/// Patterns to start with: a few basic grooves to learn from (kick, snare, hats...).
pub fn starters() -> [Pattern; PATTERNS] {
    let mut bank = [Pattern::default(); PATTERNS];
    // Row numbers of the built-in kit.
    const KICK: usize = 0;
    const SNARE: usize = 1;
    const CLAP: usize = 2;
    const CHH: usize = 4;
    const OHH: usize = 5;
    const LOW: usize = 6;
    const MID: usize = 7;
    const HIGH: usize = 8;
    const CRASH: usize = 9;
    let put = |p: &mut Pattern, row: usize, steps: &str| {
        for (k, c) in steps.chars().filter(|c| !c.is_whitespace()).enumerate() {
            let v = match c {
                'X' => ACCENT,
                'x' => NORMAL,
                'o' => SOFT,
                _ => 0,
            };
            p.set(row, k, v);
        }
    };
    // A: rock beat.
    let a = &mut bank[0];
    put(a, KICK, "X... .... X.x. ....");
    put(a, SNARE, ".... X... .... X...");
    put(a, CHH, "x.o. x.o. x.o. x.o.");
    // B: disco / four on the floor with open hats on the off-beats.
    let b = &mut bank[1];
    put(b, KICK, "X... X... X... X...");
    put(b, CLAP, ".... x... .... x...");
    put(b, CHH, "o.x. o.x. o.x. o.x.");
    put(b, OHH, "..x. ..x. ..x. ..x.");
    // C: hip-hop with swing.
    let c = &mut bank[2];
    c.swing = 60.0;
    put(c, KICK, "X... ...x ..X. ....");
    put(c, SNARE, ".... X... .... X..o");
    put(c, CHH, "x.x. x.x. x.x. x.xo");
    // D: a fill on the toms ending on a crash (next pattern starts with it).
    let d = &mut bank[3];
    put(d, KICK, "X... .... .... ....");
    put(d, SNARE, "x.x. .... .... ..oo");
    put(d, HIGH, ".... x.x. .... ....");
    put(d, MID, ".... .... x.x. ....");
    put(d, LOW, ".... .... .... x.x.");
    put(d, CRASH, "X... .... .... ....");
    bank
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_set_get_and_stay_in_the_grid() {
        let mut p = Pattern::default();
        p.set(0, 0, 200);
        assert_eq!(p.get(0, 0), 127);
        p.set(16, 0, 100);
        p.set(0, 64, 100);
        assert_eq!(p.get(0, 20), 0);
        assert!(!p.is_empty());
        p.length = 8;
        p.set(1, 12, 100);
        assert_eq!(p.get(1, 12), 0, "a step past the length is silent");
    }

    #[test]
    fn swing_delays_every_second_step() {
        let mut p = Pattern::default();
        assert_eq!(p.step_time(1), 1.0);
        p.swing = 75.0;
        assert_eq!(p.step_time(0), 0.0);
        assert_eq!(p.step_time(1), 1.5);
        assert_eq!(p.step_time(-1), -0.5);
        p.swing = 66.0;
        assert!((p.step_time(3) - 3.32).abs() < 1e-6);
    }

    #[test]
    fn growing_repeats_and_files_round_trip() {
        let a = starters()[0];
        let long = a.resized(32);
        assert_eq!(long.length, 32);
        for r in 0..INSTRUMENTS {
            for k in 0..16 {
                assert_eq!(long.get(r, k + 16), a.get(r, k));
            }
        }
        let file = PatternFile::from(&long);
        assert!(file.rows.len() <= 5, "silent rows are left out");
        assert_eq!(Pattern::from(&file), long);
        // A broken file still gives a valid pattern.
        let bad = PatternFile {
            length: 200,
            steps_per_beat: 7,
            swing: f32::NAN,
            rows: vec![vec![255; 100]],
        };
        let p = Pattern::from(&bad);
        assert_eq!((p.length, p.steps_per_beat, p.swing), (64, 4, 50.0));
        assert_eq!(p.get(0, 0), 127);
    }
}
