//! pcompanion: a drum machine, a node of the recorder on a LAN. The drums go to the
//! recorder and the headphones; the program finds the recorder by itself, plays in time
//! with its timeline and plays the monitor mix that comes back.
//! `--headless` plays without a window (and without the network; Enter quits),
//! `--no-connect` leaves the JACK ports unconnected.

mod audio;
mod discovery;
mod gui;
mod link;

use std::io::BufRead;

use pcompanion::config::{Config, config_dir};

// In debug builds any allocation inside the audio callback aborts the program.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// Asks PipeWire for a small sound buffer while this program runs. JACK clients cannot
/// change it otherwise; this setting belongs to our node alone and ends with it. Left alone
/// when the user set `PIPEWIRE_PROPS` (and without PipeWire it does nothing).
fn ask_for_buffer(frames: u32) {
    if std::env::var_os("PIPEWIRE_PROPS").is_none() {
        let props = format!("{{ node.force-quantum = {frames} }}");
        // SAFETY: called first in `main`, before any other thread exists.
        unsafe { std::env::set_var("PIPEWIRE_PROPS", props) };
    }
}

fn main() -> anyhow::Result<()> {
    let dir = config_dir();
    let mut config = dir.as_deref().map(Config::load).unwrap_or_default();
    ask_for_buffer(config.buffer);
    if config.name.is_empty() {
        config.name = gui::host_name();
    }
    let headless = std::env::args().skip(1).any(|a| a == "--headless");
    let connect = !std::env::args().skip(1).any(|a| a == "--no-connect");
    let (audio, mut remote) = match audio::Audio::start(&config.bank()) {
        Ok(started) => started,
        Err(e) => {
            eprintln!("{e:#}");
            if headless {
                return Err(e);
            }
            return gui::error_window(format!("{e:#}"))
                .map_err(|e| anyhow::anyhow!("nie udało się otworzyć okna: {e}"));
        }
    };
    if connect {
        audio.connect_headphones();
        audio.connect_midi();
    }
    if headless {
        // Headless: the saved kit and settings, pads only (the sequencer stays stopped).
        let kit = gui::load_kit(config.kit.as_deref(), audio.sample_rate);
        gui::send_setup(&mut remote, &config, &kit);
        println!("pcompanion: {} Hz. Enter kończy.", audio.sample_rate);
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line)?;
        drop(remote);
        if read == 0 {
            // No terminal: run until killed.
            loop {
                std::thread::park();
            }
        }
        return Ok(());
    }
    gui::run(audio, remote, config, dir, connect)
        .map_err(|e| anyhow::anyhow!("nie udało się otworzyć okna: {e}"))
}
