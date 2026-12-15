//! MIDI from the pads: messages decoded from one JACK event, and which note is which
//! instrument ([`PadMap`]).
//!
//! The AKAI LPD8 sends notes 36-43 from its eight pads; its program 1 sends them on
//! channel 1 and program 2 on channel 2 (set so in Akai's editor, as for the looper), so
//! program 1 plays instruments 1-8 and program 2 instruments 9-16. Drum notes of General
//! MIDI on channel 10 also work (keyboards with a drum mode, other programs).

use serde::{Deserialize, Serialize};

use crate::kit::INSTRUMENTS;

/// Controller "all sound off".
const ALL_SOUND_OFF: u8 = 120;
/// Controller "all notes off".
const ALL_NOTES_OFF: u8 = 123;

/// A decoded message (the ones the drum machine uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiMessage {
    /// A pad struck. Channel 0-based.
    NoteOn {
        /// Channel, 0..=15.
        channel: u8,
        /// Note number.
        note: u8,
        /// 1..=127.
        velocity: u8,
    },
    /// Controller change.
    Control {
        /// Channel, 0..=15.
        channel: u8,
        /// Controller number.
        controller: u8,
        /// 0..=127.
        value: u8,
    },
    /// "All sound off" or "all notes off".
    AllOff,
}

impl MidiMessage {
    /// Decodes one event; `None` for note-offs, system, malformed or other messages.
    pub fn parse(bytes: &[u8]) -> Option<MidiMessage> {
        let (&status, data) = bytes.split_first()?;
        if !(0x80..0xF0).contains(&status) || data.iter().any(|&b| b >= 0x80) {
            return None;
        }
        let channel = status & 0x0F;
        let (a, b) = (*data.first()?, data.get(1).copied());
        match status & 0xF0 {
            0x90 => match b? {
                0 => None,
                velocity => Some(MidiMessage::NoteOn {
                    channel,
                    note: a,
                    velocity,
                }),
            },
            0xB0 => match (a, b?) {
                (ALL_SOUND_OFF | ALL_NOTES_OFF, _) => Some(MidiMessage::AllOff),
                (controller, value) => Some(MidiMessage::Control {
                    channel,
                    controller,
                    value,
                }),
            },
            _ => None,
        }
    }
}

/// General MIDI channel of drums (channel 10), 0-based.
pub const GM_CHANNEL: u8 = 9;

/// General MIDI drum notes for each built-in instrument.
const GM_NOTES: [&[u8]; INSTRUMENTS] = [
    &[35, 36],     // kick
    &[38, 40],     // snare
    &[39],         // clap
    &[37],         // rim
    &[42, 44],     // closed (and pedal) hi-hat
    &[46],         // open hi-hat
    &[41, 43],     // low toms
    &[45, 47],     // middle toms
    &[48, 50],     // high toms
    &[49, 57, 55], // crash, splash
    &[51, 59, 53], // ride, ride bell
    &[56],         // cowbell
    &[75],         // claves
    &[70, 69, 82], // maracas, cabasa, shaker
    &[62, 63, 64], // congas
    &[54],         // tambourine
];

/// Which note on which channel strikes which instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PadMap {
    /// The pads' notes (pad 1 first), LPD8: 36-43.
    pub notes: [u8; 8],
    /// Channel (1-based, as in Akai's editor) of the pads for instruments 1-8; the next
    /// channel plays 9-16.
    pub channel: u8,
    /// Also take General MIDI drum notes on channel 10.
    pub general_midi: bool,
}

impl Default for PadMap {
    fn default() -> Self {
        PadMap {
            notes: [36, 37, 38, 39, 40, 41, 42, 43],
            channel: 1,
            general_midi: true,
        }
    }
}

impl PadMap {
    /// The instrument a note-on strikes (`channel` 0-based).
    pub fn instrument(&self, channel: u8, note: u8) -> Option<usize> {
        let first = self.channel.clamp(1, 16) - 1;
        if channel == first || channel == first + 1 {
            if let Some(pad) = self.notes.iter().position(|&n| n == note) {
                return Some(pad + 8 * (channel - first) as usize);
            }
        }
        if self.general_midi && channel == GM_CHANNEL {
            return GM_NOTES.iter().position(|ns| ns.contains(&note));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_only_what_it_uses() {
        assert_eq!(
            MidiMessage::parse(&[0x91, 36, 100]),
            Some(MidiMessage::NoteOn {
                channel: 1,
                note: 36,
                velocity: 100
            })
        );
        assert_eq!(MidiMessage::parse(&[0x90, 36, 0]), None);
        assert_eq!(MidiMessage::parse(&[0x80, 36, 0]), None);
        assert_eq!(
            MidiMessage::parse(&[0xB0, 123, 0]),
            Some(MidiMessage::AllOff)
        );
        assert_eq!(MidiMessage::parse(&[0x90, 200, 100]), None);
        assert_eq!(MidiMessage::parse(&[0x90]), None);
        assert_eq!(MidiMessage::parse(&[0xF8]), None);
        assert_eq!(MidiMessage::parse(&[]), None);
    }

    #[test]
    fn lpd8_programs_and_general_midi() {
        let m = PadMap::default();
        assert_eq!(m.instrument(0, 36), Some(0));
        assert_eq!(m.instrument(0, 43), Some(7));
        assert_eq!(m.instrument(1, 36), Some(8));
        assert_eq!(m.instrument(1, 43), Some(15));
        assert_eq!(m.instrument(2, 36), None);
        assert_eq!(m.instrument(0, 44), None);
        assert_eq!(m.instrument(GM_CHANNEL, 38), Some(1));
        assert_eq!(m.instrument(GM_CHANNEL, 46), Some(5));
        assert_eq!(m.instrument(GM_CHANNEL, 49), Some(9));
        let off = PadMap {
            general_midi: false,
            channel: 16,
            ..PadMap::default()
        };
        assert_eq!(off.instrument(GM_CHANNEL, 38), None);
        assert_eq!(off.instrument(15, 37), Some(1));
    }
}
