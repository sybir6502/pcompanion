//! Finding recorders: they broadcast an [`Announce`] on [`DISCOVERY_PORT`] about once a
//! second. A thread listens and keeps the list the window shows.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use netaudio::packet::{Decoded, decode};
use netaudio::{Announce, AudioChunk, Control, DISCOVERY_PORT, INPUT_BUSY, InputInfo};

/// A recorder counts as gone when it has not announced itself for this long.
const GONE: Duration = Duration::from_secs(4);

/// A recorder heard on the network.
#[derive(Clone, Debug)]
pub struct Found {
    pub ip: IpAddr,
    pub announce: Announce,
    pub seen: Instant,
}

impl Found {
    /// The recorder's project name.
    pub fn session(&self) -> &str {
        self.announce.name.as_str()
    }
}

/// Recorders heard lately, kept up to date by a listening thread (it ends with this).
pub struct Discovery {
    found: Arc<Mutex<Vec<Found>>>,
    stop: Arc<AtomicBool>,
}

impl Discovery {
    /// Starts listening; `Err` when the port cannot be opened.
    pub fn start() -> std::io::Result<Discovery> {
        let socket = listen_socket()?;
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;
        let d = Discovery {
            found: Arc::default(),
            stop: Arc::default(),
        };
        let (found, stop) = (d.found.clone(), d.stop.clone());
        std::thread::Builder::new()
            .name("discovery".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
                let mut chunk = Box::new(AudioChunk::EMPTY);
                while !stop.load(Relaxed) {
                    let Ok((n, from)) = socket.recv_from(&mut buf) else {
                        continue;
                    };
                    if let Ok(Decoded::Control(Control::Announce(a))) =
                        decode(&buf[..n], &mut chunk)
                        && let Ok(mut list) = found.lock()
                    {
                        note(&mut list, from.ip(), a, Instant::now());
                    }
                }
            })?;
        Ok(d)
    }

    /// Recorders heard lately, by project name.
    pub fn list(&self) -> Vec<Found> {
        let mut list = match self.found.lock() {
            Ok(mut l) => {
                l.retain(|f| f.seen.elapsed() < GONE);
                l.clone()
            }
            Err(_) => Vec::new(),
        };
        list.sort_by(|a, b| a.session().cmp(b.session()).then(a.ip.cmp(&b.ip)));
        list
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// Port 9499 for everyone on this computer (several programs may listen).
fn listen_socket() -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).into())?;
    Ok(s.into())
}

/// Adds or refreshes a recorder in the list.
fn note(list: &mut Vec<Found>, ip: IpAddr, announce: Announce, now: Instant) {
    match list
        .iter_mut()
        .find(|f| f.ip == ip && f.announce.name == announce.name)
    {
        Some(f) => {
            f.announce = announce;
            f.seen = now;
        }
        None => list.push(Found {
            ip,
            announce,
            seen: now,
        }),
    }
}

/// The input to stream to: the one taken under `name` (we were there before a restart),
/// else the first free one with room for `channels`, else the first free one.
pub fn pick_input(a: &Announce, name: &str, channels: usize) -> Option<InputInfo> {
    let inputs = a.valid();
    let free = |i: &&InputInfo| i.flags & INPUT_BUSY == 0;
    inputs
        .iter()
        .find(|i| i.flags & INPUT_BUSY != 0 && !name.is_empty() && i.name.as_str() == name)
        .or_else(|| {
            inputs
                .iter()
                .filter(free)
                .find(|i| i.channels as usize >= channels)
        })
        .or_else(|| inputs.iter().find(free))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use netaudio::Name;

    fn announce(inputs: &[(u16, u8, bool, &str)]) -> Announce {
        let mut a = Announce {
            name: Name::new("Próba"),
            rate: 48_000,
            count: inputs.len() as u8,
            ..Announce::default()
        };
        for (slot, &(port, channels, busy, name)) in a.inputs.iter_mut().zip(inputs) {
            *slot = InputInfo {
                port,
                channels,
                flags: if busy { INPUT_BUSY } else { 0 },
                name: Name::new(name),
            };
        }
        a
    }

    #[test]
    fn a_free_input_is_picked_or_our_own_again() {
        let a = announce(&[
            (9501, 2, true, "Tomek"),
            (9502, 1, false, ""),
            (9503, 2, false, ""),
        ]);
        assert_eq!(pick_input(&a, "Ania", 1).map(|i| i.port), Some(9502));
        // Two channels go where both fit.
        assert_eq!(pick_input(&a, "Ania", 2).map(|i| i.port), Some(9503));
        // After a restart our input is still ours.
        assert_eq!(pick_input(&a, "Tomek", 2).map(|i| i.port), Some(9501));
        // A smaller input is better than none.
        let a = announce(&[(9501, 2, true, "Tomek"), (9502, 1, false, "")]);
        assert_eq!(pick_input(&a, "Ania", 2).map(|i| i.port), Some(9502));
        let a = announce(&[(9501, 2, true, "Tomek")]);
        assert_eq!(pick_input(&a, "Ania", 1), None);
        assert_eq!(pick_input(&a, "", 1), None);
    }

    #[test]
    fn recorders_are_listed_once_and_forgotten_when_silent() {
        let mut list = Vec::new();
        let ip: IpAddr = "192.168.0.5".parse().unwrap();
        let t = Instant::now();
        note(&mut list, ip, announce(&[(9501, 2, false, "")]), t);
        note(&mut list, ip, announce(&[(9501, 2, true, "Ania")]), t);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].announce.inputs[0].flags, INPUT_BUSY);
        let d = Discovery {
            found: Arc::new(Mutex::new(list)),
            stop: Arc::default(),
        };
        assert_eq!(d.list().len(), 1);
        d.found.lock().unwrap()[0].seen = t - GONE * 2;
        assert!(d.list().is_empty());
    }
}
