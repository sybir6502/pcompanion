# pcompanion

**English** | [Polski](README.pl.md)

A drum machine with a step sequencer, in the style of classic drum machines: sixteen
instruments, patterns A–H on a step grid, accents and swing. It is a
[recorder](https://github.com/sybir6502/recorder) node on the LAN: it finds the recorder by
itself, plays at the session tempo and **in time with its timeline** (starting and stopping
together with recording), and the drum recording lands on the recorder's tracks exactly
where it was played. Without a recorder it plays on its own, at its own tempo.

Status: **prototype** (stage 11 in the recorder's `docs/ARCHITECTURE.md`).

The app's interface is in Polish; button names below are given in Polish with an English
translation.

## How it works (for beginners)

- **Instruments** are the rows of the grid: kick, snare, clap, rimshot, closed and open
  hi-hat, three toms, crash, ride, cowbell, claves, shaker, conga, tambourine.
- **Steps** are the columns: 16 sixteenth notes by default, i.e. one bar of 4/4. A clicked
  step lights up and the instrument plays at that point in the bar. The pattern loops.
- **Dynamics**: Shift+click gives an accent (loudest), right-click cycles between soft,
  normal and accent. A brighter colour means a louder step.
- **Swing**: every other step plays slightly later and the rhythm starts to "swing"
  (about 60–66 %).
- **Patterns A–H**: clicking shows a pattern and switches to it after the current one ends
  (with Shift, immediately), which is how you arrange a verse, chorus and fill. Right-click
  on a letter copies or clears the pattern. To start with, A–D contain example rhythms:
  rock, disco, hip-hop and a tom fill.
- **Overdubbing**: when the "Dogrywaj" (Overdub) button is on, pad hits during playback
  are written into the pattern, snapped to the nearest step.

## Pads and keys

| What | Action |
|---|---|
| AKAI LPD8, program 1 (channel 1), notes 36–43 | instruments 1–8 |
| AKAI LPD8, program 2 (channel 2) | instruments 9–16 |
| General MIDI drums on channel 10 | according to the GM map (36 kick, 38 snare, 42 hi-hat…) |
| `A S D F G H J K` | instruments 1–8 (`Shift` = accent) |
| `Z X C V B N M ,` | instruments 9–16 |
| `Space` | start/stop |
| click on an instrument name | play it and show its settings |

You can change the pads' channel and notes in the "Pady MIDI" (MIDI pads) panel. The app
suggests an unassigned note when a pad sends something else.

## Your own samples

Kits live in `~/.local/share/pcompanion/kits/` (the "Katalog zestawów" (Kits folder)
button). Each kit is a subfolder with WAV files (mono or stereo, any sample rate). Without
a description the app recognises instruments by file name (`kick`, `snare`, `hat`, `open`,
`tom`, `crash`…). A `kit.json` file lets you give names and record the licence:

```json
{
  "name": "My drums",
  "author": "…",
  "license": "CC0 1.0",
  "source": "https://…",
  "instruments": [
    { "name": "Kick", "file": "kick.wav" },
    { "name": "Snare", "file": "snare.wav" },
    { "name": "Closed hi-hat", "file": "hh_closed.wav", "choke": 1 },
    { "name": "Open hi-hat", "file": "hh_open.wav", "choke": 1 }
  ]
}
```

Instruments with the same `choke` cut each other off (the closed hi-hat silences the open
one). The author, licence and source are shown in the window. The built-in kit is
synthesised by the app (MIT), so it works without any files.

For each instrument you can set the volume, pan, tuning (in semitones, as in a sampler),
decay length and reverb send.

## With the recorder

After joining (the bar at the top, as in kcompanion) the drums play at the session tempo.
The "Graj z recorderem" (Play with recorder) button makes them start and stop together with
the recorder's playback or recording, in its bars (from any point on the timeline). For this
the recorder sends a Sync packet (protocol in the recorder's `docs/PROTOCOL.md`). An older
recorder without Sync provides only the tempo, so the drums then play on their own. With
"Play with recorder" off they also play on their own, at the session tempo.

## Running

```bash
sudo apt install libjack-jackd2-dev pipewire-jack
```

The recorder repository must sit next to this one (`../recorder`), because the `dsp` and
`netaudio` libraries come from there:

```bash
git clone https://github.com/sybir6502/recorder ../recorder
./install.sh
```

The script builds the app and adds it to the applications menu (with an icon). Without
installing: `cargo run --release`. Options: `--no-connect` leaves the JACK ports
unconnected, `--headless` plays from the pads without a window (Enter quits).

You can listen to the built-in kit without JACK and without a window:

```bash
cargo run --release --example render -- patterns.wav 100
```

Licence: MIT.
