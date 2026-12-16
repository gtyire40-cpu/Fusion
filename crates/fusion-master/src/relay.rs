//! Alfa 1b: the packets of each run's private network, carried between the
//! Workers of that run. Every job of a run (`fusion master submit
//! --network NAME`) has an address in it; a Worker sends the packets its
//! jobs write and the Master forwards each to the Worker of the job with
//! its destination address, only when its source address is a job of the
//! sending Worker in the same run. So a Worker reaches no one outside its
//! runs, and cannot pretend to be another member.
//!
//! shortcut: every packet goes through the Master; direct Worker-to-Worker
//! links come once `fusion doctor` can check their port (all three test
//! machines block incoming connections).

use std::{
    collections::HashMap,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use fusion_proto::v1::PeerFrame;
use tokio::sync::mpsc;
use tonic::Status;

/// Frames waiting for one Worker. When it is full, frames are dropped, as a
/// busy network drops packets; TCP inside the run sends them again.
const QUEUE: usize = 256;

pub(crate) type Link = mpsc::Sender<Result<PeerFrame, Status>>;
/// For each run, the node of each address.
type Runs = HashMap<String, HashMap<Ipv4Addr, String>>;
/// How long a Worker must have been without its link before its members
/// count as gone: a Master restart or a short cut must not end their
/// connections.
const GONE: Duration = Duration::from_secs(10);

pub(crate) struct Relay {
    links: Mutex<HashMap<String, Link>>,
    runs: Mutex<Runs>,
    /// Since when each Worker without a link has had none.
    lost: Mutex<HashMap<String, Instant>>,
    started: Instant,
}

impl Default for Relay {
    fn default() -> Self {
        Self {
            links: Mutex::default(),
            runs: Mutex::default(),
            lost: Mutex::default(),
            started: Instant::now(),
        }
    }
}

impl Relay {
    /// The link of `node`, replacing an earlier one (which then closes).
    pub(crate) fn open(&self, node: &str) -> (Link, mpsc::Receiver<Result<PeerFrame, Status>>) {
        let (link, frames) = mpsc::channel(QUEUE);
        self.links
            .lock()
            .expect("relay lock")
            .insert(node.to_owned(), link.clone());
        self.lost.lock().expect("relay lock").remove(node);
        (link, frames)
    }

    /// Forgets `link` unless a newer link of `node` replaced it.
    pub(crate) fn close(&self, node: &str, link: &Link) {
        let mut links = self.links.lock().expect("relay lock");
        if links.get(node).is_some_and(|open| open.same_channel(link)) {
            links.remove(node);
            self.lost
                .lock()
                .expect("relay lock")
                .insert(node.to_owned(), Instant::now());
        }
    }

    fn set_runs(&self, runs: Runs) {
        *self.runs.lock().expect("relay lock") = runs;
    }

    /// Sends the packets of `frame` from `from` on, each to the Worker of
    /// its destination in the frame's run. Returns how many it dropped.
    /// For a destination that is not there (no member has it, or its
    /// Worker has had no link for [`GONE`]), the sender gets an answer that
    /// ends its connection at once (see [`unreachable`]) instead of waiting.
    pub(crate) fn forward(&self, from: &str, frame: PeerFrame) -> usize {
        let mut out: HashMap<String, Vec<Vec<u8>>> = HashMap::new();
        let mut back = Vec::new();
        let mut dropped = 0;
        {
            let runs = self.runs.lock().expect("relay lock");
            let members = runs.get(&frame.run_id);
            for packet in frame.packets {
                let node = |address| members.and_then(|members| members.get(&address));
                match ends(&packet) {
                    Some((source, destination))
                        if node(source).is_some_and(|node| node == from) =>
                    {
                        match node(destination) {
                            Some(to) => out.entry(to.clone()).or_default().push(packet),
                            None => {
                                dropped += 1;
                                back.extend(unreachable(&packet));
                            }
                        }
                    }
                    _ => dropped += 1,
                }
            }
        }
        let links = self.links.lock().expect("relay lock");
        for (to, packets) in out {
            let count = packets.len();
            let Some(link) = links.get(&to) else {
                dropped += count;
                let since = self.lost.lock().expect("relay lock").get(&to).copied();
                if since.unwrap_or(self.started).elapsed() >= GONE {
                    back.extend(packets.iter().filter_map(|packet| unreachable(packet)));
                }
                continue;
            };
            let frame = PeerFrame {
                run_id: frame.run_id.clone(),
                node_id: from.to_owned(),
                packets,
            };
            // Full: dropped as on a busy network, with no answer.
            if link.try_send(Ok(frame)).is_err() {
                dropped += count;
            }
        }
        if let (false, Some(link)) = (back.is_empty(), links.get(from)) {
            let _ = link.try_send(Ok(PeerFrame {
                run_id: frame.run_id,
                node_id: String::new(),
                packets: back,
            }));
        }
        dropped
    }
}

/// Source and destination of an IPv4 packet.
pub(crate) fn ends(packet: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr)> {
    if packet.len() < 20 || packet[0] >> 4 != 4 {
        return None;
    }
    let address =
        |at: usize| Ipv4Addr::new(packet[at], packet[at + 1], packet[at + 2], packet[at + 3]);
    Some((address(12), address(16)))
}

/// The answer to `packet` for a destination that is gone, from it back to
/// its source: a TCP reset, which ends a connection at once (on a real
/// network one to a machine that went off waits for minutes), or else
/// ICMP "host unreachable". None to a reset or an ICMP error.
fn unreachable(packet: &[u8]) -> Option<Vec<u8>> {
    let header = usize::from(packet[0] & 0x0f) * 4;
    if header < 20 || packet.len() < header {
        return None;
    }
    let (source, destination) = (&packet[12..16], &packet[16..20]);
    if packet[9] == 6 {
        let tcp = packet.get(header..header + 20)?;
        let flags = tcp[13];
        if flags & 0x04 != 0 {
            return None;
        }
        let number =
            |at: usize| u32::from_be_bytes([tcp[at], tcp[at + 1], tcp[at + 2], tcp[at + 3]]);
        let total = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
        let data = total.saturating_sub(header + usize::from(tcp[12] >> 4) * 4);
        // RFC 793: a reset takes its sequence from the ACK it answers, or
        // acknowledges what came (SYN and FIN count one each).
        let (seq, ack, answer_flags) = if flags & 0x10 != 0 {
            (number(8), 0, 0x04)
        } else {
            let length = data as u32 + u32::from(flags & 0x02 != 0) + u32::from(flags & 0x01 != 0);
            (0, number(4).wrapping_add(length), 0x14)
        };
        let mut reset = Vec::with_capacity(20);
        reset.extend_from_slice(&tcp[2..4]);
        reset.extend_from_slice(&tcp[0..2]);
        reset.extend_from_slice(&seq.to_be_bytes());
        reset.extend_from_slice(&ack.to_be_bytes());
        reset.extend_from_slice(&[5 << 4, answer_flags, 0, 0, 0, 0, 0, 0]);
        let mut pseudo = [destination, source, &[0, 6, 0, 20]].concat();
        pseudo.extend_from_slice(&reset);
        let sum = checksum(&pseudo);
        reset[16..18].copy_from_slice(&sum.to_be_bytes());
        return Some(ipv4(destination, source, 6, &reset));
    }
    // ICMP that is not an echo request: an error or a reply.
    if packet[9] == 1 && packet.get(header) != Some(&8) {
        return None;
    }
    let quoted = &packet[..packet.len().min(header + 8)];
    let mut icmp = vec![3, 1, 0, 0, 0, 0, 0, 0];
    icmp.extend_from_slice(quoted);
    let sum = checksum(&icmp);
    icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    Some(ipv4(destination, source, 1, &icmp))
}

/// An IPv4 packet with this payload.
fn ipv4(source: &[u8], destination: &[u8], protocol: u8, payload: &[u8]) -> Vec<u8> {
    let total = (20 + payload.len()) as u16;
    let mut packet = vec![0x45, 0];
    packet.extend_from_slice(&total.to_be_bytes());
    packet.extend_from_slice(&[0, 0, 0, 0, 64, protocol, 0, 0]);
    packet.extend_from_slice(source);
    packet.extend_from_slice(destination);
    let sum = checksum(&packet);
    packet[10..12].copy_from_slice(&sum.to_be_bytes());
    packet.extend_from_slice(payload);
    packet
}

/// The Internet checksum (RFC 1071).
fn checksum(bytes: &[u8]) -> u16 {
    let mut sum: u32 = bytes
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)])))
        .sum();
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// Keeps the relay's runs in step with the jobs in the database: a job of
/// a run is a member while it is dispatched or running.
/// One connection for its whole life: opening one checks the schema.
pub(crate) fn follow_runs(data_dir: PathBuf, relay: Arc<Relay>) {
    std::thread::spawn(move || {
        let mut connection = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if connection.is_none() {
                connection = crate::open_database(&data_dir).ok();
            }
            match connection.as_ref().map(read_runs) {
                Some(Ok(runs)) => relay.set_runs(runs),
                // Opened again next time.
                Some(Err(_)) => connection = None,
                None => {}
            }
        }
    });
}

fn read_runs(connection: &rusqlite::Connection) -> anyhow::Result<Runs> {
    let mut statement = connection.prepare_cached(
        "SELECT run_id, net_address, node_id FROM jobs
         WHERE run_id IS NOT NULL AND state IN ('dispatched', 'running')",
    )?;
    let mut runs = Runs::new();
    for row in statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })? {
        let (run, address, node) = row?;
        if let Some(Ok(address)) = address.split('/').next().map(str::parse) {
            runs.entry(run).or_default().insert(address, node);
        }
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(from: [u8; 4], to: [u8; 4]) -> Vec<u8> {
        let mut packet = vec![0x45; 20];
        packet[12..16].copy_from_slice(&from);
        packet[16..20].copy_from_slice(&to);
        packet
    }

    fn frame(run: &str, packets: Vec<Vec<u8>>) -> PeerFrame {
        PeerFrame {
            run_id: run.into(),
            node_id: String::new(),
            packets,
        }
    }

    fn relay() -> Relay {
        let relay = Relay::default();
        let member = |last, node: &str| (Ipv4Addr::new(10, 77, 0, last), node.to_owned());
        relay.set_runs(Runs::from([
            (
                "one".into(),
                HashMap::from([member(1, "a"), member(2, "b")]),
            ),
            (
                "two".into(),
                HashMap::from([member(1, "c"), member(2, "d")]),
            ),
        ]));
        relay
    }

    #[test]
    fn packets_only_travel_inside_a_run() {
        let relay = relay();
        let (_b, mut to_b) = relay.open("b");
        let (_d, mut to_d) = relay.open("d");
        let a_to_b = packet([10, 77, 0, 1], [10, 77, 0, 2]);

        assert_eq!(relay.forward("a", frame("one", vec![a_to_b.clone()])), 0);
        let got = to_b.try_recv().unwrap().unwrap();
        assert_eq!((got.run_id.as_str(), got.node_id.as_str()), ("one", "a"));
        assert_eq!(got.packets, vec![a_to_b.clone()]);

        // Another run's member, a sender not in the run, a forged source,
        // an unknown destination, an unknown run, and not an IPv4 packet.
        assert_eq!(relay.forward("a", frame("two", vec![a_to_b.clone()])), 1);
        assert_eq!(relay.forward("c", frame("one", vec![a_to_b.clone()])), 1);
        assert_eq!(relay.forward("b", frame("one", vec![a_to_b.clone()])), 1);
        let nowhere = packet([10, 77, 0, 1], [192, 168, 1, 1]);
        assert_eq!(relay.forward("a", frame("one", vec![nowhere])), 1);
        assert_eq!(relay.forward("a", frame("nine", vec![a_to_b.clone()])), 1);
        assert_eq!(relay.forward("a", frame("one", vec![vec![0x60; 40]])), 1);
        assert!(to_b.try_recv().is_err() && to_d.try_recv().is_err());

        // A run that ended.
        relay.set_runs(Runs::new());
        assert_eq!(relay.forward("a", frame("one", vec![a_to_b])), 1);
    }

    #[test]
    fn a_sender_hears_when_its_destination_is_gone() {
        let relay = relay();
        let (_a, mut to_a) = relay.open("a");
        let a_to_b = packet([10, 77, 0, 1], [10, 77, 0, 2]);
        // b's Worker just lost its link: it may come back, no answer yet.
        let (b, _) = relay.open("b");
        relay.close("b", &b);
        assert_eq!(relay.forward("a", frame("one", vec![a_to_b.clone()])), 1);
        assert!(to_a.try_recv().is_err());
        // Then long enough without it: the member's machine went away.
        relay
            .lost
            .lock()
            .unwrap()
            .insert("b".into(), Instant::now() - GONE);
        assert_eq!(relay.forward("a", frame("one", vec![a_to_b.clone()])), 1);
        let answer = to_a.try_recv().unwrap().unwrap().packets.remove(0);
        assert_eq!(
            ends(&answer),
            Some((Ipv4Addr::new(10, 77, 0, 2), Ipv4Addr::new(10, 77, 0, 1)))
        );
        assert_eq!((answer[9], answer[20], answer[21]), (1, 3, 1));
        assert_eq!(checksum(&answer[..20]), 0, "IP header checksum");
        assert_eq!(checksum(&answer[20..]), 0, "ICMP checksum");
        assert_eq!(&answer[28..48], &a_to_b[..20]);
        // An unknown address in the run is unreachable too.
        let nowhere = packet([10, 77, 0, 1], [10, 77, 0, 9]);
        assert_eq!(relay.forward("a", frame("one", vec![nowhere])), 1);
        assert!(to_a.try_recv().is_ok());
        // An ICMP error gets no answer, nor does a member of another run.
        let mut error = packet([10, 77, 0, 1], [10, 77, 0, 9]);
        error[9] = 1;
        error.extend_from_slice(&[3, 3, 0, 0]);
        assert_eq!(relay.forward("a", frame("one", vec![error])), 1);
        assert_eq!(relay.forward("a", frame("two", vec![a_to_b])), 1);
        assert!(to_a.try_recv().is_err());
    }

    #[test]
    fn a_connection_to_a_gone_member_is_reset() {
        let tcp = |flags: u8| {
            let mut packet = ipv4(&[10, 77, 0, 1], &[10, 77, 0, 2], 6, &[0; 20]);
            packet[20..22].copy_from_slice(&1000u16.to_be_bytes());
            packet[22..24].copy_from_slice(&6379u16.to_be_bytes());
            packet[24..28].copy_from_slice(&5u32.to_be_bytes());
            packet[28..32].copy_from_slice(&77u32.to_be_bytes());
            packet[32] = 5 << 4;
            packet[33] = flags;
            packet
        };
        let valid = |reset: &[u8]| {
            let pseudo = [&reset[12..20], &[0, 6, 0, 20], &reset[20..]].concat();
            checksum(&reset[..20]) == 0 && checksum(&pseudo) == 0
        };
        // An ACK: the reset takes its number from it.
        let reset = unreachable(&tcp(0x10)).unwrap();
        assert!(valid(&reset));
        assert_eq!(
            ends(&reset),
            Some((Ipv4Addr::new(10, 77, 0, 2), Ipv4Addr::new(10, 77, 0, 1)))
        );
        assert_eq!(&reset[20..24], &[0x18, 0xeb, 0x03, 0xe8], "ports swapped");
        assert_eq!(&reset[24..28], &77u32.to_be_bytes());
        assert_eq!(reset[33], 0x04);
        // A SYN: refused, acknowledging it.
        let refused = unreachable(&tcp(0x02)).unwrap();
        assert!(valid(&refused));
        assert_eq!(&refused[28..32], &6u32.to_be_bytes());
        assert_eq!(refused[33], 0x14);
        // A reset never gets one.
        assert_eq!(unreachable(&tcp(0x04)), None);
    }

    #[test]
    fn an_old_link_closing_keeps_the_new_one() {
        let relay = relay();
        let (old, _) = relay.open("b");
        let (_new, mut to_b) = relay.open("b");
        relay.close("b", &old);
        let a_to_b = packet([10, 77, 0, 1], [10, 77, 0, 2]);
        assert_eq!(relay.forward("a", frame("one", vec![a_to_b])), 0);
        assert!(to_b.try_recv().is_ok());
    }
}
