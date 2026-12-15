//! What the program remembers between runs: the patterns, the kit and how each
//! instrument is played, the tempo, the headphone levels and the recorder joined last.
//! One JSON file, `~/.config/pcompanion/config.json`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use dsp::ReverbSettings;
use serde::{Deserialize, Serialize};

use crate::engine::{DEFAULT_TEMPO, TEMPO_RANGE};
use crate::kit::{INSTRUMENTS, Voicing, fix};
use crate::midi::PadMap;
use crate::pattern::{PATTERNS, Pattern, PatternFile, starters};

/// Smallest and largest sound buffer, frames.
pub const MIN_BUFFER: u32 = 32;
/// See [`MIN_BUFFER`].
pub const MAX_BUFFER: u32 = 1024;

/// Where the configuration lives: `~/.config/pcompanion`.
pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|base| base.join("pcompanion"))
}

/// Everything remembered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The player's name, shown in the recorder (empty: the computer's name).
    pub name: String,
    /// The recorder's project joined last: joined again by itself when it is found.
    pub last_session: Option<String>,
    /// Headphone levels: the monitor mix from the recorder and the drums, dB.
    pub mix_db: f32,
    /// See [`Config::mix_db`].
    pub self_db: f32,
    /// Sound buffer asked of PipeWire, frames.
    pub buffer: u32,
    /// Tempo when playing alone, BPM.
    pub tempo_bpm: f32,
    /// Play with the recorder's transport when joined.
    pub follow: bool,
    /// Kit folder (`None`: the built-in kit).
    pub kit: Option<PathBuf>,
    /// How each instrument is played.
    pub voicing: Vec<Voicing>,
    /// The bank A-H.
    pub patterns: Vec<PatternFile>,
    /// Slot selected.
    pub pattern: usize,
    /// Master level, dB.
    pub master_db: f32,
    /// Reverb settings and return level.
    pub reverb: ReverbSettings,
    /// See [`Config::reverb`].
    pub reverb_return: f32,
    /// The pads' notes.
    pub pads: PadMap,
}

impl Default for Config {
    fn default() -> Config {
        let mut voicing = vec![Voicing::default(); INSTRUMENTS];
        // A little room on the snare, clap and toms; the hats a bit to the side.
        for (i, v) in voicing.iter_mut().enumerate() {
            match i {
                1 | 2 => v.reverb = 0.25,
                4 | 5 => v.pan = 0.25,
                6 => v.pan = -0.3,
                8 => v.pan = 0.3,
                9 | 10 => v.reverb = 0.15,
                _ => {}
            }
        }
        Config {
            name: String::new(),
            last_session: None,
            mix_db: 0.0,
            self_db: 0.0,
            buffer: 128,
            tempo_bpm: DEFAULT_TEMPO,
            follow: true,
            kit: None,
            voicing,
            patterns: starters().iter().map(PatternFile::from).collect(),
            pattern: 0,
            master_db: 0.0,
            reverb: ReverbSettings {
                room_m: 12.0,
                time_s: 1.2,
                damping: 0.5,
            },
            reverb_return: 0.35,
            pads: PadMap::default(),
        }
    }
}

impl Config {
    /// Reads the configuration from `dir`; default when missing or unreadable.
    pub fn load(dir: &Path) -> Config {
        std::fs::read_to_string(dir.join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Config>(&t).ok())
            .map(|c| c.clamped())
            .unwrap_or_default()
    }

    /// Saves it in `dir` (written next to it and renamed: a crash never leaves half).
    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).with_context(|| format!("{dir:?}"))?;
        let path = dir.join("config.json");
        let tmp = dir.join("config.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("{tmp:?}"))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("{path:?}"))
    }

    /// Every value in range, and the lists at their lengths.
    pub fn clamped(&self) -> Config {
        let level = |db: f32| fix(db, 0.0, -60.0, 10.0);
        let mut voicing: Vec<Voicing> = self.voicing.iter().map(Voicing::clamped).collect();
        voicing.resize(INSTRUMENTS, Voicing::default());
        let mut patterns: Vec<PatternFile> = self
            .patterns
            .iter()
            .take(PATTERNS)
            .map(|f| PatternFile::from(&Pattern::from(f)))
            .collect();
        patterns.resize(PATTERNS, PatternFile::from(&Pattern::default()));
        Config {
            name: self.name.trim().chars().take(24).collect(),
            last_session: self.last_session.clone(),
            mix_db: level(self.mix_db),
            self_db: level(self.self_db),
            buffer: self
                .buffer
                .clamp(MIN_BUFFER, MAX_BUFFER)
                .next_power_of_two(),
            tempo_bpm: fix(self.tempo_bpm, DEFAULT_TEMPO, TEMPO_RANGE.0, TEMPO_RANGE.1),
            follow: self.follow,
            kit: self.kit.clone(),
            voicing,
            patterns,
            pattern: self.pattern.min(PATTERNS - 1),
            master_db: fix(self.master_db, 0.0, -60.0, 6.0),
            reverb: self.reverb.clamped(),
            reverb_return: fix(self.reverb_return, 0.35, 0.0, 1.0),
            pads: self.pads,
        }
    }

    /// The bank as patterns.
    pub fn bank(&self) -> [Pattern; PATTERNS] {
        let mut bank = [Pattern::default(); PATTERNS];
        for (p, f) in bank.iter_mut().zip(&self.patterns) {
            *p = Pattern::from(f);
        }
        bank
    }

    /// Stores the bank.
    pub fn set_bank(&mut self, bank: &[Pattern; PATTERNS]) {
        self.patterns = bank.iter().map(PatternFile::from).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_repair() {
        let dir = std::env::temp_dir().join(format!("pcompanion-config-{}", std::process::id()));
        let mut c = Config {
            tempo_bpm: 97.5,
            ..Config::default()
        };
        let mut bank = c.bank();
        bank[7].set(3, 5, 99);
        c.set_bank(&bank);
        c.save(&dir).unwrap();
        let back = Config::load(&dir);
        assert_eq!(back, c);
        assert_eq!(back.bank()[7].get(3, 5), 99);
        // A damaged file: values in range, lists at their lengths.
        let mut bad = c.clone();
        bad.tempo_bpm = f32::NAN;
        bad.buffer = 5000;
        bad.voicing.truncate(3);
        bad.patterns.truncate(2);
        bad.pattern = 40;
        let fixed = bad.clamped();
        assert_eq!(fixed.tempo_bpm, DEFAULT_TEMPO);
        assert_eq!(fixed.buffer, MAX_BUFFER);
        assert_eq!(
            (fixed.voicing.len(), fixed.patterns.len()),
            (INSTRUMENTS, PATTERNS)
        );
        assert_eq!(fixed.pattern, PATTERNS - 1);
        // Garbage gives the defaults.
        std::fs::write(dir.join("config.json"), "{ nie json").unwrap();
        assert_eq!(Config::load(&dir), Config::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
