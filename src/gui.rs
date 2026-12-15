//! The window: the transport and the pattern slots A-H on top, the step grid (a row per
//! instrument, a column per step) in the middle, and the selected instrument, the kit and
//! the mix on the right. Pads: the LPD8, the instrument names (click), or the computer
//! keyboard (A-K: instruments 1-8, Z-",": 9-16, Shift: accent). Space starts and stops.
//! The network bar ([`network`]) joins a recorder, as in kcompanion.

mod network;

pub(crate) use network::host_name;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, Key, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use pcompanion::config::Config;
use pcompanion::engine::{Clocking, Command, Grid, Remote, Report, TEMPO_RANGE};
use pcompanion::kit::{self, INSTRUMENTS, Kit, LEVEL_DB, MIN_DECAY, TUNE, Voicing};
use pcompanion::pattern::{ACCENT, MAX_STEPS, NORMAL, PATTERNS, Pattern, SOFT, SWING};

use crate::audio::Audio;
use crate::discovery::Discovery;
use crate::link::Link;

/// The state is saved this long after the last change (and when the window closes).
const SAVE_AFTER: Duration = Duration::from_secs(2);
/// How long a light stays on after a hit or a MIDI message.
const FLASH: Duration = Duration::from_millis(120);
/// Computer keys of the instruments, in order.
const PAD_KEYS: [Key; INSTRUMENTS] = [
    Key::A,
    Key::S,
    Key::D,
    Key::F,
    Key::G,
    Key::H,
    Key::J,
    Key::K,
    Key::Z,
    Key::X,
    Key::C,
    Key::V,
    Key::B,
    Key::N,
    Key::M,
    Key::Comma,
];
/// Their names, for the window.
const PAD_KEY_NAMES: [&str; INSTRUMENTS] = [
    "A", "S", "D", "F", "G", "H", "J", "K", "Z", "X", "C", "V", "B", "N", "M", ",",
];
const SLOT_NAMES: [&str; PATTERNS] = ["A", "B", "C", "D", "E", "F", "G", "H"];
/// Width of the instrument names before the grid.
const NAME_W: f32 = 150.0;
const ROW_H: f32 = 26.0;

const ACCENT_COLOR: Color32 = Color32::from_rgb(240, 120, 40);
const ON_COLOR: Color32 = Color32::from_rgb(230, 175, 60);
const PLAYHEAD: Color32 = Color32::from_rgb(90, 200, 230);
const RED: Color32 = Color32::from_rgb(220, 50, 50);
const GREEN: Color32 = Color32::from_rgb(70, 190, 90);
const ORANGE: Color32 = Color32::from_rgb(240, 140, 40);

struct App {
    audio: Audio,
    remote: Remote,
    /// The window's copy of the bank, and what the audio side has.
    bank: [Pattern; PATTERNS],
    sent_bank: [Pattern; PATTERNS],
    /// Slot shown in the grid.
    view: usize,
    kit: Kit,
    kits: Vec<PathBuf>,
    sent_voicing: Vec<Voicing>,
    /// Instrument whose settings are shown.
    selected: usize,
    playing: bool,
    recording: bool,
    /// When each instrument last sounded.
    flashes: [Instant; INSTRUMENTS],
    midi_seen: (u32, Instant),
    /// Value painted while dragging over the grid.
    paint: Option<u8>,
    held_keys: [bool; INSTRUMENTS],
    /// Last MIDI note no pad uses (channel 1-based, note).
    unmapped: Option<(u8, u8)>,
    sent_tempo: f32,
    sent_master: f32,
    sent_reverb: (dsp::ReverbSettings, f32),
    /// Everything remembered between runs (the bank is copied in when saving).
    settings: Config,
    config_dir: Option<PathBuf>,
    saved: Config,
    changed_at: Option<Instant>,
    message: String,
    // Network (see `network.rs`).
    discovery: Result<Discovery, String>,
    link: Option<Link>,
    /// The user left the recorder: do not join it again by itself.
    left: bool,
    /// Connect ports by itself (off with `--no-connect`).
    connect: bool,
    last_second: Instant,
    last_frame: Instant,
    /// Start of the current xrun window and the count at its start.
    xrun_window: (Instant, u64),
    /// Headphone meters, dB: the monitor mix and the drums.
    meters: [f32; 2],
    sent_grid: Option<Grid>,
    sent_follow: bool,
    /// `PCOMPANION_SCREENSHOT=file.ppm`: the window saves a picture of itself and closes
    /// (for checking the layout from a script); frames drawn so far.
    screenshot: Option<(PathBuf, u32)>,
}

/// The kit in `dir` (`None`: the built-in one); the built-in one when it cannot be read.
pub fn load_kit(dir: Option<&Path>, sample_rate: u32) -> Kit {
    match dir {
        Some(d) => Kit::load(d, sample_rate).unwrap_or_else(|e| {
            let mut k = Kit::built_in(sample_rate);
            k.problems.push(format!("{e:#}"));
            k
        }),
        None => Kit::built_in(sample_rate),
    }
}

/// Sends the kit's sounds and every saved setting to the audio side.
pub fn send_setup(remote: &mut Remote, config: &Config, kit: &Kit) {
    send_kit(remote, kit);
    for (i, v) in config.voicing.iter().enumerate() {
        remote.send(Command::Voicing(i, *v));
    }
    remote.send(Command::Tempo(config.tempo_bpm));
    remote.send(Command::Master(config.master_db));
    remote.send(Command::ReverbReturn(config.reverb_return));
    remote.set_reverb(&config.reverb);
    remote.send(Command::Pads(config.pads));
    remote.send(Command::Select(config.pattern));
}

fn send_kit(remote: &mut Remote, kit: &Kit) {
    for i in 0..INSTRUMENTS {
        let sound = kit.samples.get(i).cloned().flatten().map(Box::new);
        remote.send(Command::Sound(i, sound, kit.choke[i]));
    }
}

/// The window icon (X11; on Wayland the desktop takes it from `pcompanion.desktop`).
fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/pcompanion-256.png"))
        .unwrap_or_default()
}

/// Runs the window until it is closed; the configuration is saved in `config_dir` a
/// moment after each change and at the end.
pub fn run(
    audio: Audio,
    mut remote: Remote,
    config: Config,
    config_dir: Option<PathBuf>,
    connect: bool,
) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("pcompanion")
            .with_app_id("pcompanion")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([960.0, 640.0])
            .with_icon(icon()),
        ..Default::default()
    };
    let kit = load_kit(config.kit.as_deref(), audio.sample_rate);
    send_setup(&mut remote, &config, &kit);
    let bank = config.bank();
    let message = kit
        .problems
        .first()
        .map(|p| format!("Zestaw: {p}"))
        .unwrap_or_default();
    eframe::run_native(
        "pcompanion",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let past = Instant::now() - Duration::from_secs(10);
            Ok(Box::new(App {
                audio,
                remote,
                bank,
                sent_bank: bank,
                view: config.pattern,
                kits: kit::kits_dir()
                    .map(|d| kit::list_kits(&d))
                    .unwrap_or_default(),
                kit,
                sent_voicing: config.voicing.clone(),
                selected: 0,
                playing: false,
                recording: false,
                flashes: [past; INSTRUMENTS],
                midi_seen: (0, past),
                paint: None,
                held_keys: [false; INSTRUMENTS],
                unmapped: None,
                sent_tempo: config.tempo_bpm,
                sent_master: config.master_db,
                sent_reverb: (config.reverb, config.reverb_return),
                settings: config.clone(),
                config_dir,
                saved: config,
                changed_at: None,
                message,
                discovery: Discovery::start()
                    .map_err(|e| format!("nie mogę nasłuchiwać recorderów na porcie 9499: {e}")),
                link: None,
                left: false,
                connect,
                last_second: past,
                last_frame: Instant::now(),
                // The first seconds are left out: PipeWire switching the buffer clicks.
                xrun_window: (Instant::now() + Duration::from_secs(5), 0),
                meters: [f32::NEG_INFINITY; 2],
                sent_grid: None,
                sent_follow: true,
                screenshot: std::env::var_os("PCOMPANION_SCREENSHOT").map(|p| (p.into(), 0)),
            }))
        }),
    )
}

/// The error alone in a window, when the program cannot start (e.g. no sound server).
pub fn error_window(text: String) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("pcompanion")
            .with_app_id("pcompanion")
            .with_inner_size([520.0, 200.0])
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_ui_native("pcompanion", options, move |ui, _| {
        ui.ctx().set_visuals(egui::Visuals::dark());
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Nie mogę uruchomić dźwięku");
            ui.add_space(8.0);
            ui.label(&text);
        });
    })
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.poll_network();
        if !ctx.egui_wants_keyboard_input() {
            self.computer_keys(&ctx);
        }
        egui::Panel::top("network").show(ui, |ui| {
            ui.add_space(4.0);
            self.network_bar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::top("transport").show(ui, |ui| {
            ui.add_space(6.0);
            self.transport_bar(ui);
            ui.add_space(6.0);
        });
        egui::Panel::bottom("help").show(ui, |ui| {
            ui.add_space(4.0);
            self.help_line(ui);
            ui.add_space(4.0);
        });
        egui::Panel::right("instrument")
            .default_size(300.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.side_panel(ui));
            });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::both().show(ui, |ui| self.grid(ui));
        });
        self.send_changes();
        self.keep_config();
        self.screenshot(&ctx);
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.changed_at = Some(Instant::now() - SAVE_AFTER);
        self.keep_config();
        if let Some(link) = self.link.take() {
            link.close(&mut self.audio);
        }
    }
}

impl App {
    /// See [`App::screenshot`]: after a second of frames the picture is taken, saved as
    /// PPM, and the window closes.
    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = self.screenshot.as_mut() else {
            return;
        };
        *frames += 1;
        if *frames == 60 {
            let (path, ctx2) = (path.clone(), ctx.clone());
            ctx.request_screenshot(move |image| {
                let [w, h] = image.size;
                let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
                for p in &image.pixels {
                    ppm.extend_from_slice(&[p.r(), p.g(), p.b()]);
                }
                if let Err(e) = std::fs::write(&path, ppm) {
                    eprintln!("zrzut okna: {e}");
                }
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
    }

    fn poll(&mut self) {
        for r in self.remote.poll() {
            match r {
                Report::Recorded {
                    pattern,
                    instrument,
                    step,
                    velocity,
                } => {
                    if pattern < PATTERNS {
                        self.bank[pattern].set(instrument, step, velocity);
                        // The audio side wrote it already.
                        self.sent_bank[pattern].set(instrument, step, velocity);
                    }
                }
                Report::UnmappedNote(channel, note) => self.unmapped = Some((channel + 1, note)),
            }
        }
        let now = Instant::now();
        let s = self.remote.last;
        for (i, flash) in self.flashes.iter_mut().enumerate() {
            if s.hits & (1 << i) != 0 {
                *flash = now;
            }
        }
        if s.midi != self.midi_seen.0 {
            self.midi_seen = (s.midi, now);
        }
        self.settings.pattern = s.pattern;
    }

    /// Patterns, voicings and levels changed in the window go to the audio side.
    fn send_changes(&mut self) {
        for slot in 0..PATTERNS {
            if self.bank[slot] != self.sent_bank[slot]
                && self.remote.send(Command::Pattern(slot, self.bank[slot]))
            {
                self.sent_bank[slot] = self.bank[slot];
            }
        }
        for i in 0..INSTRUMENTS {
            let v = self.settings.voicing[i];
            if v != self.sent_voicing[i] && self.remote.send(Command::Voicing(i, v)) {
                self.sent_voicing[i] = v;
            }
        }
        if self.settings.tempo_bpm != self.sent_tempo
            && self.remote.send(Command::Tempo(self.settings.tempo_bpm))
        {
            self.sent_tempo = self.settings.tempo_bpm;
        }
        if self.settings.master_db != self.sent_master
            && self.remote.send(Command::Master(self.settings.master_db))
        {
            self.sent_master = self.settings.master_db;
        }
        let reverb = (self.settings.reverb, self.settings.reverb_return);
        if reverb != self.sent_reverb {
            if reverb.0 != self.sent_reverb.0 {
                self.remote.set_reverb(&reverb.0);
            }
            self.remote.send(Command::ReverbReturn(reverb.1));
            self.sent_reverb = reverb;
        }
    }

    /// Saves the configuration once changes stop for a moment.
    fn keep_config(&mut self) {
        self.settings.set_bank(&self.bank);
        if self.settings == self.saved {
            self.changed_at = None;
            return;
        }
        let since = *self.changed_at.get_or_insert_with(Instant::now);
        if since.elapsed() >= SAVE_AFTER
            && let Some(dir) = &self.config_dir
        {
            if let Err(e) = self.settings.save(dir) {
                self.message = format!("Nie zapisano ustawień: {e:#}");
            }
            self.saved = self.settings.clone();
            self.changed_at = None;
        }
    }

    fn hit(&mut self, i: usize, velocity: u8) {
        if !self.remote.send(Command::Hit(i, velocity)) {
            self.message = "Dźwięk nie odpowiada (JACK?)".into();
        }
        self.flashes[i] = Instant::now();
        self.selected = i;
    }

    fn set_playing(&mut self, on: bool) {
        self.playing = on;
        self.remote.send(Command::Play(on));
    }

    fn computer_keys(&mut self, ctx: &egui::Context) {
        let (keys, shift, space) = ctx.input(|i| {
            let keys: [bool; INSTRUMENTS] = std::array::from_fn(|k| i.key_down(PAD_KEYS[k]));
            (keys, i.modifiers.shift, i.key_pressed(Key::Space))
        });
        for (k, &down) in keys.iter().enumerate() {
            if down && !self.held_keys[k] {
                self.hit(k, if shift { ACCENT } else { NORMAL });
            }
        }
        self.held_keys = keys;
        if space {
            self.set_playing(!self.playing);
        }
    }

    // ---- top: transport and patterns ----

    fn transport_bar(&mut self, ui: &mut egui::Ui) {
        let s = self.remote.last;
        let following = self.settings.follow && self.can_follow();
        ui.horizontal(|ui| {
            let (label, hover) = match (self.playing, following) {
                (false, false) => ("▶  Start", "Start (spacja)"),
                (true, false) => ("■  Stop", "Stop (spacja)"),
                (false, true) => (
                    "▶  Graj z recorderem",
                    "Perkusja zagra, gdy recorder odtwarza albo nagrywa (spacja)",
                ),
                (true, true) => (
                    "■  Nie graj",
                    "Perkusja gra razem z recorderem; kliknij, żeby ją wyciszyć (spacja)",
                ),
            };
            let fill = if self.playing {
                Color32::from_rgb(40, 110, 60)
            } else {
                Color32::from_gray(60)
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(label).size(18.0))
                        .fill(fill)
                        .min_size(Vec2::new(190.0, 34.0)),
                )
                .on_hover_text(hover)
                .clicked()
            {
                self.set_playing(!self.playing);
            }
            let rec_fill = if self.recording {
                RED
            } else {
                Color32::from_gray(60)
            };
            if ui
                .add(
                    egui::Button::new(RichText::new("●  Dogrywaj").size(18.0))
                        .fill(rec_fill)
                        .min_size(Vec2::new(130.0, 34.0)),
                )
                .on_hover_text(
                    "Uderzenia w pady (LPD8, klawiatura, nazwy instrumentów) podczas grania \
                     trafiają do wzorca, wyrównane do najbliższego kroku",
                )
                .clicked()
            {
                self.recording = !self.recording;
                self.remote.send(Command::Record(self.recording));
            }
            ui.separator();
            self.position(ui, s);
            ui.separator();
            self.tempo(ui, s);
            ui.separator();
            ui.checkbox(&mut self.settings.follow, "Z recorderem")
                .on_hover_text(
                    "Po dołączeniu do recordera perkusja gra w jego tempie i takcie, \
                     startuje i staje razem z nim. Bez tego gra sama, w tempie sesji.",
                );
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Wzorce");
            for slot in 0..PATTERNS {
                self.slot_button(ui, slot, s);
            }
            ui.separator();
            self.pattern_settings(ui);
        });
    }

    fn position(&self, ui: &mut egui::Ui, s: pcompanion::engine::Status) {
        let beats_per_bar = self.sent_grid.map_or(4, |g| g.beats_per_bar.max(1) as i64);
        let text = if s.clocking == Clocking::Stopped {
            "–.–".to_string()
        } else {
            let beat = s.beat.max(0.0).floor() as i64;
            format!("{}.{}", beat / beats_per_bar + 1, beat % beats_per_bar + 1)
        };
        let source = match s.clocking {
            Clocking::Recorder => "z recorderem",
            Clocking::Free => "sam",
            Clocking::Stopped => "stoi",
        };
        ui.vertical(|ui| {
            ui.label(RichText::new(text).monospace().size(20.0).strong())
                .on_hover_text("Takt.ćwierćnuta");
            ui.label(RichText::new(source).small().weak());
        });
    }

    fn tempo(&mut self, ui: &mut egui::Ui, s: pcompanion::engine::Status) {
        ui.vertical(|ui| {
            if let Some(g) = self.sent_grid {
                ui.label(
                    RichText::new(format!("{:.1} BPM", g.bpm))
                        .size(18.0)
                        .strong(),
                )
                .on_hover_text("Tempo sesji: ustawia je realizator w recorderze");
                ui.label(RichText::new("tempo sesji").small().weak());
            } else {
                ui.add(
                    egui::DragValue::new(&mut self.settings.tempo_bpm)
                        .range(TEMPO_RANGE.0..=TEMPO_RANGE.1)
                        .speed(0.2)
                        .max_decimals(1)
                        .suffix(" BPM"),
                )
                .on_hover_text("Tempo, gdy perkusja gra sama (po dołączeniu: tempo sesji)");
                ui.label(
                    RichText::new(format!("tempo · {:.0}", s.tempo))
                        .small()
                        .weak(),
                );
            }
        });
    }

    fn slot_button(&mut self, ui: &mut egui::Ui, slot: usize, s: pcompanion::engine::Status) {
        let playing = s.pattern == slot && s.clocking != Clocking::Stopped;
        let queued = s.queued == Some(slot);
        let blink = (ui.input(|i| i.time) * 3.0).fract() < 0.5;
        let fill = if playing {
            Color32::from_rgb(40, 110, 60)
        } else if queued && blink {
            Color32::from_rgb(110, 90, 30)
        } else if self.bank[slot].is_empty() {
            Color32::from_gray(35)
        } else {
            Color32::from_gray(65)
        };
        let mut text = RichText::new(SLOT_NAMES[slot]).size(17.0).strong();
        if slot == self.view {
            text = text.underline();
        }
        let r = ui.add(
            egui::Button::new(text)
                .fill(fill)
                .stroke(if slot == self.view {
                    Stroke::new(2.0, PLAYHEAD)
                } else {
                    Stroke::NONE
                })
                .min_size(Vec2::new(36.0, 30.0)),
        );
        if r.clicked() {
            // Shown and played: when the current pattern ends (at once with Shift).
            self.view = slot;
            let now = ui.input(|i| i.modifiers.shift);
            self.remote.send(if now {
                Command::SelectNow(slot)
            } else {
                Command::Select(slot)
            });
        }
        r.on_hover_text(
            "Kliknij: pokaż i zagraj ten wzorzec po końcu bieżącego (z Shift - od razu)",
        )
        .context_menu(|ui| {
            ui.label(format!("Wzorzec {}", SLOT_NAMES[slot]));
            if ui.button("Skopiuj tutaj wzorzec z widoku").clicked() {
                self.bank[slot] = self.bank[self.view];
                ui.close();
            }
            if ui.button("Wyczyść").clicked() {
                self.bank[slot] = Pattern {
                    notes: [[0; MAX_STEPS]; INSTRUMENTS],
                    ..self.bank[slot]
                };
                ui.close();
            }
        });
    }

    fn pattern_settings(&mut self, ui: &mut egui::Ui) {
        let p = &mut self.bank[self.view];
        ui.label("Kroki");
        let mut length = p.length;
        egui::ComboBox::from_id_salt("length")
            .width(60.0)
            .selected_text(length.to_string())
            .show_ui(ui, |ui| {
                for n in [8u8, 12, 16, 24, 32, 48, 64] {
                    ui.selectable_value(&mut length, n, n.to_string());
                }
            })
            .response
            .on_hover_text("Długość wzorca; dłuższy powtarza to, co już ma");
        if length != p.length {
            *p = p.resized(length);
        }
        ui.label("Podział");
        let names = [(4u8, "1/16"), (3, "1/8 triola"), (2, "1/8")];
        egui::ComboBox::from_id_salt("resolution")
            .width(90.0)
            .selected_text(
                names
                    .iter()
                    .find(|(n, _)| *n == p.steps_per_beat)
                    .map_or("1/16", |(_, t)| *t),
            )
            .show_ui(ui, |ui| {
                for (n, t) in names {
                    ui.selectable_value(&mut p.steps_per_beat, n, t);
                }
            })
            .response
            .on_hover_text("Ile kroków przypada na ćwierćnutę");
        ui.label("Swing");
        ui.add(
            egui::Slider::new(&mut p.swing, SWING.0..=SWING.1)
                .max_decimals(0)
                .suffix(" %"),
        )
        .on_hover_text(
            "Co drugi krok gra później: 50 % równo, ok. 66 % jak triola (shuffle), \
             75 % jak ósemka z kropką",
        );
        if ui
            .button("Wyczyść")
            .on_hover_text("Usuwa wszystkie kroki tego wzorca")
            .clicked()
        {
            p.notes = [[0; MAX_STEPS]; INSTRUMENTS];
        }
    }

    // ---- the grid ----

    fn grid(&mut self, ui: &mut egui::Ui) {
        let s = self.remote.last;
        let view = self.view;
        let length = self.bank[view].length as usize;
        let spb = self.bank[view].steps_per_beat.max(1) as usize;
        let cell_w = ((ui.available_width() - NAME_W - 70.0) / length as f32).clamp(14.0, 40.0);
        let playhead = (s.pattern == view && s.clocking != Clocking::Stopped)
            .then_some(s.step)
            .flatten();
        let now = Instant::now();
        for i in 0..INSTRUMENTS {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                self.row_header(ui, i, now);
                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(cell_w * length as f32, ROW_H),
                    Sense::click_and_drag(),
                );
                self.row_cells(ui, i, rect, cell_w, spb, playhead);
                self.edit_row(ui, &resp, i, rect, cell_w);
            });
        }
        if ui.input(|inp| !inp.pointer.any_down()) {
            self.paint = None;
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "Klik: krok wł./wył. · Shift+klik: akcent · prawy klik: ciszej/głośniej · \
                 przeciągnij, żeby malować",
            )
            .small()
            .weak(),
        );
    }

    fn row_header(&mut self, ui: &mut egui::Ui, i: usize, now: Instant) {
        let lit = now.duration_since(self.flashes[i]) < FLASH;
        let name = match self.kit.names.get(i).map(String::as_str) {
            Some("") | None => "—",
            Some(n) => n,
        };
        let silent = self.kit.samples.get(i).is_none_or(Option::is_none);
        let fill = if lit {
            ON_COLOR
        } else if i == self.selected {
            Color32::from_gray(75)
        } else {
            Color32::from_gray(45)
        };
        let text = RichText::new(format!("{} {name}", PAD_KEY_NAMES[i])).color(if lit {
            Color32::BLACK
        } else if silent {
            Color32::from_gray(110)
        } else {
            Color32::WHITE
        });
        if ui
            .add(
                egui::Button::new(text)
                    .fill(fill)
                    .min_size(Vec2::new(NAME_W, ROW_H))
                    .truncate(),
            )
            .on_hover_text("Kliknij: zagraj i pokaż ustawienia (klawisz obok nazwy też gra)")
            .clicked()
        {
            self.hit(i, NORMAL);
        }
        let v = &mut self.settings.voicing[i];
        let toggle = |ui: &mut egui::Ui, on: &mut bool, label: &str, color: Color32, hover| {
            let r = ui
                .add(
                    egui::Button::new(RichText::new(label).strong())
                        .fill(if *on { color } else { Color32::from_gray(45) })
                        .min_size(Vec2::new(26.0, ROW_H)),
                )
                .on_hover_text(hover);
            if r.clicked() {
                *on = !*on;
            }
        };
        toggle(ui, &mut v.mute, "M", ORANGE, "Wycisz ten instrument");
        toggle(
            ui,
            &mut v.solo,
            "S",
            GREEN,
            "Solo: słychać tylko instrumenty z solo",
        );
    }

    fn row_cells(
        &self,
        ui: &egui::Ui,
        i: usize,
        rect: Rect,
        cell_w: f32,
        spb: usize,
        playhead: Option<usize>,
    ) {
        let p = &self.bank[self.view];
        let painter = ui.painter_at(rect);
        for k in 0..p.length as usize {
            let cell = Rect::from_min_size(
                Pos2::new(rect.left() + k as f32 * cell_w, rect.top()),
                Vec2::new(cell_w, ROW_H),
            )
            .shrink(1.5);
            // Beats alternate in shade, so the grid reads in groups.
            let base = if (k / spb).is_multiple_of(2) {
                Color32::from_gray(52)
            } else {
                Color32::from_gray(40)
            };
            let v = p.get(i, k);
            let fill = match v {
                0 => base,
                v if v >= ACCENT => ACCENT_COLOR,
                v => {
                    let t = v as f32 / 127.0;
                    Color32::from_rgb(
                        (90.0 + 140.0 * t) as u8,
                        (70.0 + 105.0 * t) as u8,
                        (30.0 + 30.0 * t) as u8,
                    )
                }
            };
            painter.rect_filled(cell, CornerRadius::same(3), fill);
            if playhead == Some(k) {
                painter.rect_stroke(
                    cell,
                    CornerRadius::same(3),
                    Stroke::new(2.0, PLAYHEAD),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }

    /// Clicks and drags on a row of cells.
    fn edit_row(&mut self, ui: &egui::Ui, resp: &egui::Response, i: usize, rect: Rect, w: f32) {
        let pointer = ui.input(|inp| inp.pointer.interact_pos());
        let shift = ui.input(|inp| inp.modifiers.shift);
        let length = self.bank[self.view].length as usize;
        let step_at = |pos: Pos2| -> Option<usize> {
            rect.contains(pos)
                .then(|| ((pos.x - rect.left()) / w) as usize)
                .filter(|&k| k < length)
        };
        let p = &mut self.bank[self.view];
        if resp.secondary_clicked()
            && let Some(k) = pointer.and_then(step_at)
        {
            // Softer, normal, accent, round again.
            let next = match p.get(i, k) {
                0 => SOFT,
                v if v < NORMAL => NORMAL,
                v if v < ACCENT => ACCENT,
                _ => SOFT,
            };
            p.set(i, k, next);
            return;
        }
        if (resp.drag_started() || resp.clicked())
            && let Some(k) = pointer.and_then(step_at)
        {
            let value = if shift {
                ACCENT
            } else if p.get(i, k) == 0 {
                NORMAL
            } else {
                0
            };
            self.paint = Some(value);
            p.set(i, k, value);
            if value > 0 && !self.playing {
                // Hear what is put in.
                let _ = self.remote.send(Command::Hit(i, value));
            }
        }
        // Painting continues into other cells (also of other rows) while the button is held.
        if let (Some(value), Some(pos)) = (self.paint, pointer)
            && ui.input(|inp| inp.pointer.primary_down())
            && let Some(k) = step_at(pos)
        {
            p.set(i, k, value);
        }
    }

    // ---- right: instrument, kit, mix ----

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let i = self.selected;
        let name = self
            .kit
            .names
            .get(i)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Instrument {}", i + 1));
        ui.heading(format!("{}. {name}", i + 1));
        let v = &mut self.settings.voicing[i];
        egui::Grid::new("voicing").num_columns(2).show(ui, |ui| {
            ui.label("Głośność");
            ui.add(
                egui::Slider::new(&mut v.level_db, LEVEL_DB.0..=LEVEL_DB.1)
                    .max_decimals(1)
                    .suffix(" dB"),
            );
            ui.end_row();
            ui.label("Panorama");
            ui.add(egui::Slider::new(&mut v.pan, -1.0..=1.0).max_decimals(2))
                .on_hover_text("−1 lewo, 0 środek, 1 prawo");
            ui.end_row();
            ui.label("Strój");
            ui.add(
                egui::Slider::new(&mut v.tune, TUNE.0..=TUNE.1)
                    .max_decimals(1)
                    .suffix(" pt"),
            )
            .on_hover_text("Półtony: wyżej znaczy też krócej, jak w samplerze");
            ui.end_row();
            ui.label("Wybrzmienie");
            ui.add(egui::Slider::new(&mut v.decay, MIN_DECAY..=1.0).max_decimals(2))
                .on_hover_text("Jaka część dźwięku wybrzmiewa (1 = cały)");
            ui.end_row();
            ui.label("Pogłos");
            ui.add(egui::Slider::new(&mut v.reverb, 0.0..=1.0).max_decimals(2))
                .on_hover_text("Ile tego instrumentu idzie do pogłosu");
            ui.end_row();
        });
        if ui.button("Przywróć domyślne").clicked() {
            self.settings.voicing[i] = Voicing::default();
        }
        ui.separator();
        self.kit_section(ui);
        ui.separator();
        self.mix_section(ui);
        ui.separator();
        self.pads_section(ui);
    }

    fn kit_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Zestaw");
        let current = self.kit.info.name.clone();
        let mut choice: Option<Option<PathBuf>> = None;
        egui::ComboBox::from_id_salt("kit")
            .width(260.0)
            .selected_text(&current)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(self.kit.dir.is_none(), kit::BUILT_IN)
                    .clicked()
                {
                    choice = Some(None);
                }
                for d in &self.kits {
                    let name = d
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if ui
                        .selectable_label(self.kit.dir.as_ref() == Some(d), name)
                        .clicked()
                    {
                        choice = Some(Some(d.clone()));
                    }
                }
            });
        ui.horizontal(|ui| {
            if ui
                .button("Wczytaj ponownie")
                .on_hover_text("Odświeża listę zestawów i wczytuje bieżący jeszcze raz")
                .clicked()
            {
                self.kits = kit::kits_dir()
                    .map(|d| kit::list_kits(&d))
                    .unwrap_or_default();
                choice = Some(self.kit.dir.clone());
            }
            if let Some(dir) = kit::kits_dir()
                && ui
                    .button("Katalog zestawów")
                    .on_hover_text(format!(
                        "{}\nKażdy zestaw to podkatalog z plikami WAV i (opcjonalnie) \
                         kit.json z nazwami, autorem i licencją",
                        dir.display()
                    ))
                    .clicked()
            {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
            }
        });
        if let Some(dir) = choice {
            self.kit = load_kit(dir.as_deref(), self.audio.sample_rate);
            send_kit(&mut self.remote, &self.kit);
            self.settings.kit = self.kit.dir.clone();
            self.message = self
                .kit
                .problems
                .first()
                .map(|p| format!("Zestaw: {p}"))
                .unwrap_or_default();
        }
        let info = &self.kit.info;
        let line = |ui: &mut egui::Ui, label: &str, text: &str| {
            if !text.is_empty() {
                ui.label(RichText::new(format!("{label}: {text}")).small());
            }
        };
        line(ui, "Autor", &info.author);
        line(ui, "Licencja", &info.license);
        line(ui, "Źródło", &info.source);
        for p in &self.kit.problems {
            ui.colored_label(ORANGE, RichText::new(p).small());
        }
    }

    fn mix_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Miks");
        let c = &mut self.settings;
        egui::Grid::new("mix").num_columns(2).show(ui, |ui| {
            ui.label("Głośność");
            ui.add(
                egui::Slider::new(&mut c.master_db, -40.0..=6.0)
                    .max_decimals(1)
                    .suffix(" dB"),
            );
            ui.end_row();
            ui.label("Pogłos");
            ui.add(egui::Slider::new(&mut c.reverb_return, 0.0..=1.0).max_decimals(2))
                .on_hover_text("Głośność powrotu pogłosu");
            ui.end_row();
            ui.label("Sala");
            ui.add(
                egui::Slider::new(&mut c.reverb.room_m, 5.0..=60.0)
                    .max_decimals(0)
                    .suffix(" m"),
            );
            ui.end_row();
            ui.label("Czas");
            ui.add(
                egui::Slider::new(&mut c.reverb.time_s, 0.3..=6.0)
                    .max_decimals(1)
                    .suffix(" s"),
            );
            ui.end_row();
            ui.label("Tłumienie");
            ui.add(egui::Slider::new(&mut c.reverb.damping, 0.0..=1.0).max_decimals(2))
                .on_hover_text("0 jasny, 1 ciemny");
            ui.end_row();
        });
        let s = self.remote.last;
        let limiting = s.limiter < 0.99;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            let color = if s.limiter < 0.7 {
                RED
            } else if limiting {
                ORANGE
            } else {
                Color32::from_gray(60)
            };
            ui.painter().circle_filled(rect.center(), 6.0, color);
            ui.label("Limiter")
                .on_hover_text("Świeci, gdy suma jest za głośna i limiter ją ścisza");
            ui.label(RichText::new(format!("głosy: {}", s.voices)).weak());
        });
    }

    fn pads_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Pady MIDI");
        let lit = self.midi_seen.1.elapsed() < FLASH;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            let color = if lit { GREEN } else { Color32::from_gray(60) };
            ui.painter().circle_filled(rect.center(), 6.0, color);
            ui.label("MIDI");
        });
        let pads = &mut self.settings.pads;
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Kanał LPD8");
            changed |= ui
                .add(egui::DragValue::new(&mut pads.channel).range(1..=15))
                .on_hover_text(
                    "Program 1 kontrolera na tym kanale gra instrumenty 1-8, \
                     program 2 na następnym - 9-16",
                )
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("Nuty padów");
            for n in pads.notes.iter_mut() {
                changed |= ui.add(egui::DragValue::new(n).range(0..=127)).changed();
            }
        });
        changed |= ui
            .checkbox(&mut pads.general_midi, "Perkusja General MIDI na kanale 10")
            .changed();
        if changed {
            self.remote.send(Command::Pads(*pads));
        }
        if let Some((channel, note)) = self.unmapped {
            ui.label(
                RichText::new(format!(
                    "Nieprzypisana nuta {note} na kanale {channel} - wpisz ją wyżej, \
                     jeśli to pad"
                ))
                .small()
                .color(ORANGE),
            );
        }
    }

    fn help_line(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(
                    "Klawisze A–K: instrumenty 1–8 · Z–,: 9–16 · Shift: akcent · \
                     Spacja: start/stop",
                )
                .weak(),
            );
            if !self.message.is_empty() {
                ui.separator();
                ui.colored_label(ORANGE, &self.message);
                if ui.small_button("✕").clicked() {
                    self.message.clear();
                }
            }
        });
    }
}
