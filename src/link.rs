//! A connection to a recorder's input: the socket and network threads, the parts handed
//! to the audio thread, and the control messages both ways (our name, the recorder's
//! tracks and transport).

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use netaudio::{
    Control, Hello, MAX_TRACKS, Name, PlayoutHistory, Receiver, ReceiverConfig, SampleFormat,
    SenderConfig, Stats, Sync, Tempo, Tracks, Transport,
};

use crate::audio::{Audio, Net};

/// Jitter margin of the monitor mix's receive buffer, ms. The receiver adds both sides'
/// blocks by itself; this covers the network (enough for a home Wi-Fi in tests).
const MARGIN_MS: f64 = 2.0;

/// A recorder's input we stream to.
pub struct Link {
    pub dest: SocketAddr,
    pub session: String,
    /// Channels we stream (the input may take more).
    pub channels: usize,
    pub rx: Arc<Stats>,
    /// Why the network threads have no real-time priority, if they have none.
    pub rt_warning: Option<String>,
    socket: UdpSocket,
    stream: u32,
    seq: u32,
    hello: Hello,
    last_hello: Option<Instant>,
    messages: rtrb::Consumer<Control>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    /// The recorder's latest track list, transport state and tempo, and when they came.
    pub tracks: Option<(Tracks, Instant)>,
    pub transport: Option<(Transport, Instant)>,
    pub tempo: Option<(Tempo, Instant)>,
    /// Where the timeline lies on the monitor mix's clock (recorders from version 11a).
    pub sync: Option<(Sync, Instant)>,
}

impl Link {
    /// Starts streaming `channels` channels to `dest` and hands the audio thread its part.
    pub fn open(
        audio: &mut Audio,
        dest: SocketAddr,
        session: &str,
        channels: usize,
        name: &str,
    ) -> Result<Link> {
        let socket = UdpSocket::bind("0.0.0.0:0").context("gniazdo sieciowe")?;
        netaudio::set_low_latency(&socket);
        let stop = Arc::new(AtomicBool::new(false));
        let rx = Arc::new(Stats::default());
        let tx = Arc::new(Stats::default());
        let stream = netaudio::random_stream_id();
        let sample_rate = audio.sample_rate;
        let prio = audio.net_priority;
        let (queue, sender) = netaudio::sender(
            SenderConfig {
                stream,
                channels,
                sample_rate,
                format: SampleFormat::F32,
                max_block_frames: audio.max_block,
                dest,
                ping_every: Some(Duration::from_secs(1)),
            },
            socket.try_clone()?,
            tx.clone(),
        );
        let (messages_in, messages) = rtrb::RingBuffer::new(16);
        let (incoming, receiver) =
            netaudio::receiver_link(socket.try_clone()?, Some(stream), rx.clone());
        let mut threads = Vec::new();
        let (handle, rt_send) = sender.spawn_realtime(stop.clone(), prio)?;
        threads.push(handle);
        let (handle, rt_recv) = receiver
            .with_messages(messages_in)
            .spawn_realtime(stop.clone(), prio)?;
        threads.push(handle);
        let margin = (MARGIN_MS * sample_rate as f64 / 1000.0).round() as u32;
        audio.join(Net {
            queue,
            incoming,
            receiver: Receiver::new(ReceiverConfig::new(2, sample_rate, margin), rx.clone()),
            history: PlayoutHistory::new(),
            channels,
        });
        let mut link = Link {
            dest,
            session: session.to_string(),
            channels,
            rx,
            rt_warning: rt_send.err().or(rt_recv.err()),
            socket,
            stream,
            seq: 0,
            hello: Hello {
                name: Name::new(name),
                count: 0,
                cuts: [0; MAX_TRACKS],
            },
            last_hello: None,
            messages,
            stop,
            threads,
            tracks: None,
            transport: None,
            tempo: None,
            sync: None,
        };
        link.introduce();
        Ok(link)
    }

    /// Our name as the recorder shows it.
    pub fn rename(&mut self, name: &str) {
        let name = Name::new(name);
        if name != self.hello.name {
            self.hello.name = name;
            self.introduce();
        }
    }

    /// Takes the recorder's messages and says who we are once a second.
    pub fn poll(&mut self) {
        while let Ok(m) = self.messages.pop() {
            match m {
                Control::Tracks(t) => self.tracks = Some((t, Instant::now())),
                Control::Transport(t) => self.transport = Some((t, Instant::now())),
                Control::Tempo(t) => self.tempo = Some((t, Instant::now())),
                Control::Sync(t) => self.sync = Some((t, Instant::now())),
                _ => {}
            }
        }
        if self
            .last_hello
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.introduce();
        }
    }

    /// The recorder's tracks our channels record onto (1-based), from its track list.
    pub fn own_tracks(&self) -> Vec<usize> {
        self.tracks.as_ref().map_or_else(Vec::new, |(t, _)| {
            t.valid()
                .iter()
                .enumerate()
                .filter(|(_, info)| info.flags & netaudio::TRACK_OWN != 0)
                .map(|(k, _)| k + 1)
                .take(self.channels)
                .collect()
        })
    }

    /// The recorder answers (its track list came lately).
    pub fn answered(&self) -> bool {
        self.tracks
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(4))
    }

    fn introduce(&mut self) {
        self.last_hello = Some(Instant::now());
        self.seq = self.seq.wrapping_add(1);
        let mut buf = [0u8; netaudio::packet::MAX_DATAGRAM];
        let n = netaudio::encode_hello(self.stream, self.seq, &self.hello, &mut buf);
        let _ = self.socket.send_to(&buf[..n], self.dest);
    }

    /// Stops streaming: the audio thread lets go of its part and the threads end.
    pub fn close(mut self, audio: &mut Audio) {
        audio.leave();
        self.stop.store(true, Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}
