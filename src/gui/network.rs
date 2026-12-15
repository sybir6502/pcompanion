//! The network bar: the player's name, the recorders found (join one with a click; the
//! last session is joined again by itself), the recording light and clock, and the two
//! headphone levels, "mix" (what comes from the recorder) and "me" (the drums, heard
//! here without the network's delay). The same behaviour as kcompanion; besides, the
//! recorder's tempo, bar grid and timeline go to the sequencer.

use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use pcompanion::config::MAX_BUFFER;
use pcompanion::engine::{Command, Grid};

use super::App;
use crate::audio::Monitor;
use crate::discovery::{Found, pick_input};
use crate::link::Link;

/// The drums go out as two channels when the recorder's input takes them, else as one.
const CHANNELS: usize = 2;
/// Xruns in one window of this length mean the buffer is too small for this computer.
const XRUN_WINDOW: Duration = Duration::from_secs(10);
const XRUNS_TOO_MANY: u64 = 3;
/// The transport state counts as unknown when no message came for this long.
const TRANSPORT_TIMEOUT: Duration = Duration::from_secs(3);
/// The session's tempo counts while it came within this time (it comes every 0.5 s).
const TEMPO_FRESH: Duration = Duration::from_secs(3);

const FADER_MIN_DB: f32 = -60.0;
const FADER_MAX_DB: f32 = 10.0;
const METER_FLOOR: f32 = -60.0;
const METER_TOP: f32 = 6.0;
const METER_FALL: f32 = 30.0;

const GREEN: Color32 = Color32::from_rgb(70, 190, 90);
const YELLOW: Color32 = Color32::from_rgb(230, 190, 40);
const RED: Color32 = Color32::from_rgb(220, 50, 50);
const ORANGE: Color32 = Color32::from_rgb(240, 140, 40);

fn fader_gain(db: f32) -> f32 {
    if db > FADER_MIN_DB {
        10f32.powf(db.min(FADER_MAX_DB) / 20.0)
    } else {
        0.0
    }
}

fn to_db(peak: f32) -> f32 {
    if peak > 0.0 {
        20.0 * peak.log10()
    } else {
        f32::NEG_INFINITY
    }
}

/// The computer's name, for the player's name until they give one.
pub(crate) fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "perkusja".into())
}

impl App {
    fn found(&self) -> Vec<Found> {
        self.discovery
            .as_ref()
            .map_or_else(|_| Vec::new(), |d| d.list())
    }

    /// Joins recorder `f` on a free input.
    fn join(&mut self, f: &Found) {
        if let Some(link) = self.link.take() {
            link.close(&mut self.audio);
        }
        if f.announce.rate != self.audio.sample_rate {
            self.message = format!(
                "Recorder pracuje z {} Hz, a ten komputer z {} Hz - ustawcie to samo",
                f.announce.rate, self.audio.sample_rate
            );
            return;
        }
        let Some(input) = pick_input(&f.announce, &self.settings.name, CHANNELS) else {
            self.message = "Recorder nie ma wolnego wejścia".into();
            return;
        };
        let channels = CHANNELS.min(input.channels.max(1) as usize);
        let dest = SocketAddr::new(f.ip, input.port);
        match Link::open(
            &mut self.audio,
            dest,
            f.session(),
            channels,
            &self.settings.name,
        ) {
            Ok(link) => {
                self.link = Some(link);
                self.left = false;
                self.message.clear();
                self.settings.last_session = Some(f.session().to_string());
            }
            Err(e) => self.message = format!("Nie udało się połączyć: {e:#}"),
        }
    }

    fn leave(&mut self) {
        if let Some(link) = self.link.take() {
            link.close(&mut self.audio);
        }
        self.left = true;
    }

    /// Joins the recorder of the last session again when it shows up.
    fn rejoin(&mut self, found: &[Found]) {
        if self.link.is_some() || self.left {
            return;
        }
        let Some(last) = self.settings.last_session.clone() else {
            return;
        };
        if let Some(f) = found.iter().find(|f| f.session() == last) {
            let f = f.clone();
            self.join(&f);
        }
    }

    /// Network and JACK housekeeping, every frame.
    pub(super) fn poll_network(&mut self) {
        self.audio.collect();
        if let Some(link) = self.link.as_mut() {
            link.poll();
        }
        if self.last_second.elapsed() >= Duration::from_secs(1) {
            self.last_second = Instant::now();
            self.audio.measure_latency();
            self.watch_xruns();
            if self.connect {
                // A keyboard plugged in now gets connected too.
                self.audio.connect_midi();
            }
        }
        let found = self.found();
        self.rejoin(&found);
        self.follow_recorder();
        let m = &self.audio.monitor;
        Monitor::set(&m.mix_gain, fader_gain(self.settings.mix_db));
        Monitor::set(&m.self_gain, fader_gain(self.settings.self_db));
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.5);
        self.last_frame = now;
        let peaks = [Monitor::take_peak(&m.mix_peak), self.remote.last.peak];
        for (meter, peak) in self.meters.iter_mut().zip(peaks) {
            let db = to_db(peak);
            *meter = if db >= *meter {
                db
            } else {
                (*meter - METER_FALL * dt).max(db)
            };
        }
    }

    /// Too many xruns: a twice larger buffer from the next start on.
    fn watch_xruns(&mut self) {
        let (since, count) = self.xrun_window;
        if since.elapsed() < XRUN_WINDOW {
            return;
        }
        let xruns = self.audio.monitor.xruns.load(Relaxed);
        self.xrun_window = (Instant::now(), xruns);
        let buffer = self.audio.buffer_size();
        if xruns.saturating_sub(count) >= XRUNS_TOO_MANY
            && buffer >= self.settings.buffer
            && self.settings.buffer < MAX_BUFFER
        {
            self.settings.buffer = (buffer * 2).min(MAX_BUFFER);
            self.message = format!(
                "Komputer nie nadąża z buforem {buffer} - słychać przerwy. Uruchom program \
                 ponownie: będzie bufor {} (trochę większe opóźnienie).",
                self.settings.buffer
            );
        }
    }

    pub(super) fn network_bar(&mut self, ui: &mut egui::Ui) {
        let found = self.found();
        // Separators would otherwise stretch the bar over the whole window.
        ui.set_max_height(96.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(420.0);
                self.name_row(ui);
                ui.add_space(4.0);
                self.recorder(ui, &found);
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_width(260.0);
                self.transport(ui);
                ui.add_space(4.0);
                self.status_line(ui);
            });
            ui.separator();
            ui.vertical(|ui| {
                level(
                    ui,
                    "Miks",
                    "Głośność tego, co przychodzi z recordera (reszta zespołu)",
                    &mut self.settings.mix_db,
                    self.meters[0],
                );
                level(
                    ui,
                    "Ja",
                    "Głośność perkusji w słuchawkach (bez opóźnienia sieci); \
                     do recordera idzie zawsze pełny poziom",
                    &mut self.settings.self_db,
                    self.meters[1],
                );
            });
        });
    }

    /// The recorder's tempo and grid, and where its timeline is, for the sequencer.
    fn follow_recorder(&mut self) {
        let fresh = |at: Instant| at.elapsed() < TEMPO_FRESH;
        let grid = self
            .link
            .as_ref()
            .and_then(|l| l.tempo)
            .filter(|(_, at)| fresh(*at))
            .map(|(t, _)| Grid {
                bpm: t.bpm(),
                beats_per_bar: t.beats_per_bar,
                origin: t.origin,
            });
        if grid != self.sent_grid && self.remote.send(Command::Session(grid)) {
            self.sent_grid = grid;
        }
        // Without the Sync message (an older recorder) the drums cannot keep to its
        // timeline: they play alone at its tempo.
        let sync = self
            .link
            .as_ref()
            .and_then(|l| l.sync)
            .filter(|(_, at)| fresh(*at))
            .map(|(s, _)| s);
        let m = &self.audio.monitor;
        match sync {
            Some(s) => {
                m.sync_offset
                    .store(s.clock.wrapping_sub(s.position), Relaxed);
                m.sync_playing.store(s.playing(), Relaxed);
            }
            None => m.sync_playing.store(false, Relaxed),
        }
        let follow = self.settings.follow && sync.is_some();
        if follow != self.sent_follow && self.remote.send(Command::Follow(follow)) {
            self.sent_follow = follow;
        }
    }

    /// The recorder can lead the drums (joined, and it sends where its timeline is).
    pub(super) fn can_follow(&self) -> bool {
        self.link
            .as_ref()
            .and_then(|l| l.sync)
            .is_some_and(|(_, at)| at.elapsed() < TEMPO_FRESH)
    }

    fn name_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Twoje imię");
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.settings.name)
                    .char_limit(24)
                    .desired_width(200.0),
            );
            if r.lost_focus() {
                let name = self.settings.name.trim().to_string();
                self.settings.name = if name.is_empty() { host_name() } else { name };
                if let Some(link) = self.link.as_mut() {
                    link.rename(&self.settings.name);
                }
            }
            r.on_hover_text("Tak recorder podpisze Twoje ścieżki");
        });
    }

    fn recorder(&mut self, ui: &mut egui::Ui, found: &[Found]) {
        if let Some(link) = &self.link {
            let tracks = match link.own_tracks().as_slice() {
                [] => String::new(),
                [t] => format!(", ścieżka {t}"),
                [a, .., b] => format!(", ścieżki {a}–{b}"),
            };
            let mut leave = false;
            ui.horizontal(|ui| {
                let (color, text) = if link.answered() {
                    (GREEN, format!("Połączono: {}", link.session))
                } else {
                    (YELLOW, format!("Łączę z: {}…", link.session))
                };
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 6.0, color);
                ui.label(RichText::new(text).strong());
                if ui.button("Rozłącz").clicked() {
                    leave = true;
                }
            });
            ui.label(
                RichText::new(format!(
                    "{} · wejście :{} · kanały {}{tracks}",
                    link.dest.ip(),
                    link.dest.port(),
                    link.channels
                ))
                .weak(),
            );
            if leave {
                self.leave();
            }
            return;
        }
        match &self.discovery {
            Err(e) => {
                ui.colored_label(ORANGE, e);
                return;
            }
            Ok(_) if found.is_empty() => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Szukam recordera w sieci…");
                });
                ui.label(
                    RichText::new("Recorder musi działać w tej samej sieci (Wi-Fi albo kabel).")
                        .weak(),
                );
                return;
            }
            Ok(_) => {}
        }
        let mut join = None;
        for f in found {
            let input = pick_input(&f.announce, &self.settings.name, CHANNELS);
            ui.horizontal(|ui| {
                ui.label(RichText::new(f.session()).strong());
                ui.label(RichText::new(f.ip.to_string()).weak());
                match input {
                    Some(_) => {
                        if ui.button("Dołącz").clicked() {
                            join = Some(f.clone());
                        }
                    }
                    None => {
                        ui.colored_label(ORANGE, "brak wolnego wejścia");
                    }
                }
            });
        }
        if let Some(f) = join {
            self.join(&f);
        }
    }

    /// The light: recording, playing or stopped, with the song's clock.
    fn transport(&self, ui: &mut egui::Ui) {
        let state = self
            .link
            .as_ref()
            .and_then(|l| l.transport)
            .filter(|(_, at)| at.elapsed() < TRANSPORT_TIMEOUT);
        let (fill, icon, text, clock) = match state {
            Some((t, at)) => {
                let mut seconds = t.seconds();
                // Between messages the clock runs on by itself.
                if t.playing() || t.recording() {
                    seconds += at.elapsed().as_secs_f64();
                }
                let clock = format!(
                    "{:02}:{:04.1}",
                    (seconds / 60.0).floor() as u64,
                    seconds % 60.0
                );
                if t.recording() {
                    (RED, Some(Icon::Record), "NAGRYWANIE", clock)
                } else if t.playing() {
                    (
                        Color32::from_rgb(40, 120, 60),
                        Some(Icon::Play),
                        "odtwarzanie",
                        clock,
                    )
                } else {
                    (Color32::from_gray(45), Some(Icon::Stop), "stop", clock)
                }
            }
            None => (Color32::from_gray(30), None, "nie połączono", String::new()),
        };
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(8), fill);
        let mut x = rect.left() + 12.0;
        if let Some(icon) = icon {
            paint_icon(p, icon, Pos2::new(x + 9.0, rect.center().y), 9.0);
            x += 28.0;
        }
        p.text(
            Pos2::new(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(18.0),
            Color32::WHITE,
        );
        p.text(
            rect.right_center() - Vec2::new(12.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            clock,
            egui::FontId::monospace(18.0),
            Color32::WHITE,
        );
    }

    fn status_line(&self, ui: &mut egui::Ui) {
        let xruns = self.audio.monitor.xruns.load(Relaxed);
        let buffer = self.audio.buffer_size();
        let mut parts = vec![format!(
            "{} Hz · bufor {buffer} ({:.1} ms)",
            self.audio.sample_rate,
            buffer as f64 * 1000.0 / self.audio.sample_rate as f64
        )];
        if let Some(link) = &self.link {
            let rx = link.rx.snapshot();
            if rx.stream != 0 {
                let ms = |f: i64| f as f64 * 1000.0 / self.audio.sample_rate as f64;
                parts.push(format!(
                    "odbiór {:.1} ms, zgubione {}, ukryte ramki {}",
                    ms(rx.fill),
                    rx.lost,
                    rx.concealed_frames
                ));
            }
            if rx.rtt_us > 0 {
                parts.push(format!("ping {:.1} ms", rx.rtt_us as f64 / 1000.0));
            }
            if let Some(w) = &link.rt_warning {
                ui.colored_label(
                    ORANGE,
                    "Wątki sieciowe bez priorytetu czasu rzeczywistego - możliwe trzaski. \
                     Naprawa: sudo usermod -aG pipewire $USER, potem wyloguj się i zaloguj.",
                )
                .on_hover_text(w);
            }
        }
        if xruns > 0 {
            parts.push(format!("przerwy dźwięku (xrun): {xruns}"));
        }
        ui.label(RichText::new(parts.join(" · ")).small().weak());
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Record,
    Play,
    Stop,
}

/// Transport symbols, drawn (the font has no such glyphs).
fn paint_icon(p: &egui::Painter, icon: Icon, c: Pos2, r: f32) {
    match icon {
        Icon::Record => {
            p.circle_filled(c, r, Color32::WHITE);
        }
        Icon::Play => {
            let pts = vec![
                c + Vec2::new(-r * 0.7, -r),
                c + Vec2::new(r, 0.0),
                c + Vec2::new(-r * 0.7, r),
            ];
            p.add(egui::Shape::convex_polygon(
                pts,
                Color32::WHITE,
                Stroke::NONE,
            ));
        }
        Icon::Stop => {
            p.rect_filled(
                Rect::from_center_size(c, Vec2::splat(r * 1.6)),
                2.0,
                Color32::WHITE,
            );
        }
    }
}

/// A horizontal level slider with a meter under it; double click sets 0 dB.
fn level(ui: &mut egui::Ui, name: &str, help: &str, db: &mut f32, meter_db: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([40.0, 18.0], egui::Label::new(RichText::new(name).strong()))
            .on_hover_text(help);
        let r = ui
            .add(
                egui::Slider::new(db, FADER_MIN_DB..=FADER_MAX_DB)
                    .show_value(false)
                    .trailing_fill(true),
            )
            .on_hover_text(format!("{help}\nDwuklik: 0 dB"));
        if r.double_clicked() {
            *db = 0.0;
        }
        let text = if *db <= FADER_MIN_DB {
            "−∞".to_string()
        } else {
            format!("{db:+.1} dB")
        };
        ui.label(RichText::new(text).monospace());
    });
    meter(ui, meter_db, Vec2::new(250.0, 6.0));
    ui.add_space(4.0);
}

/// A horizontal level meter: green, yellow from −12 dB, red from −1 dB, a mark at 0 dB.
fn meter(ui: &mut egui::Ui, db: f32, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, Color32::from_gray(30));
    let pos = |d: f32| ((d - METER_FLOOR) / (METER_TOP - METER_FLOOR)).clamp(0.0, 1.0);
    let x = rect.left() + rect.width() * pos(db);
    let color = if db > -1.0 {
        RED
    } else if db > -12.0 {
        YELLOW
    } else {
        GREEN
    };
    p.rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(x, rect.bottom())),
        2.0,
        color,
    );
    let zero = rect.left() + rect.width() * pos(0.0);
    p.line_segment(
        [Pos2::new(zero, rect.top()), Pos2::new(zero, rect.bottom())],
        Stroke::new(1.0, Color32::GRAY),
    );
}
