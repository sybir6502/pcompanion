//! Kits: sixteen instruments, each a sound plus how it is played ([`Voicing`]). The
//! built-in kit is synthesized ([`crate::sound`]); other kits are folders of WAV files
//! with an optional `kit.json` that names the instruments, the author and the licence:
//!
//! ```json
//! {
//!   "name": "Moja perkusja",
//!   "author": "…",
//!   "license": "CC0 1.0",
//!   "source": "https://…",
//!   "instruments": [
//!     { "name": "Stopa", "file": "kick.wav" },
//!     { "name": "Hi-hat zamknięty", "file": "hh_closed.wav", "choke": 1 },
//!     { "name": "Hi-hat otwarty", "file": "hh_open.wav", "choke": 1 }
//!   ]
//! }
//! ```
//!
//! Without `kit.json` the files are placed by their names (`kick`, `snare`, `hat`...),
//! the rest in alphabetical order. Files are converted to the engine's sample rate
//! when loaded (outside the audio thread).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::sound::{DRUMS, Sample, built_in};

/// Instruments in a kit (and rows of a pattern).
pub const INSTRUMENTS: usize = 16;
/// Range of an instrument's level, dB.
pub const LEVEL_DB: (f32, f32) = (-40.0, 6.0);
/// Range of an instrument's tuning, semitones.
pub const TUNE: (f32, f32) = (-24.0, 24.0);
/// Shortest decay (a fraction of the sound's length).
pub const MIN_DECAY: f32 = 0.05;
/// Longest WAV file read, seconds (longer ones are cut).
const MAX_SECONDS: f32 = 20.0;

/// How an instrument is played: what the window sets for it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Voicing {
    /// Level, dB ([`LEVEL_DB`]).
    pub level_db: f32,
    /// Pan, −1 (left) to 1 (right).
    pub pan: f32,
    /// Pitch, semitones ([`TUNE`]); the sound plays faster or slower, as on a sampler.
    pub tune: f32,
    /// How much of the sound rings, [`MIN_DECAY`]..=1 (1: all of it).
    pub decay: f32,
    /// Send to the reverb, 0..=1.
    pub reverb: f32,
    /// Silent.
    pub mute: bool,
    /// Only the soloed instruments sound (when any is soloed).
    pub solo: bool,
}

impl Default for Voicing {
    fn default() -> Self {
        Voicing {
            level_db: 0.0,
            pan: 0.0,
            tune: 0.0,
            decay: 1.0,
            reverb: 0.0,
            mute: false,
            solo: false,
        }
    }
}

/// `v` within `lo..=hi`; `def` when not a number.
pub(crate) fn fix(v: f32, def: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { def }
}

impl Voicing {
    /// Every value in range.
    pub fn clamped(&self) -> Voicing {
        Voicing {
            level_db: fix(self.level_db, 0.0, LEVEL_DB.0, LEVEL_DB.1),
            pan: fix(self.pan, 0.0, -1.0, 1.0),
            tune: fix(self.tune, 0.0, TUNE.0, TUNE.1),
            decay: fix(self.decay, 1.0, MIN_DECAY, 1.0),
            reverb: fix(self.reverb, 0.0, 0.0, 1.0),
            ..*self
        }
    }
}

/// A kit's description, as in `kit.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KitInfo {
    /// Name shown in the window.
    pub name: String,
    /// Who made the sounds.
    pub author: String,
    /// Their licence.
    pub license: String,
    /// Where they come from (a web page).
    pub source: String,
    /// The instruments, in pad order (up to [`INSTRUMENTS`]).
    pub instruments: Vec<InstrumentInfo>,
}

/// One instrument of `kit.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstrumentInfo {
    /// Name shown in the window.
    pub name: String,
    /// WAV file, relative to the kit's folder (empty: a silent slot).
    pub file: String,
    /// Instruments with the same group cut each other off (hi-hats).
    pub choke: Option<u8>,
}

/// A kit ready to play: the sounds at the engine's sample rate.
#[derive(Clone, Debug, Default)]
pub struct Kit {
    /// Description (for the built-in kit: its name).
    pub info: KitInfo,
    /// Where it was read from (`None`: the built-in kit).
    pub dir: Option<PathBuf>,
    /// Instrument names.
    pub names: Vec<String>,
    /// Sounds (`None`: silent slot).
    pub samples: Vec<Option<Sample>>,
    /// Choke groups.
    pub choke: [Option<u8>; INSTRUMENTS],
    /// Files that could not be read, with the reason.
    pub problems: Vec<String>,
}

/// Name of the built-in kit.
pub const BUILT_IN: &str = "Wbudowany (analogowy)";

impl Kit {
    /// The synthesized kit.
    pub fn built_in(sample_rate: u32) -> Kit {
        let mut choke = [None; INSTRUMENTS];
        for (c, d) in choke.iter_mut().zip(DRUMS) {
            *c = d.choke_group();
        }
        Kit {
            info: KitInfo {
                name: BUILT_IN.into(),
                author: "pcompanion".into(),
                license: "MIT (dźwięki syntezowane w programie)".into(),
                ..KitInfo::default()
            },
            dir: None,
            names: DRUMS.iter().map(|d| d.name().to_string()).collect(),
            samples: DRUMS
                .iter()
                .map(|&d| Some(built_in(d, sample_rate)))
                .collect(),
            choke,
            problems: Vec::new(),
        }
    }

    /// Reads the kit in `dir` (see the module docs). Fails only when nothing could be
    /// read; single bad files are listed in `problems`.
    pub fn load(dir: &Path, sample_rate: u32) -> Result<Kit> {
        let json = dir.join("kit.json");
        let mut info = if json.exists() {
            let text = std::fs::read_to_string(&json)
                .with_context(|| format!("nie można odczytać {}", json.display()))?;
            serde_json::from_str::<KitInfo>(&text)
                .with_context(|| format!("błąd w {}", json.display()))?
        } else {
            guess(dir)
        };
        if info.name.is_empty() {
            info.name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        info.instruments.truncate(INSTRUMENTS);
        let mut kit = Kit {
            dir: Some(dir.to_path_buf()),
            ..Kit::default()
        };
        for (k, inst) in info.instruments.iter().enumerate() {
            kit.choke[k] = inst.choke;
            let name = if inst.name.is_empty() {
                stem(Path::new(&inst.file))
            } else {
                inst.name.clone()
            };
            kit.names.push(name);
            if inst.file.is_empty() {
                kit.samples.push(None);
                continue;
            }
            let path = dir.join(&inst.file);
            match read_wav(&path, sample_rate) {
                Ok(s) => kit.samples.push(Some(s)),
                Err(e) => {
                    kit.problems.push(format!("{}: {e:#}", inst.file));
                    kit.samples.push(None);
                }
            }
        }
        while kit.names.len() < INSTRUMENTS {
            kit.names.push(String::new());
            kit.samples.push(None);
        }
        if kit.samples.iter().all(Option::is_none) {
            return Err(anyhow!(
                "w zestawie {} nie ma żadnego dźwięku{}",
                dir.display(),
                kit.problems
                    .first()
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default()
            ));
        }
        kit.info = info;
        Ok(kit)
    }
}

/// Where the user's kits live: `~/.local/share/pcompanion/kits`.
pub fn kits_dir() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("pcompanion").join("kits"))
}

/// Kit folders in `dir` (those with WAV files or `kit.json`), sorted by name.
pub fn list_kits(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && (p.join("kit.json").exists() || !wavs(p).is_empty()))
        .collect();
    out.sort();
    out
}

/// WAV files directly in `dir`, sorted.
fn wavs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
        .collect();
    out.sort();
    out
}

fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Words in file names that tell which built-in slot a sound belongs to (checked in this
/// order: "open hat" before "hat").
const KEYWORDS: [(usize, &[&str]); 16] = [
    (5, &["open", "ohh", "oh_", "otw"]),
    (4, &["hat", "hh", "chh"]),
    (0, &["kick", "bd", "bass", "stopa"]),
    (3, &["rim", "side", "stick"]),
    (1, &["snare", "sd", "werbel"]),
    (2, &["clap", "cp", "klask"]),
    (6, &["lowtom", "low_tom", "tom_low", "lt", "floor"]),
    (8, &["hightom", "high_tom", "tom_high", "ht"]),
    (7, &["tom", "mt"]),
    (9, &["crash", "cymbal", "cy"]),
    (10, &["ride", "rd"]),
    (11, &["cow", "bell"]),
    (12, &["clave", "cl"]),
    (13, &["shak", "maraca", "ma"]),
    (14, &["conga", "bongo", "cg", "perc"]),
    (15, &["tamb", "tb"]),
];

/// A description for a folder without `kit.json`: files placed by their names.
pub fn guess(dir: &Path) -> KitInfo {
    let mut slots: Vec<Option<PathBuf>> = vec![None; INSTRUMENTS];
    let mut rest = Vec::new();
    for path in wavs(dir) {
        let name = stem(&path).to_lowercase();
        let words: Vec<&str> = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let hit = |key: &&str| {
            // Two letters must be a whole word ("bd", "bd2"), three may start or end one
            // ("hihat"), longer ones may be anywhere.
            let bare = |w: &&str| w.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
            match key.len() {
                0..=2 => words.iter().any(|w| bare(w) == *key),
                3 => words
                    .iter()
                    .any(|w| w.starts_with(key) || bare(w).ends_with(key)),
                _ => name.contains(key),
            }
        };
        let slot = KEYWORDS
            .iter()
            .find(|(slot, keys)| slots[*slot].is_none() && keys.iter().any(hit))
            .map(|(slot, _)| *slot);
        match slot {
            Some(s) => slots[s] = Some(path),
            None => rest.push(path),
        }
    }
    let mut rest = rest.into_iter();
    for slot in slots.iter_mut() {
        if slot.is_none() {
            *slot = rest.next();
        }
    }
    let mut info = KitInfo::default();
    for (k, slot) in slots.into_iter().enumerate() {
        let (name, file) = match slot {
            Some(p) => (
                stem(&p),
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        };
        info.instruments.push(InstrumentInfo {
            name,
            file,
            choke: matches!(k, 4 | 5).then_some(1),
        });
    }
    while info.instruments.last().is_some_and(|i| i.file.is_empty()) {
        info.instruments.pop();
    }
    info
}

/// Reads a WAV file (mono or stereo; more channels are mixed to two) at `sample_rate`.
pub fn read_wav(path: &Path, sample_rate: u32) -> Result<Sample> {
    let mut reader = hound::WavReader::open(path)
        .with_context(|| format!("nie można otworzyć {}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;
    let max = (MAX_SECONDS * spec.sample_rate as f32) as usize * channels;
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .take(max)
            .collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            reader
                .samples::<i32>()
                .take(max)
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };
    let fix = |v: f32| {
        if v.is_finite() {
            v.clamp(-4.0, 4.0)
        } else {
            0.0
        }
    };
    let (left, right): (Vec<f32>, Vec<f32>) = if channels == 1 {
        (interleaved.iter().map(|&v| fix(v)).collect(), Vec::new())
    } else {
        // Odd channels to the left, even to the right.
        interleaved
            .chunks_exact(channels)
            .map(|f| {
                let (mut l, mut r) = (0.0, 0.0);
                for (c, &v) in f.iter().enumerate() {
                    if c % 2 == 0 { l += fix(v) } else { r += fix(v) }
                }
                let n = channels as f32 / 2.0;
                (l / n.ceil(), r / n.floor().max(1.0))
            })
            .unzip()
    };
    if left.is_empty() {
        return Err(anyhow!("plik {} jest pusty", path.display()));
    }
    let left = resample(&left, spec.sample_rate, sample_rate)?;
    if right.is_empty() {
        Ok(Sample::mono(left))
    } else {
        let right = resample(&right, spec.sample_rate, sample_rate)?;
        Ok(Sample::stereo(left, right))
    }
}

/// `data` at `from` Hz converted to `to` Hz.
pub fn resample(data: &[f32], from: u32, to: u32) -> Result<Vec<f32>> {
    use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
    use rubato::{Fft, FixedSync, Resampler};
    if data.is_empty() || from == to || from == 0 || to == 0 {
        return Ok(data.to_vec());
    }
    let err = |e: &dyn std::fmt::Debug| anyhow!("zmiana częstotliwości próbkowania: {e:?}");
    let mut resampler = Fft::<f32>::new(from as usize, to as usize, 1024, 1, FixedSync::Input)
        .map_err(|e| err(&e))?;
    let input = vec![data.to_vec()];
    let in_len = data.len();
    let out_len = resampler.process_all_needed_output_len(in_len);
    let mut output = vec![vec![0.0f32; out_len]];
    let input_adapter = SequentialSliceOfVecs::new(&input, 1, in_len).map_err(|e| err(&e))?;
    let mut output_adapter =
        SequentialSliceOfVecs::new_mut(&mut output, 1, out_len).map_err(|e| err(&e))?;
    let (_, produced) = resampler
        .process_all_into_buffer(&input_adapter, &mut output_adapter, in_len, None)
        .map_err(|e| err(&e))?;
    let mut out = output.swap_remove(0);
    out.truncate(produced);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, channels: u16, rate: u32, frames: usize) {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for k in 0..frames {
            for c in 0..channels {
                let v = if c == 0 { 0.5 } else { -0.25 };
                let v = v * (1.0 - k as f32 / frames as f32);
                w.write_sample((v * 32767.0) as i16).unwrap();
            }
        }
        w.finalize().unwrap();
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pcompanion-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_folder_without_description_is_placed_by_file_names() {
        let dir = temp("guess");
        for f in [
            "Kick 01.wav",
            "snare.wav",
            "HH_open.wav",
            "hihat-closed.wav",
            "zzz.wav",
        ] {
            write(&dir.join(f), 1, 44_100, 4410);
        }
        std::fs::write(dir.join("readme.txt"), "CC0").unwrap();
        let info = guess(&dir);
        let file = |k: usize| info.instruments[k].file.as_str();
        assert_eq!(file(0), "Kick 01.wav");
        assert_eq!(file(1), "snare.wav");
        assert_eq!(file(4), "hihat-closed.wav");
        assert_eq!(file(5), "HH_open.wav");
        assert_eq!(file(2), "zzz.wav", "the rest fill the gaps in order");
        assert_eq!(info.instruments[4].choke, Some(1));
        // Loaded at another rate, stereo kept, the hi-hats in one group.
        let kit = Kit::load(&dir, 48_000).unwrap();
        assert_eq!(kit.info.name, dir.file_name().unwrap().to_string_lossy());
        let kick = kit.samples[0].as_ref().unwrap();
        assert!((kick.len() as i64 - 4800).abs() <= 2, "{}", kick.len());
        // (The jump at the start rings a little after resampling.)
        assert!((kick.peak() - 0.5).abs() < 0.06, "{}", kick.peak());
        assert_eq!(kit.names.len(), INSTRUMENTS);
        assert_eq!(kit.choke[5], Some(1));
        assert_eq!(list_kits(dir.parent().unwrap()).contains(&dir), true);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn kit_json_names_the_sounds_and_bad_files_are_reported() {
        let dir = temp("json");
        write(&dir.join("a.wav"), 2, 48_000, 1000);
        std::fs::write(dir.join("b.wav"), "to nie jest wav").unwrap();
        let info = KitInfo {
            name: "Próba".into(),
            license: "CC0 1.0".into(),
            instruments: vec![
                InstrumentInfo {
                    name: "Bęben".into(),
                    file: "a.wav".into(),
                    choke: None,
                },
                InstrumentInfo {
                    name: "Zepsuty".into(),
                    file: "b.wav".into(),
                    choke: Some(2),
                },
            ],
            ..KitInfo::default()
        };
        std::fs::write(dir.join("kit.json"), serde_json::to_string(&info).unwrap()).unwrap();
        let kit = Kit::load(&dir, 48_000).unwrap();
        assert_eq!(kit.info.name, "Próba");
        assert_eq!(kit.names[0], "Bęben");
        let a = kit.samples[0].as_ref().unwrap();
        assert!(a.is_stereo() && a.len() == 1000);
        assert!(kit.samples[1].is_none());
        assert_eq!(kit.problems.len(), 1);
        assert_eq!(kit.choke[1], Some(2));
        // Nothing playable at all is an error.
        std::fs::remove_file(dir.join("a.wav")).unwrap();
        assert!(Kit::load(&dir, 48_000).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_built_in_kit_is_complete() {
        let kit = Kit::built_in(48_000);
        assert_eq!(kit.samples.len(), INSTRUMENTS);
        assert!(kit.samples.iter().all(Option::is_some));
        assert_eq!(kit.names[0], "Stopa");
        assert_eq!((kit.choke[4], kit.choke[5]), (Some(1), Some(1)));
    }
}
