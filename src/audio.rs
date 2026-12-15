//! The JACK client: the MIDI input `midi_in` (the pads) and headphone outputs `out_l` /
//! `out_r`. It lives as long as the program, so the drums play before joining a recorder.
//!
//! The drums go to the recorder (one or two channels) and, with the monitor mix that
//! comes back, to both ears. Joining hands the audio thread the network parts ([`Net`])
//! through a queue; parts it no longer uses come back through another queue, to be
//! dropped outside the audio thread. (The same scheme as kcompanion.)
//!
//! In time with the recorder: each block the monitor mix is taken first; the history of
//! what it played tells which frame of the recorder's stream plays now, and the Sync
//! message (its offset kept in [`Monitor`]) turns that into the timeline position the
//! sequencer plays at. The stream to the recorder says the same frame was heard (`heard`
//! without latency), so the recorder files the drums exactly where they were played.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use anyhow::{Context, Result};
use netaudio::{AudioChunk, PlayoutHistory, Receiver, SendQueue, UNKNOWN};
use pcompanion::engine::{Engine, MAX_BLOCK, Remote, engine};
use pcompanion::pattern::{PATTERNS, Pattern};

/// Longest JACK block handled (longer ones are silent).
const MAX_FRAMES: usize = MAX_BLOCK;

/// Levels the window sets and the audio thread reads (f32 bits), and what the audio
/// thread reports (the meter is a peak since the last read).
pub struct Monitor {
    pub mix_gain: AtomicU32,
    pub self_gain: AtomicU32,
    pub mix_peak: AtomicU32,
    /// Output latency of this computer, frames.
    pub latency: AtomicU64,
    pub xruns: AtomicU64,
    /// The recorder's transport moves, and its stream frame minus its timeline position
    /// (from the Sync message; set by the window).
    pub sync_playing: AtomicBool,
    pub sync_offset: AtomicU64,
}

impl Monitor {
    fn new() -> Monitor {
        Monitor {
            mix_gain: AtomicU32::new(1f32.to_bits()),
            self_gain: AtomicU32::new(1f32.to_bits()),
            mix_peak: AtomicU32::new(0),
            latency: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            sync_playing: AtomicBool::new(false),
            sync_offset: AtomicU64::new(0),
        }
    }

    pub fn set(a: &AtomicU32, v: f32) {
        a.store(v.to_bits(), Relaxed);
    }

    pub fn get(a: &AtomicU32) -> f32 {
        f32::from_bits(a.load(Relaxed))
    }

    pub fn take_peak(a: &AtomicU32) -> f32 {
        f32::from_bits(a.swap(0, Relaxed))
    }

    fn note_peak(a: &AtomicU32, v: f32) {
        a.fetch_max(v.to_bits(), Relaxed);
    }
}

/// What the audio thread needs to stream to a recorder and play its monitor mix.
pub struct Net {
    pub queue: SendQueue,
    pub incoming: rtrb::Consumer<AudioChunk>,
    pub receiver: Receiver,
    pub history: PlayoutHistory,
    /// Channels the stream carries (1 or 2).
    pub channels: usize,
}

enum ToAudio {
    Join(Box<Net>),
    Leave,
}

/// The running JACK client and the window's ends of its queues.
pub struct Audio {
    client: jack::AsyncClient<Notifications, Process>,
    pub monitor: Arc<Monitor>,
    pub sample_rate: u32,
    pub max_block: usize,
    /// Real-time priority for network threads: just below the audio thread (they feed it).
    pub net_priority: u8,
    commands: rtrb::Producer<ToAudio>,
    trash: rtrb::Consumer<Box<Net>>,
    midi_name: String,
    out_names: Vec<String>,
}

impl Audio {
    /// Starts the JACK client with the pattern bank; returns it and the engine's remote
    /// control.
    pub fn start(bank: &[Pattern; PATTERNS]) -> Result<(Audio, Remote)> {
        let (client, _) = jack::Client::new("pcompanion", jack::ClientOptions::NO_START_SERVER)
            .context(
                "nie można połączyć się z serwerem dźwięku JACK/PipeWire \
                 (zainstaluj pipewire-jack i uruchom: pw-jack pcompanion)",
            )?;
        let sample_rate = client.sample_rate();
        let max_block = client.buffer_size() as usize;
        // SAFETY: the client pointer is valid while `client` lives.
        let audio_prio = unsafe { jack::jack_sys::jack_client_real_time_priority(client.raw()) };
        let net_priority = (audio_prio - 5).clamp(1, 99) as u8;
        let midi = client.register_port("midi_in", jack::MidiIn::default())?;
        let outs = [
            client.register_port("out_l", jack::AudioOut::default())?,
            client.register_port("out_r", jack::AudioOut::default())?,
        ];
        let midi_name = midi.name()?;
        let out_names: Vec<String> = outs.iter().filter_map(|p| p.name().ok()).collect();
        let monitor = Arc::new(Monitor::new());
        let (drums, remote) = engine(sample_rate, bank);
        let (commands, from_ui) = rtrb::RingBuffer::new(16);
        let (to_trash, trash) = rtrb::RingBuffer::new(4);
        let process = Process {
            midi,
            outs,
            monitor: monitor.clone(),
            commands: from_ui,
            trash: to_trash,
            net: None,
            drums,
            dry: [vec![0.0; MAX_FRAMES], vec![0.0; MAX_FRAMES]],
            clock: 0,
            last: None,
            gains: (1.0, 1.0),
        };
        let client = client.activate_async(
            Notifications {
                monitor: monitor.clone(),
            },
            process,
        )?;
        let audio = Audio {
            client,
            monitor,
            sample_rate,
            max_block,
            net_priority,
            commands,
            trash,
            midi_name,
            out_names,
        };
        Ok((audio, remote))
    }

    /// The sound buffer now, frames.
    pub fn buffer_size(&self) -> u32 {
        self.client.as_client().buffer_size()
    }

    /// Starts streaming with `net` (instead of what streamed before).
    pub fn join(&mut self, net: Net) {
        self.collect();
        let _ = self.commands.push(ToAudio::Join(Box::new(net)));
    }

    /// Stops streaming.
    pub fn leave(&mut self) {
        self.collect();
        let _ = self.commands.push(ToAudio::Leave);
    }

    /// Drops what the audio thread gave back; call now and then.
    pub fn collect(&mut self) {
        while self.trash.pop().is_ok() {}
    }

    /// Notes this computer's output latency (as JACK reports it for what is connected
    /// now); call about once a second.
    pub fn measure_latency(&self) {
        let client = self.client.as_client();
        let frames = self
            .out_names
            .first()
            .and_then(|n| client.port_by_name(n))
            .and_then(|p| p.get_latency_range(jack::LatencyType::Playback).ok())
            .map_or(0, |(_, max)| max);
        self.monitor.latency.store(frames as u64, Relaxed);
    }

    /// Connects the headphone outputs to the first playback ports.
    pub fn connect_headphones(&self) {
        let client = self.client.as_client();
        let flags = jack::PortFlags::IS_INPUT | jack::PortFlags::IS_PHYSICAL;
        let playback = client.ports(None, Some("audio"), flags);
        if !playback.is_empty() {
            for (src, dst) in self.out_names.iter().zip(playback.iter().cycle()) {
                let _ = client.connect_ports_by_name(src, dst);
            }
        }
    }

    /// Connects every MIDI device to the MIDI input (also ones plugged in later: call now
    /// and then).
    pub fn connect_midi(&self) {
        let client = self.client.as_client();
        let flags = jack::PortFlags::IS_OUTPUT | jack::PortFlags::IS_PHYSICAL;
        let Some(me) = client.port_by_name(&self.midi_name) else {
            return;
        };
        for src in client.ports(None, Some("midi"), flags) {
            if !me.is_connected_to(&src).unwrap_or(true) {
                let _ = client.connect_ports_by_name(&src, &self.midi_name);
            }
        }
    }
}

struct Notifications {
    monitor: Arc<Monitor>,
}

impl jack::NotificationHandler for Notifications {
    fn xrun(&mut self, _: &jack::Client) -> jack::Control {
        self.monitor.xruns.fetch_add(1, Relaxed);
        jack::Control::Continue
    }
}

struct Process {
    midi: jack::Port<jack::MidiIn>,
    outs: [jack::Port<jack::AudioOut>; 2],
    monitor: Arc<Monitor>,
    commands: rtrb::Consumer<ToAudio>,
    trash: rtrb::Producer<Box<Net>>,
    net: Option<Box<Net>>,
    drums: Engine,
    /// The drums' block (left, right).
    dry: [Vec<f32>; 2],
    /// Local frame clock: JACK's frame time extended to 64 bits. It keeps running through
    /// xruns, so lost cycles become gaps in the stream instead of shifting its clock.
    clock: u64,
    /// Frame time and length of the previous cycle.
    last: Option<(u32, u64)>,
    /// Mix and self gains at the end of the last block (they glide across a block).
    gains: (f32, f32),
}

impl jack::ProcessHandler for Process {
    fn process(&mut self, _: &jack::Client, ps: &jack::ProcessScope) -> jack::Control {
        let frames = ps.n_frames() as usize;
        let now = netaudio::net::now_ns();
        let frame_time = ps.last_frame_time();
        let mut skipped = 0;
        if let Some((prev, prev_len)) = self.last {
            let delta = frame_time.wrapping_sub(prev) as u64;
            self.clock += delta;
            skipped = delta.saturating_sub(prev_len);
        }
        self.last = Some((frame_time, frames as u64));
        assert_no_alloc::assert_no_alloc(|| self.take_commands());
        let [o1, o2] = &mut self.outs;
        let mut outs = [o1.as_mut_slice(ps), o2.as_mut_slice(ps)];
        if frames > MAX_FRAMES {
            outs.iter_mut().for_each(|o| o.fill(0.0));
            return jack::Control::Continue;
        }
        let [dl, dr] = &mut self.dry;
        let (dl, dr) = (&mut dl[..frames], &mut dr[..frames]);
        let (net, monitor, clock) = (&mut self.net, &self.monitor, self.clock);
        // The monitor mix first: it tells where the recorder's timeline is.
        let playout =
            assert_no_alloc::assert_no_alloc(|| receive(net, &mut outs, skipped, frames, now));
        let timeline = timeline(monitor, playout);
        let (midi, drums) = (&self.midi, &mut self.drums);
        assert_no_alloc::assert_no_alloc(|| {
            drums.process(
                midi.iter(ps).map(|e| (e.time as usize, e.bytes)),
                timeline,
                dl,
                dr,
            );
        });
        let dry: [&[f32]; 2] = [dl, dr];
        let gains = &mut self.gains;
        assert_no_alloc::assert_no_alloc(|| {
            run_block(
                net,
                monitor,
                gains,
                (&dry, &mut outs),
                (clock, frames, playout),
            );
        });
        jack::Control::Continue
    }
}

impl Process {
    /// Applies the window's commands. Parts replaced go to the trash; a command waits
    /// while the trash is full (dropping them here would free memory in the audio thread).
    fn take_commands(&mut self) {
        while self.commands.peek().is_ok() {
            if self.net.is_some() && self.trash.is_full() {
                return;
            }
            let Ok(cmd) = self.commands.pop() else {
                return;
            };
            let old = match cmd {
                ToAudio::Join(net) => self.net.replace(net),
                ToAudio::Leave => self.net.take(),
            };
            if let Some(old) = old {
                // Room was checked above.
                if let Err(rtrb::PushError::Full(old)) = self.trash.push(old) {
                    std::mem::forget(old);
                }
            }
        }
    }
}

/// Takes the network's packets and plays the monitor mix into `outs` (silence when not
/// joined); returns what it played.
fn receive(
    net: &mut Option<Box<Net>>,
    outs: &mut [&mut [f32]; 2],
    skipped: u64,
    frames: usize,
    now: u64,
) -> Option<netaudio::Playout> {
    if outs.iter().any(|o| o.len() < frames) {
        return None;
    }
    match net.as_mut() {
        Some(n) => {
            while let Ok(chunk) = n.incoming.pop() {
                n.receiver.push(&chunk);
            }
            n.receiver.skip(skipped);
            n.receiver.process(&mut outs[..], frames, now)
        }
        None => {
            for o in outs.iter_mut() {
                o[..frames].fill(0.0);
            }
            None
        }
    }
}

/// The recorder's timeline position at this block's start, while its transport moves:
/// the stream frame playing now minus the Sync offset.
fn timeline(m: &Monitor, playout: Option<netaudio::Playout>) -> Option<f64> {
    if !m.sync_playing.load(Relaxed) {
        return None;
    }
    let offset = m.sync_offset.load(Relaxed) as i64 as f64;
    playout.map(|p| p.pos - offset)
}

/// One block: the drums (stereo) to the network and the headphones ("me" level), with
/// the monitor mix already in `outs` ("mix" level).
fn run_block(
    net: &mut Option<Box<Net>>,
    m: &Monitor,
    gains: &mut (f32, f32),
    (dry, outs): (&[&[f32]; 2], &mut [&mut [f32]; 2]),
    (clock, frames, playout): (u64, usize, Option<netaudio::Playout>),
) {
    if dry.iter().any(|d| d.len() < frames) || outs.iter().any(|o| o.len() < frames) {
        for o in outs.iter_mut() {
            o.fill(0.0);
        }
        return;
    }
    let (mix_to, self_to) = (Monitor::get(&m.mix_gain), Monitor::get(&m.self_gain));
    let (mix_was, self_was) = *gains;
    let step = |from: f32, to: f32, k: usize| from + (to - from) * (k + 1) as f32 / frames as f32;
    let mut mix_peak = 0.0f32;
    for (out, dry) in outs.iter_mut().zip(dry) {
        for (k, y) in out[..frames].iter_mut().enumerate() {
            let x = *y * step(mix_was, mix_to, k);
            mix_peak = mix_peak.max(x.abs());
            *y = x + dry[k] * step(self_was, self_to, k);
        }
    }
    Monitor::note_peak(&m.mix_peak, mix_peak);
    *gains = (mix_to, self_to);
    if let Some(n) = net.as_mut() {
        n.history.record(clock, playout);
        // The drums were played in time with the frame of the mix playing in this very
        // block (both reach the ears together), so that frame is what was "heard".
        let heard = if playout.is_some() {
            n.history.heard(clock, 0)
        } else {
            UNKNOWN
        };
        // A recorder taking one channel gets the left side.
        let channels: [&[f32]; 2] = [&dry[0][..frames], &dry[1][..frames]];
        n.queue
            .push(clock, heard, &channels[..n.channels.clamp(1, 2)], frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drums_go_to_the_ears_at_the_self_level() {
        let m = Monitor::new();
        Monitor::set(&m.self_gain, 0.5);
        let dry: Vec<f32> = (0..64)
            .map(|k| 0.4 * (k as f32 * std::f32::consts::TAU / 64.0).sin())
            .collect();
        let dry: [&[f32]; 2] = [&dry, &dry];
        let mut gains = (1.0, 0.5);
        // Not joined: `receive` leaves silence for the mix.
        let (mut l, mut r) = (vec![1.0f32; 64], vec![1.0f32; 64]);
        assert_no_alloc::assert_no_alloc(|| {
            let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
            assert!(receive(&mut None, &mut outs, 0, 64, 0).is_none());
            run_block(&mut None, &m, &mut gains, (&dry, &mut outs), (0, 64, None));
        });
        for (k, d) in dry[0].iter().enumerate() {
            assert!((l[k] - 0.5 * d).abs() < 1e-6 && (r[k] - 0.5 * d).abs() < 1e-6);
        }
        assert_eq!(Monitor::take_peak(&m.mix_peak), 0.0);
        // The gain glides to a new level across the block.
        Monitor::set(&m.self_gain, 1.0);
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        receive(&mut None, &mut outs, 0, 64, 0);
        run_block(&mut None, &m, &mut gains, (&dry, &mut outs), (64, 64, None));
        assert!((l[63] - dry[0][63]).abs() < 1e-6);
        assert!((l[16] - dry[0][16] * (0.5 + 0.5 * 17.0 / 64.0)).abs() < 1e-6);
        // A block too short for the buffers is silent, not a panic.
        let mut outs: [&mut [f32]; 2] = [&mut l, &mut r];
        run_block(&mut None, &m, &mut gains, (&dry, &mut outs), (0, 128, None));
        assert!(l.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn the_timeline_comes_from_the_mix_playing_and_the_sync_offset() {
        let m = Monitor::new();
        let playout = Some(netaudio::Playout {
            pos: 1_000_500.0,
            ratio: 1.0,
            heard: None,
        });
        // Stopped: no timeline.
        assert_eq!(timeline(&m, playout), None);
        m.sync_playing.store(true, Relaxed);
        m.sync_offset.store(1_000_000, Relaxed);
        assert_eq!(timeline(&m, playout), Some(500.0));
        // A stream clock behind the timeline (offset "negative") works too.
        m.sync_offset.store(0u64.wrapping_sub(2000), Relaxed);
        assert_eq!(timeline(&m, playout), Some(1_002_500.0));
        // Nothing played (not joined, buffering): no timeline.
        assert_eq!(timeline(&m, None), None);
    }
}
