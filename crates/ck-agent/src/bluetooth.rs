//! An alert when something other than a mouse or keyboard uses Bluetooth.
//!
//! `ck-bluetooth-record.service` runs `btmon -w`, which records every packet between the OS and every Bluetooth
//! adapter in the btsnoop format. This follows the newest file of this boot as it grows. Packets are seen before
//! the radio encrypts them. A device that opens any channel other than HID (and SDP, which finds it) is reported,
//! and so is a link the stick sends more than `SENT_LIMIT` to: that also covers Bluetooth Low Energy, where a
//! mouse and a phone both talk over the same attribute channel, but a mouse never receives much.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ck_agent_uplink::{AlertKind, Queue, Uplink};
use ck_protocol::Timestamp;
use ck_protocol::connectivity::MAX_DEVICE_ITEMS;

use crate::alerts::Limiter;
use crate::hub_commands::SystemExecutor;

const FOLDER: &str = "var/log/ck/bluetooth";
const BOOT_ID: &str = "proc/sys/kernel/random/boot_id";
/// A mouse is sent a few bytes of settings; 64 KiB is a file.
const SENT_LIMIT: u64 = 64 * 1024;
/// SDP finds a device's services, HID control and HID interrupt carry a mouse or keyboard.
const HID_PSMS: [u16; 3] = [0x0001, 0x0011, 0x0013];
/// A radio nearby can make up any number of addresses; the heartbeat lists at most 32 devices anyway.
const MAX_TRACKED: usize = 256;
/// A btsnoop record longer than this is not a packet: the file is broken and is not read on.
const MAX_RECORD: usize = 1 << 20;

// btmon's monitor opcodes, kept in the flags of each record.
const EVENT: u16 = 3;
const ACL_TX: u16 = 4;
const ACL_RX: u16 = 5;

/// One thing worth an alert: the device it is about (the limiter's key) and what to tell the Hub. The Hub drops
/// an alert longer than 80 characters, so `what` stays shorter.
#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub device: String,
    pub what: String,
}

/// What the recording says about one device this boot, for the heartbeat.
#[derive(Debug, Clone, Default)]
pub struct Traffic {
    pub channels: Vec<String>,
    pub sent: u64,
    pub received: u64,
    /// When the connection event was read; `None` once the link is closed.
    pub connected_since: Option<Timestamp>,
}

/// Shared by the thread that follows the recording and the heartbeats, by address.
pub type SharedTraffic = Arc<Mutex<BTreeMap<String, Traffic>>>;

#[derive(Default)]
struct Link {
    address: Option<String>,
    sent: u64,
}

/// What is known about the open links, by adapter and connection handle.
#[derive(Default)]
pub struct Monitor {
    links: HashMap<(u16, u16), Link>,
    traffic: BTreeMap<String, Traffic>,
}

impl Monitor {
    pub fn traffic(&self) -> &BTreeMap<String, Traffic> {
        &self.traffic
    }

    pub fn packet(&mut self, opcode: u16, index: u16, data: &[u8]) -> Option<Finding> {
        match opcode {
            EVENT => {
                self.event(index, data);
                None
            }
            ACL_TX | ACL_RX => self.acl(index, opcode == ACL_TX, data),
            _ => None,
        }
    }

    fn event(&mut self, index: u16, data: &[u8]) {
        let (Some(&code), Some(&len)) = (data.first(), data.get(1)) else {
            return;
        };
        let Some(params) = data.get(2..2 + usize::from(len)) else {
            return;
        };
        match code {
            // Connection Complete: status, handle, address.
            0x03 => {
                if params.first() == Some(&0) {
                    self.connected(index, params.get(1..3), params.get(3..9));
                }
            }
            // Disconnection Complete: the handle may be given to another device next.
            0x05 => {
                if let (Some(0), Some(handle)) = (params.first(), handle(params.get(1..3)))
                    && let Some(link) = self.links.remove(&(index, handle))
                    && let Some(address) = link.address
                    && let Some(traffic) = self.traffic.get_mut(&address)
                {
                    traffic.connected_since = None;
                }
            }
            // LE Meta: (Enhanced) Connection Complete: status, handle, role, address type, address.
            0x3e if matches!(params.first(), Some(0x01 | 0x0a | 0x29))
                && params.get(1) == Some(&0) =>
            {
                self.connected(index, params.get(2..4), params.get(6..12));
            }
            _ => {}
        }
    }

    fn connected(&mut self, index: u16, handle_bytes: Option<&[u8]>, address: Option<&[u8]>) {
        if let Some(handle) = handle(handle_bytes) {
            let link = Link {
                address: address.map(format_address),
                ..Link::default()
            };
            if let Some(address) = &link.address
                && let Some(traffic) = tracked(&mut self.traffic, address)
            {
                let now = time::OffsetDateTime::now_utc();
                traffic.connected_since = Some(Timestamp::from(now));
            }
            self.links.insert((index, handle), link);
        }
    }

    fn acl(&mut self, index: u16, sent: bool, data: &[u8]) -> Option<Finding> {
        let header = u16_at(data, 0)?;
        let handle = header & 0x0fff;
        let link = self.links.entry((index, handle)).or_default();
        let device = match &link.address {
            Some(address) => address.clone(),
            None => format!("unknown link {handle}/{index}"),
        };
        let payload = data.get(4..)?;
        if let Some(address) = &link.address
            && let Some(traffic) = tracked(&mut self.traffic, address)
        {
            let bytes = payload.len() as u64;
            if sent {
                traffic.sent += bytes;
            } else {
                traffic.received += bytes;
            }
        }
        let mut over_limit = None;
        if sent {
            link.sent += payload.len() as u64;
            // Found again on every packet past the limit: the limiter decides what is sent and when, so a
            // finding it refuses during a pause is offered again after it, not lost. The packet is still read
            // for channel requests below, so the heartbeat lists a channel opened after the limit too.
            if link.sent >= SENT_LIMIT {
                let what = format!("Bluetooth: sent {} KiB to {device}", link.sent / 1024);
                over_limit = Some(Finding {
                    device: device.clone(),
                    what,
                });
            }
        }
        // Only the first fragment of a packet starts with the L2CAP header.
        let boundary = (header >> 12) & 0b11;
        if boundary != 0b00 && boundary != 0b10 {
            return over_limit;
        }
        let mut finding = None;
        for psm in channel_requests(payload) {
            if let Some(address) = &link.address
                && let Some(traffic) = tracked(&mut self.traffic, address)
            {
                let name = match psm {
                    0x0001 => "SDP".to_owned(),
                    0x0011 | 0x0013 => "HID".to_owned(),
                    _ => channel_name(psm),
                };
                if !traffic.channels.contains(&name) && traffic.channels.len() < MAX_DEVICE_ITEMS {
                    traffic.channels.push(name);
                }
            }
            if finding.is_none() && !HID_PSMS.contains(&psm) {
                let what = format!("Bluetooth: {device} opened {}", channel_name(psm));
                finding = Some(Finding {
                    device: device.clone(),
                    what,
                });
            }
        }
        finding.or(over_limit)
    }
}

/// The traffic record of `address`, made when it is new, unless too many are known already.
fn tracked<'a>(map: &'a mut BTreeMap<String, Traffic>, address: &str) -> Option<&'a mut Traffic> {
    if !map.contains_key(address) && map.len() >= MAX_TRACKED {
        return None;
    }
    Some(map.entry(address.to_owned()).or_default())
}

/// The PSM of every request to open an L2CAP channel in a packet, from either side.
fn channel_requests(l2cap: &[u8]) -> Vec<u16> {
    let (Some(cid), Some(mut commands)) = (u16_at(l2cap, 2), l2cap.get(4..)) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    match cid {
        // BR/EDR signaling: several commands may share a packet. Connection Request (0x02) and Create Channel
        // Request (0x0c) both start with the PSM.
        0x0001 => {
            // Every request is read: a harmless one (SDP) first must not hide a channel that follows it.
            while let (Some(&code), Some(len)) = (commands.first(), u16_at(commands, 2)) {
                let Some(body) = commands.get(4..4 + usize::from(len)) else {
                    break;
                };
                if (code == 0x02 || code == 0x0c)
                    && let Some(psm) = u16_at(body, 0)
                {
                    found.push(psm);
                }
                let Some(rest) = commands.get(4 + usize::from(len)..) else {
                    break;
                };
                commands = rest;
            }
        }
        // LE signaling: (Enhanced) Credit Based Connection Request, which a program opens on its own.
        0x0005 => {
            if let Some(0x14 | 0x17) = commands.first()
                && let Some(psm) = u16_at(commands, 4)
            {
                found.push(psm);
            }
        }
        _ => {}
    }
    found
}

fn channel_name(psm: u16) -> String {
    match psm {
        0x0003 => "RFCOMM (file transfer)".to_owned(),
        0x000f => "BNEP (network sharing)".to_owned(),
        0x0017 => "AVCTP (media control)".to_owned(),
        0x0019 => "AVDTP (audio)".to_owned(),
        _ => format!("L2CAP PSM 0x{psm:04x}"),
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn handle(bytes: Option<&[u8]>) -> Option<u16> {
    Some(u16_at(bytes?, 0)? & 0x0fff)
}

/// Bluetooth sends the address least significant byte first; people write it the other way round.
fn format_address(bytes: &[u8]) -> String {
    let parts: Vec<String> = bytes.iter().rev().map(|b| format!("{b:02X}")).collect();
    parts.join(":")
}

/// Reads a btsnoop file as it grows, a piece at a time.
#[derive(Default)]
pub struct Follower {
    header_read: bool,
    pending: Vec<u8>,
}

impl Follower {
    /// Hands each whole record in `bytes` to `monitor`. A record cut off at the end waits for the next piece.
    /// Errors mean the file is not a monitor recording or is broken; nothing more of it can be trusted.
    pub fn feed(
        &mut self,
        bytes: &[u8],
        monitor: &mut Monitor,
    ) -> Result<Vec<Finding>, &'static str> {
        self.pending.extend_from_slice(bytes);
        let mut at = 0;
        if !self.header_read {
            let Some(header) = self.pending.get(..16) else {
                return Ok(Vec::new());
            };
            // Datalink 2001 is btmon's monitor format, which says which adapter and packet type each record is.
            if &header[..8] != b"btsnoop\0" || header[8..16] != [0, 0, 0, 1, 0, 0, 0x07, 0xd1] {
                return Err("not a btmon monitor recording");
            }
            self.header_read = true;
            at = 16;
        }
        let mut findings = Vec::new();
        while let Some(record) = self.pending.get(at..at + 24) {
            let length = u32::from_be_bytes([record[4], record[5], record[6], record[7]]) as usize;
            if length > MAX_RECORD {
                return Err("a record is too long");
            }
            let flags = u32::from_be_bytes([record[8], record[9], record[10], record[11]]);
            let Some(data) = self.pending.get(at + 24..at + 24 + length) else {
                break;
            };
            #[allow(clippy::cast_possible_truncation)]
            let (index, opcode) = ((flags >> 16) as u16, flags as u16);
            if let Some(finding) = monitor.packet(opcode, index, data) {
                findings.push(finding);
            }
            at += 24 + length;
        }
        self.pending.drain(..at);
        Ok(findings)
    }
}

/// Follows the recordings from a thread of its own. A stick with no Hub address has no use for it.
pub fn watch(root: &Path) -> SharedTraffic {
    let shared = SharedTraffic::default();
    let published = Arc::clone(&shared);
    let root = root.to_owned();
    let spawned = std::thread::Builder::new().spawn(move || {
        let (Ok(uplink), Ok(queue)) = (
            Uplink::load(&root),
            Queue::open(root.join(crate::QUEUE_FOLDER)),
        ) else {
            tracing::warn!(
                "Bluetooth will not be reported: the settings or the queue cannot be read"
            );
            return;
        };
        let boot = match std::fs::read_to_string(root.join(BOOT_ID)) {
            Ok(id) => id.trim().replace('-', ""),
            Err(error) => {
                tracing::warn!("Bluetooth will not be reported: no boot id: {error}");
                return;
            }
        };
        run(&uplink, &queue, &root.join(FOLDER), &boot, &published);
    });
    if let Err(error) = spawned {
        tracing::warn!("Bluetooth will not be reported: {error}");
    }
    shared
}

/// The newest recording of this boot. Files of earlier boots were reported when they were made.
fn newest(folder: &Path, boot: &str) -> Option<PathBuf> {
    let mut newest: Option<PathBuf> = None;
    for entry in std::fs::read_dir(folder).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(boot)
            && name.ends_with(".btsnoop")
            && newest.as_ref().is_none_or(|n| entry.path() > *n)
        {
            newest = Some(entry.path());
        }
    }
    newest
}

fn run(uplink: &Uplink, queue: &Queue, folder: &Path, boot: &str, shared: &SharedTraffic) {
    let mut limiter = Limiter::new();
    // Kept across files: btmon restarted does not see the links again, but the kernel still has them.
    let mut monitor = Monitor::default();
    let mut current: Option<(PathBuf, File, Follower)> = None;
    // A broken file stays broken: it is not opened again every second.
    let mut skipped: Option<PathBuf> = None;
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        if let Some(path) = newest(folder, boot)
            && current.as_ref().is_none_or(|(open, ..)| *open != path)
            && skipped.as_ref() != Some(&path)
        {
            match File::open(&path) {
                Ok(file) => current = Some((path, file, Follower::default())),
                Err(error) => tracing::warn!("cannot read the Bluetooth recording: {error}"),
            }
        }
        let mut broken = None;
        let mut read_any = false;
        if let Some((path, file, follower)) = current.as_mut() {
            loop {
                let read = match file.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(error) => {
                        tracing::warn!("cannot read the Bluetooth recording: {error}");
                        break;
                    }
                };
                read_any = true;
                match follower.feed(&chunk[..read], &mut monitor) {
                    Ok(findings) => report(uplink, queue, &mut limiter, findings),
                    Err(problem) => {
                        // Nothing after a broken record can be trusted; the next file btmon starts is read.
                        tracing::warn!("stopped reading {}: {problem}", path.display());
                        broken = Some(path.clone());
                        break;
                    }
                }
            }
        }
        if read_any {
            *shared.lock().unwrap_or_else(PoisonError::into_inner) = monitor.traffic().clone();
        }
        if broken.is_some() {
            skipped = broken;
            current = None;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn report(uplink: &Uplink, queue: &Queue, limiter: &mut Limiter, findings: Vec<Finding>) {
    for finding in findings {
        // The full detail is in the recording; the Hub hears about each device once per window.
        if !limiter.allow(&finding.device, Instant::now()) {
            continue;
        }
        let at = Timestamp::from(time::OffsetDateTime::now_utc());
        if let Err(error) = uplink.network_alert(
            queue,
            &SystemExecutor::default(),
            AlertKind::Bluetooth,
            &finding.what,
            at,
        ) {
            tracing::warn!("a Bluetooth alert could not be reported: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: [u8; 16] = *b"btsnoop\0\0\0\0\x01\0\0\x07\xd1";
    const PHONE: [u8; 6] = [0x66, 0x55, 0x44, 0x33, 0x22, 0x11];

    fn record(opcode: u16, data: &[u8]) -> Vec<u8> {
        let length = u32::try_from(data.len()).expect("small").to_be_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&length);
        out.extend_from_slice(&length);
        out.extend_from_slice(&u32::from(opcode).to_be_bytes());
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(data);
        out
    }

    fn connection_complete(handle: u16, address: [u8; 6]) -> Vec<u8> {
        let mut event = vec![0x03, 11, 0];
        event.extend_from_slice(&handle.to_le_bytes());
        event.extend_from_slice(&address);
        event.extend_from_slice(&[1, 0]);
        event
    }

    fn connection_request(handle: u16, psm: u16) -> Vec<u8> {
        let mut acl = (handle | 0x2000).to_le_bytes().to_vec();
        acl.extend_from_slice(&[12, 0, 8, 0, 0x01, 0x00, 0x02, 1, 4, 0]);
        acl.extend_from_slice(&psm.to_le_bytes());
        acl.extend_from_slice(&[0x40, 0]);
        acl
    }

    fn feed(follower: &mut Follower, monitor: &mut Monitor, bytes: &[u8]) -> Vec<Finding> {
        follower.feed(bytes, monitor).expect("a good recording")
    }

    #[test]
    fn a_mouse_is_quiet_and_a_file_transfer_is_reported_by_address() {
        let mut file = HEADER.to_vec();
        file.extend(record(EVENT, &connection_complete(0x0b, PHONE)));
        for psm in HID_PSMS {
            file.extend(record(ACL_RX, &connection_request(0x0b, psm)));
        }
        file.extend(record(ACL_TX, &connection_request(0x0b, 0x0003)));
        let (mut follower, mut monitor) = (Follower::default(), Monitor::default());
        let findings = feed(&mut follower, &mut monitor, &file);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].device, "11:22:33:44:55:66");
        assert!(findings[0].what.contains("RFCOMM"), "{}", findings[0].what);
    }

    #[test]
    fn traffic_is_kept_by_address_and_survives_the_disconnect() {
        let mut data = 0x0b_u16.to_le_bytes().to_vec();
        data.extend_from_slice(&[0; 100]);
        let mut monitor = Monitor::default();
        monitor.packet(EVENT, 0, &connection_complete(0x0b, PHONE));
        monitor.packet(ACL_RX, 0, &connection_request(0x0b, 0x0011));
        monitor.packet(ACL_RX, 0, &connection_request(0x0b, 0x0001));
        monitor.packet(ACL_TX, 0, &connection_request(0x0b, 0x0003));
        monitor.packet(ACL_TX, 0, &data);
        monitor.packet(ACL_RX, 0, &data);
        let seen = monitor.traffic()["11:22:33:44:55:66"].clone();
        assert_eq!(seen.channels, ["HID", "SDP", "RFCOMM (file transfer)"]);
        assert_eq!((seen.sent, seen.received), (12 + 98, 12 + 12 + 98));
        assert!(seen.connected_since.is_some());
        monitor.packet(EVENT, 0, &[0x05, 4, 0, 0x0b, 0, 0x13]);
        let seen = &monitor.traffic()["11:22:33:44:55:66"];
        assert_eq!(seen.connected_since, None);
        assert_eq!(seen.sent, 110);
    }

    #[test]
    fn a_radio_that_makes_up_addresses_fills_only_so_much_memory() {
        let mut monitor = Monitor::default();
        for n in 0..=u16::MAX {
            let [low, high] = n.to_le_bytes();
            monitor.packet(
                EVENT,
                0,
                &connection_complete(0x0b, [low, high, 0, 0, 0, 0]),
            );
        }
        assert_eq!(monitor.traffic().len(), MAX_TRACKED);
    }

    #[test]
    fn a_record_cut_in_two_is_read_once_it_is_whole() {
        let mut file = HEADER.to_vec();
        file.extend(record(ACL_RX, &connection_request(0x0c, 0x000f)));
        let (mut follower, mut monitor) = (Follower::default(), Monitor::default());
        let (first, second) = file.split_at(30);
        assert_eq!(feed(&mut follower, &mut monitor, first), Vec::new());
        let findings = feed(&mut follower, &mut monitor, second);
        assert_eq!(findings.len(), 1);
        assert!(findings[0].what.contains("unknown link"));
    }

    #[test]
    fn sending_a_file_over_a_mouse_channel_is_found_until_the_limiter_takes_it() {
        let mut data = 0x0b_u16.to_le_bytes().to_vec();
        data.extend_from_slice(&[0; 1022]);
        let mut monitor = Monitor::default();
        monitor.packet(EVENT, 0, &connection_complete(0x0b, PHONE));
        let mut findings = Vec::new();
        for _ in 0..200 {
            findings.extend(monitor.packet(ACL_TX, 0, &data));
        }
        // The monitor offers it on every packet past the limit; the limiter keeps it to one alert an hour,
        // and a finding it refuses during a pause is offered again afterwards.
        assert!(findings.len() > 1);
        assert!(findings[0].what.contains("64 KiB"), "{}", findings[0].what);
        // Data a device sends to the stick (a mouse moving) is not counted.
        let mut monitor = Monitor::default();
        for _ in 0..200 {
            assert_eq!(monitor.packet(ACL_RX, 0, &data), None);
        }
    }

    #[test]
    fn a_harmless_request_does_not_hide_the_one_after_it() {
        // Two commands in one signaling packet: SDP, then a raw channel a program opened.
        let mut acl = 0x0b_u16.to_le_bytes().to_vec();
        acl.extend_from_slice(&[0x20, 0]);
        let mut l2cap = vec![0x18, 0, 0x01, 0x00];
        for psm in [0x0001_u16, 0x1001] {
            l2cap.extend_from_slice(&[0x02, 1, 4, 0]);
            l2cap.extend_from_slice(&psm.to_le_bytes());
            l2cap.extend_from_slice(&[0x40, 0]);
        }
        acl.extend_from_slice(&l2cap);
        let mut monitor = Monitor::default();
        monitor.packet(EVENT, 0, &connection_complete(0x0b, PHONE));
        let finding = monitor
            .packet(ACL_TX, 0, &acl)
            .expect("the second request is reported");
        assert!(finding.what.contains("0x1001"), "{}", finding.what);
        assert_eq!(
            monitor.traffic()["11:22:33:44:55:66"].channels,
            ["SDP", "L2CAP PSM 0x1001"]
        );
    }

    #[test]
    fn a_channel_opened_after_the_byte_limit_is_still_listed() {
        let mut data = 0x0b_u16.to_le_bytes().to_vec();
        data.extend_from_slice(&[0; 1022]);
        let mut monitor = Monitor::default();
        monitor.packet(EVENT, 0, &connection_complete(0x0b, PHONE));
        for _ in 0..100 {
            monitor.packet(ACL_TX, 0, &data);
        }
        monitor.packet(ACL_TX, 0, &connection_request(0x0b, 0x0003));
        assert_eq!(
            monitor.traffic()["11:22:33:44:55:66"].channels,
            ["RFCOMM (file transfer)"]
        );
    }

    #[test]
    fn a_handle_given_to_another_device_forgets_the_first() {
        let mut monitor = Monitor::default();
        monitor.packet(EVENT, 0, &connection_complete(0x0b, PHONE));
        monitor.packet(EVENT, 0, &[0x05, 4, 0, 0x0b, 0, 0x13]);
        let finding = monitor
            .packet(ACL_RX, 0, &connection_request(0x0b, 0x0003))
            .expect("finding");
        assert!(finding.device.starts_with("unknown link"));
    }

    #[test]
    fn a_file_that_is_not_a_monitor_recording_is_refused() {
        let mut other = HEADER;
        other[15] = 0xea; // datalink 1002: plain HCI, no adapter or direction
        assert!(
            Follower::default()
                .feed(&other, &mut Monitor::default())
                .is_err()
        );
        let mut long = HEADER.to_vec();
        long.extend_from_slice(&[0, 0x20, 0, 0, 0, 0x20, 0, 0]);
        long.extend_from_slice(&[0; 16]);
        assert!(
            Follower::default()
                .feed(&long, &mut Monitor::default())
                .is_err()
        );
    }

    #[test]
    fn the_longest_alert_fits_the_hub() {
        let mut monitor = Monitor::default();
        let mut longest = 0;
        for psm in [0xffff_u16, 0x0003, 0x000f, 0x0017, 0x0019] {
            let request = connection_request(0x0fff, psm);
            if let Some(finding) = monitor.packet(ACL_RX, u16::MAX, &request) {
                longest = longest.max(finding.what.len());
            }
        }
        assert!((1..=80).contains(&longest), "{longest}");
    }

    #[test]
    fn hostile_packets_never_panic() {
        // Packets come from any radio nearby: every length and field is attacker-chosen.
        let mut seed = 0x2545_f491_u32;
        let mut monitor = Monitor::default();
        for _ in 0..20_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let len = (seed % 40) as usize;
            let bytes: Vec<u8> = (0..len)
                .map(|i| (seed >> (i % 24)).to_le_bytes()[0])
                .collect();
            let opcode = [EVENT, ACL_TX, ACL_RX][(seed % 3) as usize];
            let _ = monitor.packet(opcode, 0, &bytes);
        }
        for seed in 0..=255_u8 {
            let mut file = HEADER.to_vec();
            file.extend((0..200).map(|i: u8| i.wrapping_mul(seed)));
            let _ = Follower::default().feed(&file, &mut Monitor::default());
        }
    }
}
