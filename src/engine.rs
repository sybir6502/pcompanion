//! The audio side: voices playing the kit's sounds, the step sequencer and the mix, with
//! its remote control for the window. [`Engine::process`] is what the JACK callback calls.
//!
//! Time. The sequencer counts beats. Alone it runs from its own Play button at the tempo
//! set in the window (or the session's tempo). Following the recorder, it is told every
//! block where the recorder's timeline is (`timeline`, frames, from the Sync message and
//! the monitor mix being played - see `audio.rs`) and computes the beat from the session's
//! tempo and grid, so the pattern's steps fall on the timeline to the sample and loop in
//! step with its bars; it runs while the recorder plays or records.
//!
//! Patterns, sounds and settings come from the window through lock-free queues; replaced
//! sounds go back to be dropped outside the audio thread. Notes recorded from the pads go
//! into the pattern here and to the window as [`Report::Recorded`].

use dsp::{Limiter, Reverb, ReverbSettings, ReverbUnit, db_to_gain, pan_gains};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::kit::{INSTRUMENTS, Voicing};
use crate::midi::{MidiMessage, PadMap};
use crate::pattern::{PATTERNS, Pattern};
use crate::sound::Sample;

/// Default tempo, BPM.
pub const DEFAULT_TEMPO: f32 = 120.0;
/// Tempo range, BPM (as in the recorder).
pub const TEMPO_RANGE: (f32, f32) = (20.0, 300.0);
/// Voices sounding at once.
const VOICES: usize = 48;
/// Longest block handled (longer ones are silent).
pub const MAX_BLOCK: usize = 8192;
/// Events (notes) handled in one block.
const EVENTS: usize = 512;
/// Time a cut-off voice takes to fade, s (no click).
const FADE_S: f32 = 0.004;
/// A step this late (after a start or a jump) still sounds, s.
const LATE_S: f64 = 0.03;
/// A timeline position further than this from the expected one is a jump, s.
const JUMP_S: f64 = 0.01;
/// Level of a step with velocity 127 is 1; softer steps follow this power.
const VELOCITY_CURVE: f32 = 1.5;
/// Queue lengths.
const COMMANDS: usize = 128;
const STATUSES: usize = 64;
const REPORTS: usize = 256;
const SAMPLES: usize = 2 * INSTRUMENTS + 4;
const UNITS: usize = 8;
/// Output ceiling, dBFS.
pub const CEILING_DB: f32 = -1.0;

/// The session's tempo and bar grid, while joined to a recorder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    /// Tempo, BPM.
    pub bpm: f64,
    /// Beats in a bar.
    pub beats_per_bar: u8,
    /// Timeline frame where bar 1 starts.
    pub origin: u64,
}

/// From the window to the audio thread.
// Patterns travel by value: a box would be freed in the audio thread.
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Contents of pattern slot `0`.
    Pattern(usize, Pattern),
    /// Play this slot: at once when stopped, else when the current pattern ends.
    Select(usize),
    /// Play this slot from the next step (a switch without waiting).
    SelectNow(usize),
    /// Sound of an instrument (`None`: silent), with its choke group.
    Sound(usize, Option<Box<Sample>>, Option<u8>),
    /// How an instrument is played.
    Voicing(usize, Voicing),
    /// Hit an instrument now with this velocity (the window's pads).
    Hit(usize, u8),
    /// Play button: alone, start / stop; following the recorder, play along or not.
    Play(bool),
    /// Write pad hits into the pattern.
    Record(bool),
    /// Tempo set in the window, BPM.
    Tempo(f32),
    /// The recorder's grid (`None`: not joined).
    Session(Option<Grid>),
    /// Follow the recorder's transport (when joined).
    Follow(bool),
    /// Master level, dB.
    Master(f32),
    /// Reverb return level, 0..=1.
    ReverbReturn(f32),
    /// A new reverb (built outside the audio thread).
    Reverb(Box<ReverbUnit>),
    /// Which MIDI notes are the pads.
    Pads(PadMap),
    /// Stop every sound.
    Panic,
}

/// Where the beat comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clocking {
    /// Not running.
    #[default]
    Stopped,
    /// Its own transport and tempo.
    Free,
    /// The recorder's timeline.
    Recorder,
}

/// From the audio thread to the window, once per block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Status {
    /// What drives the sequencer.
    pub clocking: Clocking,
    /// Slot playing, and slot waiting for its turn.
    pub pattern: usize,
    /// Slot that starts when the current pattern ends.
    pub queued: Option<usize>,
    /// Step of the pattern last played (when running).
    pub step: Option<usize>,
    /// Tempo in use, BPM.
    pub tempo: f32,
    /// Beat position (bars and beats for the window), beats since the grid's start.
    pub beat: f64,
    /// Instruments struck in this block (bit per instrument).
    pub hits: u32,
    /// Highest absolute output sample in the block.
    pub peak: f32,
    /// Lowest limiter gain in the block (1 = not limiting).
    pub limiter: f32,
    /// MIDI messages received so far (wraps).
    pub midi: u32,
    /// Voices sounding.
    pub voices: u8,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            clocking: Clocking::Stopped,
            pattern: 0,
            queued: None,
            step: None,
            tempo: DEFAULT_TEMPO,
            beat: 0.0,
            hits: 0,
            peak: 0.0,
            limiter: 1.0,
            midi: 0,
            voices: 0,
        }
    }
}

/// Events for the window besides the status.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Report {
    /// A pad hit written into pattern `pattern` at `step`.
    Recorded {
        /// Slot.
        pattern: usize,
        /// Instrument.
        instrument: usize,
        /// Step.
        step: usize,
        /// Velocity.
        velocity: u8,
    },
    /// A MIDI note no pad uses (for learning the pads' notes): channel, note.
    UnmappedNote(u8, u8),
}

/// Things the audio thread gives back to be dropped elsewhere.
pub enum Spent {
    /// A replaced sound.
    Sound(Box<Sample>),
    /// A reverb that faded out.
    Reverb(Box<ReverbUnit>),
}

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    instrument: usize,
    /// Position in the sample, frames.
    pos: f64,
    /// Frames advanced per output frame (tuning).
    rate: f64,
    /// Gains into the left and right output.
    gl: f32,
    gr: f32,
    /// Send to the reverb.
    send: f32,
    /// Decay envelope and its factor per frame (1: none).
    env: f32,
    env_mul: f32,
    /// Cut off: fading to silence.
    fading: bool,
    fade: f32,
    /// Order of starting (the oldest voice is reused first).
    age: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Event {
    at: usize,
    instrument: usize,
    velocity: u8,
}

/// The notes of one block.
struct Events {
    list: [Event; EVENTS],
    len: usize,
}

impl Events {
    fn push(&mut self, e: Event) {
        if self.len < EVENTS {
            self.list[self.len] = e;
            self.len += 1;
        }
    }
}

/// The sequencer's place in the music.
struct Sequencer {
    bank: Box<[Pattern; PATTERNS]>,
    current: usize,
    queued: Option<usize>,
    /// Beat where the current pattern's step 0 was.
    start_beat: f64,
    /// Next step to play, counted from `start_beat` (keeps growing as the pattern loops).
    next: i64,
    /// Step last played (pattern step).
    last: Option<usize>,
    /// Beat expected at the start of the next block (to tell a jump), while running.
    expected: Option<f64>,
    /// A step recorded ahead of the sequencer, per instrument: do not play it again.
    suppress: [i64; INSTRUMENTS],
}

impl Sequencer {
    fn pattern(&self) -> &Pattern {
        &self.bank[self.current]
    }

    /// Beat of step `k` of the current pattern.
    fn beat_of(&self, k: i64) -> f64 {
        let p = self.pattern();
        self.start_beat + p.step_time(k) / p.steps_per_beat.max(1) as f64
    }

    /// Places the sequencer at `beat` after a start or a jump: patterns are laid end to end
    /// from beat 0 (the grid's start), and the next step is the first not more than
    /// `late` beats ago.
    fn locate(&mut self, beat: f64, late: f64) {
        let p = self.pattern();
        let spb = p.steps_per_beat.max(1) as f64;
        let beats = p.length as f64 / spb;
        self.start_beat = (beat / beats).floor() * beats;
        let mut k = ((beat - self.start_beat) * spb).floor() as i64 - 1;
        while self.beat_of(k) < beat - late {
            k += 1;
        }
        self.next = k;
        self.suppress = [i64::MIN; INSTRUMENTS];
    }

    /// The steps that fall in this block.
    fn steps(&mut self, beat: f64, beats_per_frame: f64, frames: usize, out: &mut Events) {
        let end = beat + frames as f64 * beats_per_frame;
        // A pattern of one step at 300 BPM in the longest block: still bounded.
        for _ in 0..EVENTS {
            let seq = &mut *self;
            let len = seq.pattern().length.max(1) as i64;
            if seq.next > 0 && seq.next % len == 0 {
                // The pattern ends here: the queued one takes over.
                if let Some(q) = seq.queued.take() {
                    seq.start_beat = seq.beat_of(seq.next);
                    seq.current = q;
                    seq.next = 0;
                    seq.suppress = [i64::MIN; INSTRUMENTS];
                    continue;
                }
            }
            let t = seq.beat_of(seq.next);
            if t >= end {
                break;
            }
            // To the nearest frame; one that rounds into the next block waits for it.
            let at = ((t - beat) / beats_per_frame).round().max(0.0) as usize;
            if at >= frames {
                break;
            }
            let k = seq.next;
            let step = k.rem_euclid(len) as usize;
            for i in 0..INSTRUMENTS {
                let v = seq.pattern().get(i, step);
                if v > 0 && seq.suppress[i] != k {
                    out.push(Event {
                        at,
                        instrument: i,
                        velocity: v,
                    });
                }
            }
            seq.last = Some(step);
            seq.next += 1;
        }
    }

    /// The step nearest `beat` (for recording from the pads).
    fn nearest(&self, beat: f64) -> i64 {
        let spb = self.pattern().steps_per_beat.max(1) as f64;
        let k = ((beat - self.start_beat) * spb).round() as i64;
        (k - 1..=k + 1)
            .min_by(|a, b| {
                let da = (self.beat_of(*a) - beat).abs();
                let db = (self.beat_of(*b) - beat).abs();
                da.total_cmp(&db)
            })
            .unwrap_or(k)
    }
}

/// The audio thread's half.
pub struct Engine {
    sample_rate: f32,
    commands: Consumer<Command>,
    status: Producer<Status>,
    reports: Producer<Report>,
    spent: Producer<Spent>,
    sounds: [Option<Box<Sample>>; INSTRUMENTS],
    choke: [Option<u8>; INSTRUMENTS],
    voicing: [Voicing; INSTRUMENTS],
    any_solo: bool,
    voices: [Voice; VOICES],
    age: u64,
    seq: Sequencer,
    playing: bool,
    recording: bool,
    follow: bool,
    tempo: f32,
    session: Option<Grid>,
    /// Beat of the free-running transport.
    free_beat: f64,
    clocking: Clocking,
    pads: PadMap,
    events: Events,
    master: f32,
    reverb_return: f32,
    reverb: Reverb,
    limiter: Limiter,
    send: [Vec<f32>; 2],
    midi: u32,
}

/// The window's half.
pub struct Remote {
    sample_rate: u32,
    commands: Producer<Command>,
    status: Consumer<Status>,
    reports: Consumer<Report>,
    spent: Consumer<Spent>,
    /// Latest status.
    pub last: Status,
}

/// An engine at `sample_rate` with the given bank, and its remote control.
pub fn engine(sample_rate: u32, bank: &[Pattern; PATTERNS]) -> (Engine, Remote) {
    let (cp, cc) = RingBuffer::new(COMMANDS);
    let (sp, sc) = RingBuffer::new(STATUSES);
    let (rp, rc) = RingBuffer::new(REPORTS);
    let (xp, xc) = RingBuffer::new(SAMPLES + UNITS);
    let mut patterns = Box::new([Pattern::default(); PATTERNS]);
    for (p, b) in patterns.iter_mut().zip(bank) {
        *p = b.clamped();
    }
    let engine = Engine {
        sample_rate: sample_rate.max(1) as f32,
        commands: cc,
        status: sp,
        reports: rp,
        spent: xp,
        sounds: Default::default(),
        choke: [None; INSTRUMENTS],
        voicing: [Voicing::default(); INSTRUMENTS],
        any_solo: false,
        voices: [Voice::default(); VOICES],
        age: 0,
        seq: Sequencer {
            bank: patterns,
            current: 0,
            queued: None,
            start_beat: 0.0,
            next: 0,
            last: None,
            expected: None,
            suppress: [i64::MIN; INSTRUMENTS],
        },
        playing: false,
        recording: false,
        follow: true,
        tempo: DEFAULT_TEMPO,
        session: None,
        free_beat: 0.0,
        clocking: Clocking::Stopped,
        pads: PadMap::default(),
        events: Events {
            list: [Event::default(); EVENTS],
            len: 0,
        },
        master: 1.0,
        reverb_return: 0.3,
        reverb: Reverb::new(sample_rate, &ReverbSettings::default()),
        limiter: {
            let mut l = Limiter::new(sample_rate);
            l.set_ceiling_db(CEILING_DB);
            l
        },
        send: [vec![0.0; MAX_BLOCK], vec![0.0; MAX_BLOCK]],
        midi: 0,
    };
    let remote = Remote {
        sample_rate,
        commands: cp,
        status: sc,
        reports: rc,
        spent: xc,
        last: Status::default(),
    };
    (engine, remote)
}

impl Remote {
    /// Sends a command (dropped when the queue is full: the audio thread is stuck).
    pub fn send(&mut self, c: Command) {
        let _ = self.commands.push(c);
    }

    /// Builds a reverb with `settings` and sends it.
    pub fn set_reverb(&mut self, settings: &ReverbSettings) {
        let unit = ReverbUnit::new(self.sample_rate, &settings.clamped());
        self.send(Command::Reverb(unit));
    }

    /// Takes what came from the audio thread: updates [`Remote::last`] (with the hits of
    /// every block since the last call) and returns the reports. Drops spent parts.
    pub fn poll(&mut self) -> Vec<Report> {
        let mut hits = 0;
        let mut peak = 0.0f32;
        let mut limiter = 1.0f32;
        while let Ok(s) = self.status.pop() {
            hits |= s.hits;
            peak = peak.max(s.peak);
            limiter = limiter.min(s.limiter);
            self.last = s;
        }
        self.last.hits = hits;
        self.last.peak = peak;
        self.last.limiter = limiter;
        while self.spent.pop().is_ok() {}
        let mut out = Vec::new();
        while let Ok(r) = self.reports.pop() {
            out.push(r);
        }
        out
    }
}

impl Engine {
    /// Renders a block into `left` and `right` (equal lengths, at most [`MAX_BLOCK`]).
    /// `midi`: (frame, bytes) in time order; `timeline`: the recorder's timeline position
    /// at the block's start while its transport moves (frames). Allocation-free.
    pub fn process<'a>(
        &mut self,
        midi: impl Iterator<Item = (usize, &'a [u8])>,
        timeline: Option<f64>,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let frames = left.len().min(right.len());
        left[..frames].fill(0.0);
        right[..frames].fill(0.0);
        self.take_commands();
        if frames == 0 || frames > MAX_BLOCK {
            return;
        }
        self.events.len = 0;
        // Pads first, so a hit recorded into a step about to sound is not played twice.
        let (beat0, beats_per_frame) = self.clock(timeline, frames);
        for (at, bytes) in midi {
            self.midi = self.midi.wrapping_add(1);
            let at = at.min(frames - 1);
            match MidiMessage::parse(bytes) {
                Some(MidiMessage::NoteOn {
                    channel,
                    note,
                    velocity,
                }) => match self.pads.instrument(channel, note) {
                    Some(i) => {
                        self.events.push(Event {
                            at,
                            instrument: i,
                            velocity,
                        });
                        if let Some(b) = beat0 {
                            self.record(i, velocity, b + at as f64 * beats_per_frame);
                        }
                    }
                    None => {
                        let _ = self.reports.push(Report::UnmappedNote(channel, note));
                    }
                },
                Some(MidiMessage::AllOff) => self.panic(),
                _ => {}
            }
        }
        if let Some(b) = beat0 {
            self.seq.steps(b, beats_per_frame, frames, &mut self.events);
        }
        // Earlier events first; the order of equal times stays.
        let n = self.events.len;
        self.events.list[..n].sort_by_key(|e| e.at);
        let mut hits = 0u32;
        let mut done = 0;
        for k in 0..n {
            let e = self.events.list[k];
            self.render(left, right, done, e.at);
            done = e.at;
            if self.audible(e.instrument) {
                self.start(e.instrument, e.velocity);
                hits |= 1 << e.instrument;
            }
        }
        self.render(left, right, done, frames);
        self.mix(left, right, frames);
        self.report(frames, hits, left, right);
    }

    /// Decides what drives the sequencer this block; returns the beat at the block's start
    /// (when running) and beats per frame.
    fn clock(&mut self, timeline: Option<f64>, frames: usize) -> (Option<f64>, f64) {
        let locked = self.follow && self.session.is_some();
        let bpm = match self.session {
            Some(g) => g.bpm as f32,
            None => self.tempo,
        };
        let beats_per_frame = bpm as f64 / 60.0 / self.sample_rate as f64;
        let late = LATE_S * bpm as f64 / 60.0;
        let (clocking, beat) = if locked {
            match (timeline, self.session) {
                (Some(pos), Some(g)) if self.playing => {
                    // The limiter delays the output: play that much ahead.
                    let pos = pos + self.limiter.latency() as f64;
                    let beat = (pos - g.origin as f64) * beats_per_frame;
                    (Clocking::Recorder, Some(beat))
                }
                _ => (Clocking::Stopped, None),
            }
        } else if self.playing {
            (Clocking::Free, Some(self.free_beat))
        } else {
            (Clocking::Stopped, None)
        };
        if clocking != self.clocking {
            self.seq.expected = None;
        }
        self.clocking = clocking;
        let Some(beat) = beat else {
            self.seq.expected = None;
            self.seq.last = None;
            return (None, beats_per_frame);
        };
        let jump = JUMP_S * bpm as f64 / 60.0;
        match self.seq.expected {
            Some(e) if (beat - e).abs() <= jump => {}
            _ => self.seq.locate(beat, late),
        }
        let end = beat + frames as f64 * beats_per_frame;
        self.seq.expected = Some(end);
        if clocking == Clocking::Free {
            self.free_beat = end;
        }
        (Some(beat), beats_per_frame)
    }

    /// Writes a pad hit at `beat` into the pattern when recording.
    fn record(&mut self, instrument: usize, velocity: u8, beat: f64) {
        if !self.recording {
            return;
        }
        let seq = &mut self.seq;
        let k = seq.nearest(beat);
        let len = seq.pattern().length.max(1) as i64;
        let step = k.rem_euclid(len) as usize;
        let current = seq.current;
        seq.bank[current].set(instrument, step, velocity.max(1));
        if k >= seq.next {
            // The sequencer has yet to reach it: the pad already played it.
            seq.suppress[instrument] = k;
        }
        let _ = self.reports.push(Report::Recorded {
            pattern: current,
            instrument,
            step,
            velocity: velocity.max(1),
        });
    }

    fn audible(&self, i: usize) -> bool {
        let v = &self.voicing[i];
        if self.any_solo { v.solo } else { !v.mute }
    }

    /// Starts instrument `i`: it cuts its own earlier sound and its choke group.
    fn start(&mut self, i: usize, velocity: u8) {
        let Some(sample) = self.sounds[i].as_ref() else {
            return;
        };
        if sample.is_empty() {
            return;
        }
        let group = self.choke[i];
        for v in self.voices.iter_mut().filter(|v| v.active && !v.fading) {
            if v.instrument == i || (group.is_some() && self.choke[v.instrument] == group) {
                v.fading = true;
                v.fade = 1.0;
            }
        }
        let slot = match self.voices.iter().position(|v| !v.active) {
            Some(s) => s,
            None => {
                // Every voice busy: the oldest one goes.
                let mut s = 0;
                for (k, v) in self.voices.iter().enumerate() {
                    if v.age < self.voices[s].age {
                        s = k;
                    }
                }
                s
            }
        };
        let vo = &self.voicing[i];
        let gain =
            db_to_gain(vo.level_db) * (velocity.min(127) as f32 / 127.0).powf(VELOCITY_CURVE);
        let (pl, pr) = pan_gains(vo.pan);
        let rate = dsp::synth::semitones_to_ratio(vo.tune) as f64;
        let len = sample.len() as f64 / rate;
        // Decay: −60 dB at that part of the (tuned) sound.
        let env_mul = if vo.decay >= 1.0 {
            1.0
        } else {
            (0.001f32.ln() / (vo.decay * len as f32).max(1.0)).exp()
        };
        self.age += 1;
        self.voices[slot] = Voice {
            active: true,
            instrument: i,
            pos: 0.0,
            rate,
            gl: gain * pl,
            gr: gain * pr,
            send: vo.reverb,
            env: 1.0,
            env_mul,
            fading: false,
            fade: 1.0,
            age: self.age,
        };
    }

    /// Adds the voices' sound for frames `from..to` to the outputs and the reverb send.
    fn render(&mut self, left: &mut [f32], right: &mut [f32], from: usize, to: usize) {
        if from >= to {
            return;
        }
        let fade_step = 1.0 / (FADE_S * self.sample_rate);
        let [sl, sr] = &mut self.send;
        for v in self.voices.iter_mut().filter(|v| v.active) {
            let Some(s) = self.sounds[v.instrument].as_ref() else {
                v.active = false;
                continue;
            };
            let n = s.len();
            let stereo = s.is_stereo();
            for k in from..to {
                let i = v.pos as usize;
                if i + 1 >= n {
                    v.active = false;
                    break;
                }
                let f = (v.pos - i as f64) as f32;
                let a = s.left[i] + (s.left[i + 1] - s.left[i]) * f;
                let b = if stereo {
                    s.right[i] + (s.right[i + 1] - s.right[i]) * f
                } else {
                    a
                };
                let g = v.env * v.fade;
                let (yl, yr) = (a * v.gl * g, b * v.gr * g);
                left[k] += yl;
                right[k] += yr;
                if v.send > 0.0 {
                    sl[k] += yl * v.send;
                    sr[k] += yr * v.send;
                }
                v.pos += v.rate;
                v.env *= v.env_mul;
                if v.fading {
                    v.fade -= fade_step;
                    if v.fade <= 0.0 {
                        v.active = false;
                        break;
                    }
                }
                if v.env < 1e-4 {
                    v.active = false;
                    break;
                }
            }
        }
    }

    /// Reverb, master level and limiter.
    fn mix(&mut self, left: &mut [f32], right: &mut [f32], frames: usize) {
        let [sl, sr] = &mut self.send;
        let (sl, sr) = (&mut sl[..frames], &mut sr[..frames]);
        self.reverb.process(sl, sr);
        if let Some(old) = self.reverb.finished() {
            if let Err(rtrb::PushError::Full(Spent::Reverb(old))) =
                self.spent.push(Spent::Reverb(old))
            {
                // No room to give it back: keep it fading silently until there is.
                std::mem::forget(old);
            }
        }
        let ret = self.reverb_return;
        for k in 0..frames {
            left[k] = (left[k] + sl[k] * ret) * self.master;
            right[k] = (right[k] + sr[k] * ret) * self.master;
        }
        sl.fill(0.0);
        sr.fill(0.0);
        self.limiter
            .process(&mut left[..frames], &mut right[..frames]);
    }

    fn report(&mut self, frames: usize, hits: u32, left: &[f32], right: &[f32]) {
        let peak = left[..frames]
            .iter()
            .chain(&right[..frames])
            .fold(0.0f32, |m, v| m.max(v.abs()));
        let beats_per_frame = self.tempo_in_use() as f64 / 60.0 / self.sample_rate as f64;
        let status = Status {
            clocking: self.clocking,
            pattern: self.seq.current,
            queued: self.seq.queued,
            step: self.seq.last,
            tempo: self.tempo_in_use(),
            beat: self.seq.expected.unwrap_or(0.0) - frames as f64 * beats_per_frame,
            hits,
            peak,
            limiter: self.limiter.gain(),
            midi: self.midi,
            voices: self.voices.iter().filter(|v| v.active).count() as u8,
        };
        let _ = self.status.push(status);
    }

    fn tempo_in_use(&self) -> f32 {
        match self.session {
            Some(g) => g.bpm as f32,
            None => self.tempo,
        }
    }

    fn panic(&mut self) {
        for v in self.voices.iter_mut().filter(|v| v.active) {
            v.fading = true;
        }
    }

    fn take_commands(&mut self) {
        while let Ok(c) = self.commands.peek() {
            // A command that hands something back waits while there is no room for it.
            let gives_back = matches!(c, Command::Sound(..) | Command::Reverb(_));
            if gives_back && self.spent.slots() < 2 {
                return;
            }
            let Ok(c) = self.commands.pop() else {
                return;
            };
            self.apply(c);
        }
    }

    fn apply(&mut self, c: Command) {
        match c {
            Command::Pattern(slot, p) if slot < PATTERNS => {
                let p = p.clamped();
                let old_len = self.seq.bank[slot].length;
                self.seq.bank[slot] = p;
                if slot == self.seq.current && (p.length != old_len || self.seq.last.is_none()) {
                    // Another length: find the place again (aligned to the grid).
                    self.seq.expected = None;
                }
            }
            Command::Select(slot) if slot < PATTERNS => {
                if self.clocking == Clocking::Stopped {
                    self.seq.current = slot;
                    self.seq.queued = None;
                } else if slot == self.seq.current {
                    self.seq.queued = None;
                } else {
                    self.seq.queued = Some(slot);
                }
            }
            Command::SelectNow(slot) if slot < PATTERNS => {
                self.seq.current = slot;
                self.seq.queued = None;
                self.seq.expected = None;
            }
            Command::Sound(i, sound, choke) if i < INSTRUMENTS => {
                // Its voices stop: they played the old sound.
                for v in self.voices.iter_mut().filter(|v| v.instrument == i) {
                    v.active = false;
                }
                self.choke[i] = choke;
                if let Some(old) = std::mem::replace(&mut self.sounds[i], sound) {
                    // Room was checked in `take_commands`.
                    if let Err(rtrb::PushError::Full(Spent::Sound(old))) =
                        self.spent.push(Spent::Sound(old))
                    {
                        std::mem::forget(old);
                    }
                }
            }
            Command::Voicing(i, v) if i < INSTRUMENTS => {
                self.voicing[i] = v.clamped();
                self.any_solo = self.voicing.iter().any(|v| v.solo);
            }
            Command::Hit(i, velocity) if i < INSTRUMENTS => {
                if self.audible(i) {
                    self.start(i, velocity);
                }
            }
            Command::Play(on) => {
                if on && !self.playing {
                    self.free_beat = 0.0;
                    self.seq.expected = None;
                }
                self.playing = on;
            }
            Command::Record(on) => self.recording = on,
            Command::Tempo(bpm) => {
                if bpm.is_finite() {
                    self.tempo = bpm.clamp(TEMPO_RANGE.0, TEMPO_RANGE.1);
                }
            }
            Command::Session(g) => {
                self.session = g.filter(|g| g.bpm.is_finite() && g.bpm > 0.0);
            }
            Command::Follow(on) => self.follow = on,
            Command::Master(db) => {
                if db.is_finite() {
                    self.master = db_to_gain(db.clamp(-60.0, 6.0));
                }
            }
            Command::ReverbReturn(v) => {
                if v.is_finite() {
                    self.reverb_return = v.clamp(0.0, 1.0);
                }
            }
            Command::Reverb(unit) => {
                if let Some(old) = self.reverb.swap(unit) {
                    if let Err(rtrb::PushError::Full(Spent::Reverb(old))) =
                        self.spent.push(Spent::Reverb(old))
                    {
                        std::mem::forget(old);
                    }
                }
            }
            Command::Pads(map) => self.pads = map,
            Command::Panic => self.panic(),
            _ => {}
        }
    }
}

/// Velocity of a MIDI note as a level (for the window's meters).
pub fn velocity_gain(velocity: u8) -> f32 {
    (velocity.min(127) as f32 / 127.0).powf(VELOCITY_CURVE)
}
