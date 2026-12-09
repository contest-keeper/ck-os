//! What the stick is connected to, for every heartbeat: networks from `NetworkManager` (`nmcli`), Bluetooth devices
//! from `BlueZ` (`busctl`) merged with what the Bluetooth recording saw, the radio switch and the settings an admin
//! changed on the stick. Nothing secret is asked for: no `nmcli --show-secrets`, no password field.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use ck_protocol::connectivity::{MAX_BLUETOOTH_DEVICES, MAX_DEVICE_ITEMS, MAX_NETWORKS, MAX_TEXT};
use ck_protocol::{ActiveNetwork, BluetoothDevice, Connectivity, NetworkKind};

use crate::bluetooth::{SharedTraffic, Traffic};
use crate::hub_commands::capture;

const OVERRIDES: &str = "var/lib/ck/overrides";
/// The settings an admin can change on the stick, by the name of the file that says so.
const OVERRIDABLE: [&str; 2] = ["wifi", "block_bluetooth"];

pub struct Collector {
    root: PathBuf,
    traffic: SharedTraffic,
    // A missing tool fails on every heartbeat; it is said once.
    warned_network: bool,
    warned_bluez: bool,
}

impl Collector {
    pub fn new(root: &Path, traffic: SharedTraffic) -> Self {
        Self {
            root: root.to_owned(),
            traffic,
            warned_network: false,
            warned_bluez: false,
        }
    }

    pub fn collect(&mut self) -> Connectivity {
        let networks = match read_networks() {
            Ok(networks) => networks,
            Err(error) => {
                if !self.warned_network {
                    self.warned_network = true;
                    tracing::warn!("networks are not reported: {error}");
                }
                Vec::new()
            }
        };
        let known = match read_bluez() {
            Ok(devices) => devices,
            Err(error) => {
                if !self.warned_bluez {
                    self.warned_bluez = true;
                    tracing::warn!("Bluetooth devices are not read from BlueZ: {error}");
                }
                Vec::new()
            }
        };
        let traffic = self
            .traffic
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut report = Connectivity {
            networks,
            bluetooth: merge(known, &traffic),
            bluetooth_blocked: crate::self_test::bluetooth_blocked(&self.root),
            local_overrides: local_overrides(&self.root),
        };
        fit(&mut report);
        report
    }
}

fn read_networks() -> Result<Vec<ActiveNetwork>, String> {
    let fields = [
        "GENERAL.DEVICE",
        "GENERAL.TYPE",
        "GENERAL.STATE",
        "GENERAL.CONNECTION",
        "IP4.ADDRESS",
        "IP4.GATEWAY",
        "IP4.DNS",
        "IP6.ADDRESS",
        "IP6.GATEWAY",
        "IP6.DNS",
    ]
    .join(",");
    let devices = capture("nmcli", &["-t", "-f", &fields, "device", "show"])?;
    // Only the access points' public details; the cached list, so no scan is started.
    let wifi = capture(
        "nmcli",
        &[
            "-t",
            "-f",
            "ACTIVE,SSID,BSSID,SIGNAL,FREQ,SECURITY",
            "device",
            "wifi",
            "list",
            "--rescan",
            "no",
        ],
    )
    .unwrap_or_default();
    Ok(parse_networks(&devices, &wifi))
}

fn read_bluez() -> Result<Vec<BluetoothDevice>, String> {
    let json = capture(
        "busctl",
        &[
            "--json=short",
            "call",
            "org.bluez",
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
        ],
    )?;
    parse_bluez(&json).ok_or_else(|| "BlueZ answered in a form that is not understood".to_owned())
}

fn local_overrides(root: &Path) -> Vec<String> {
    let folder = root.join(OVERRIDES);
    OVERRIDABLE
        .iter()
        .filter(|name| folder.join(name).is_file())
        .map(|name| (*name).to_owned())
        .collect()
}

/// Splits a line of `nmcli -t` at the colons that are not escaped, and undoes the escapes (`\:` and `\\`).
pub(crate) fn terse_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    fields.last_mut().expect("never empty").push(next);
                }
            }
            ':' => fields.push(String::new()),
            _ => fields.last_mut().expect("never empty").push(c),
        }
    }
    fields
}

/// What nmcli prints for nothing.
fn something(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text != "--").then(|| text.to_owned())
}

#[derive(Default)]
pub(crate) struct Interface {
    pub(crate) name: String,
    pub(crate) bus_path: String,
    pub(crate) kind: String,
    pub(crate) state: String,
    pub(crate) connection: String,
    pub(crate) addresses: Vec<String>,
    pub(crate) reason: Option<u16>,
    pub(crate) carrier: String,
    gateway: Option<String>,
    dns: Vec<String>,
}

/// The interfaces of `nmcli -t -f ... device show`, one block each, a block starting at its `GENERAL.DEVICE`.
pub(crate) fn parse_interfaces(text: &str) -> Vec<Interface> {
    let mut all: Vec<Interface> = Vec::new();
    for line in text.lines() {
        // `device show` is multiline output: a value may hold colons (IPv6), and the first colon ends the key.
        // Nothing is unescaped: this output does not escape, so a backslash in a name is the name's own.
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.split('[').next().unwrap_or_default();
        if key == "GENERAL.DEVICE" {
            all.push(Interface {
                name: value.to_owned(),
                ..Interface::default()
            });
            continue;
        }
        let Some(current) = all.last_mut() else {
            continue;
        };
        let Some(value) = something(value) else {
            continue;
        };
        match key {
            "GENERAL.TYPE" => current.kind = value,
            "GENERAL.DBUS-PATH" => current.bus_path = value,
            "GENERAL.STATE" => current.state = value,
            "GENERAL.REASON" => {
                current.reason = value
                    .split_ascii_whitespace()
                    .next()
                    .and_then(|code| code.parse().ok());
            }
            "GENERAL.CONNECTION" => current.connection = value,
            "WIRED-PROPERTIES.CARRIER" => current.carrier = value,
            // Link-local addresses say nothing a person looks for.
            "IP4.ADDRESS" | "IP6.ADDRESS" if !value.starts_with("fe80:") => {
                current.addresses.push(value);
            }
            "IP4.GATEWAY" | "IP6.GATEWAY" => {
                current.gateway.get_or_insert(value);
            }
            "IP4.DNS" | "IP6.DNS" => current.dns.push(value),
            _ => {}
        }
    }
    all
}

struct AccessPoint {
    ssid: String,
    bssid: Option<String>,
    signal: Option<u8>,
    frequency: Option<u32>,
    security: Option<String>,
}

/// The access point the stick is on, from `nmcli -t -f ACTIVE,SSID,BSSID,SIGNAL,FREQ,SECURITY device wifi list`.
fn active_access_point(text: &str) -> Option<AccessPoint> {
    for line in text.lines() {
        let fields = terse_fields(line);
        let [active, ssid, bssid, signal, freq, security] = fields.as_slice() else {
            continue;
        };
        if active != "yes" {
            continue;
        }
        return Some(AccessPoint {
            ssid: ssid.clone(),
            bssid: something(bssid),
            signal: signal.trim().parse().ok().filter(|s| *s <= 100),
            // "5180 MHz"
            frequency: freq.split_whitespace().next().and_then(|f| f.parse().ok()),
            security: something(security),
        });
    }
    None
}

fn parse_networks(devices: &str, wifi: &str) -> Vec<ActiveNetwork> {
    let mut networks = Vec::new();
    for interface in parse_interfaces(devices) {
        let kind = match interface.kind.as_str() {
            "wifi" => NetworkKind::Wifi,
            "ethernet" => NetworkKind::Ethernet,
            _ => continue,
        };
        // "100 (connected)": the other states are on their way up, down or not there.
        if !interface.state.starts_with("100") {
            continue;
        }
        let mut network = ActiveNetwork {
            kind,
            name: interface.connection,
            interface: something(&interface.name),
            bssid: None,
            signal_percent: None,
            frequency_mhz: None,
            security: None,
            addresses: interface.addresses,
            gateway: interface.gateway,
            dns: interface.dns,
        };
        // shortcut: the first active access point is taken as this one's; a stick with two Wi-Fi cards
        // is not a case yet.
        if kind == NetworkKind::Wifi
            && let Some(point) = active_access_point(wifi)
        {
            if !point.ssid.is_empty() {
                network.name = point.ssid;
            }
            network.bssid = point.bssid;
            network.signal_percent = point.signal;
            network.frequency_mhz = point.frequency;
            network.security = point.security;
        }
        networks.push(network);
    }
    networks
}

/// The devices `BlueZ` knows, from `busctl --json=short call org.bluez / org.freedesktop.DBus.ObjectManager
/// GetManagedObjects`. `None` when the answer is not that.
fn parse_bluez(json: &str) -> Option<Vec<BluetoothDevice>> {
    let answer: serde_json::Value = serde_json::from_str(json).ok()?;
    let data = answer.get("data")?;
    let objects = data.get(0).unwrap_or(data).as_object()?;
    let mut devices = Vec::new();
    for interfaces in objects.values() {
        let Some(props) = interfaces
            .get("org.bluez.Device1")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        // Every property is a variant: {"type":"s","data":"..."}.
        let prop = |key: &str| props.get(key)?.get("data");
        let text = |key: &str| prop(key)?.as_str().map(str::to_owned);
        let flag = |key: &str| prop(key).and_then(serde_json::Value::as_bool) == Some(true);
        let Some(address) = text("Address") else {
            continue;
        };
        devices.push(BluetoothDevice {
            address: address.to_uppercase(),
            name: text("Alias").or_else(|| text("Name")),
            kind: text("Icon"),
            paired: flag("Paired"),
            connected: flag("Connected"),
            connected_since: None,
            rssi_dbm: prop("RSSI")
                .and_then(serde_json::Value::as_i64)
                .and_then(|r| i16::try_from(r).ok()),
            services: prop("UUIDs")
                .and_then(serde_json::Value::as_array)
                .map_or_default(|list| {
                    list.iter()
                        .filter_map(|u| u.as_str().map(str::to_owned))
                        .collect()
                }),
            channels: Vec::new(),
            bytes_sent: 0,
            bytes_received: 0,
        });
    }
    Some(devices)
}

/// The devices of `BlueZ` with the recording's traffic added by address. A device only the recording saw is listed too.
fn merge(known: Vec<BluetoothDevice>, traffic: &BTreeMap<String, Traffic>) -> Vec<BluetoothDevice> {
    let mut devices = known;
    for device in &mut devices {
        if let Some(seen) = traffic.get(&device.address) {
            add_traffic(device, seen);
            if !device.connected {
                device.connected_since = None;
            }
        }
    }
    for (address, seen) in traffic {
        if devices.iter().any(|d| d.address == *address) {
            continue;
        }
        let mut device = BluetoothDevice {
            address: address.clone(),
            name: None,
            kind: None,
            paired: false,
            connected: seen.connected_since.is_some(),
            connected_since: None,
            rssi_dbm: None,
            services: Vec::new(),
            channels: Vec::new(),
            bytes_sent: 0,
            bytes_received: 0,
        };
        add_traffic(&mut device, seen);
        devices.push(device);
    }
    // The ones in use come first, so the list limit drops the idle ones.
    devices.sort_by_key(|d| !d.connected);
    devices
}

fn add_traffic(device: &mut BluetoothDevice, seen: &Traffic) {
    device.channels.clone_from(&seen.channels);
    device.bytes_sent = seen.sent;
    device.bytes_received = seen.received;
    device.connected_since = seen.connected_since;
}

/// What the Hub refuses: a text that is too long or has a control character, a list that is too long. Names come
/// from other people's devices and networks, so they are cut here, not rejected.
fn fit(report: &mut Connectivity) {
    report.networks.truncate(MAX_NETWORKS);
    report.bluetooth.truncate(MAX_BLUETOOTH_DEVICES);
    report.local_overrides.truncate(MAX_DEVICE_ITEMS);
    for network in &mut report.networks {
        clean(&mut network.name);
        clean_option(&mut network.interface);
        clean_option(&mut network.bssid);
        clean_option(&mut network.security);
        clean_option(&mut network.gateway);
        clean_list(&mut network.addresses);
        clean_list(&mut network.dns);
    }
    for device in &mut report.bluetooth {
        clean(&mut device.address);
        clean_option(&mut device.name);
        clean_option(&mut device.kind);
        clean_list(&mut device.services);
        clean_list(&mut device.channels);
    }
    clean_list(&mut report.local_overrides);
}

fn clean(text: &mut String) {
    text.retain(|c| !c.is_control());
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn clean_option(text: &mut Option<String>) {
    if let Some(text) = text {
        clean(text);
    }
}

fn clean_list(list: &mut Vec<String>) {
    list.truncate(MAX_DEVICE_ITEMS);
    list.iter_mut().for_each(clean);
}

#[cfg(test)]
mod tests {
    use super::*;

    // Stripped from a laptop on venue Wi-Fi with a docking-station cable. The multiline `device show` form does not escape colons.
    const DEVICES: &str = "\
GENERAL.DEVICE:wlp2s0
GENERAL.TYPE:wifi
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:Venue Guest
IP4.ADDRESS[1]:192.168.1.20/24
IP4.GATEWAY:192.168.1.1
IP4.DNS[1]:192.168.1.1
IP4.DNS[2]:9.9.9.9
IP6.ADDRESS[1]:2001:db8:1::20/64
IP6.ADDRESS[2]:fe80::1c2f:55ff:fe01:2/64
IP6.GATEWAY:fe80::1

GENERAL.DEVICE:enp3s0
GENERAL.TYPE:ethernet
GENERAL.STATE:20 (unavailable)
GENERAL.CONNECTION:
IP4.ADDRESS[1]:
IP4.GATEWAY:

GENERAL.DEVICE:lo
GENERAL.TYPE:loopback
GENERAL.STATE:10 (unmanaged)
GENERAL.CONNECTION:--
IP4.ADDRESS[1]:127.0.0.1/8
IP4.GATEWAY:
";

    // The multiline form does not escape the colons of a value.
    const DEVICES_UNESCAPED_IPV6: &str = "\
GENERAL.DEVICE:wlp2s0
GENERAL.TYPE:wifi
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:Office\\LAN
IP6.ADDRESS[1]:2001:db8:1::20/64
IP6.GATEWAY:2001:db8:1::1
IP6.DNS[1]:2001:4860:4860::8888
";

    const WIFI: &str = "\
no:Neighbour:AA\\:BB\\:CC\\:00\\:00\\:01:80:2412 MHz:WPA2
yes:Venue Guest:AA\\:BB\\:CC\\:DD\\:EE\\:FF:72:5180 MHz:WPA2 WPA3
no::AA\\:BB\\:CC\\:00\\:00\\:02:40:2437 MHz:WPA2
";

    const BLUEZ: &str = r#"{"type":"a{oa{sa{sv}}}","data":[{
"/org/bluez":{"org.bluez.AgentManager1":{},"org.bluez.ProfileManager1":{}},
"/org/bluez/hci0":{"org.bluez.Adapter1":{"Address":{"type":"s","data":"00:1A:7D:DA:71:13"},"Powered":{"type":"b","data":true}}},
"/org/bluez/hci0/dev_11_22_33_44_55_66":{"org.bluez.Device1":{
"Address":{"type":"s","data":"11:22:33:44:55:66"},
"Name":{"type":"s","data":"MX Anywhere 3"},
"Alias":{"type":"s","data":"Office mouse"},
"Icon":{"type":"s","data":"input-mouse"},
"Paired":{"type":"b","data":true},
"Connected":{"type":"b","data":true},
"RSSI":{"type":"n","data":-52},
"UUIDs":{"type":"as","data":["00001124-0000-1000-8000-00805f9b34fb","00001200-0000-1000-8000-00805f9b34fb"]}}},
"/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01":{"org.bluez.Device1":{
"Address":{"type":"s","data":"AA:BB:CC:DD:EE:01"},
"Name":{"type":"s","data":"Galaxy S24"},
"Icon":{"type":"s","data":"phone"},
"Paired":{"type":"b","data":false},
"Connected":{"type":"b","data":false}}}
}]}"#;

    fn seen(sent: u64, since: bool) -> Traffic {
        Traffic {
            channels: vec!["HID".to_owned()],
            sent,
            received: 7,
            connected_since: since.then(|| "2026-12-07T09:00:00Z".parse().expect("time")),
        }
    }

    #[test]
    fn networks_are_read_from_the_terse_output() {
        let networks = parse_networks(DEVICES, WIFI);
        assert_eq!(networks.len(), 1, "only the connected Wi-Fi and wired ones");
        let n = &networks[0];
        assert_eq!(n.kind, NetworkKind::Wifi);
        assert_eq!(n.name, "Venue Guest");
        assert_eq!(n.interface.as_deref(), Some("wlp2s0"));
        assert_eq!(n.bssid.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
        assert_eq!((n.signal_percent, n.frequency_mhz), (Some(72), Some(5180)));
        assert_eq!(n.security.as_deref(), Some("WPA2 WPA3"));
        assert_eq!(n.addresses, ["192.168.1.20/24", "2001:db8:1::20/64"]);
        assert_eq!(n.gateway.as_deref(), Some("192.168.1.1"));
        assert_eq!(n.dns, ["192.168.1.1", "9.9.9.9"]);
    }

    #[test]
    fn ipv6_values_and_backslashes_of_the_multiline_form_are_kept() {
        let interfaces = parse_interfaces(DEVICES_UNESCAPED_IPV6);
        assert_eq!(interfaces[0].addresses, ["2001:db8:1::20/64"]);
        assert_eq!(interfaces[0].gateway.as_deref(), Some("2001:db8:1::1"));
        assert_eq!(interfaces[0].dns, ["2001:4860:4860::8888"]);
        assert_eq!(
            interfaces[0].connection, "Office\\LAN",
            "a backslash is kept"
        );
    }

    #[test]
    fn a_wired_connection_has_no_wifi_details() {
        let text = "GENERAL.DEVICE:enp3s0\nGENERAL.TYPE:ethernet\nGENERAL.STATE:100 (connected)\nGENERAL.CONNECTION:Wired connection 1\nIP4.ADDRESS[1]:10.0.0.5/24\n";
        let networks = parse_networks(text, WIFI);
        assert_eq!(networks[0].kind, NetworkKind::Ethernet);
        assert_eq!(networks[0].name, "Wired connection 1");
        assert_eq!(networks[0].bssid, None);
    }

    #[test]
    fn escaped_colons_and_backslashes_stay_in_their_field() {
        assert_eq!(terse_fields(r"a\:b:c\\d:"), ["a:b", r"c\d", ""]);
    }

    #[test]
    fn bluez_devices_are_read_with_their_services() {
        let devices = parse_bluez(BLUEZ).expect("devices");
        assert_eq!(devices.len(), 2, "the adapter is not a device");
        let mouse = &devices[0];
        assert_eq!(mouse.address, "11:22:33:44:55:66");
        assert_eq!(mouse.name.as_deref(), Some("Office mouse"));
        assert_eq!(mouse.kind.as_deref(), Some("input-mouse"));
        assert!(mouse.paired && mouse.connected);
        assert_eq!(mouse.rssi_dbm, Some(-52));
        assert_eq!(mouse.services.len(), 2);
        let phone = &devices[1];
        assert_eq!(phone.name.as_deref(), Some("Galaxy S24"));
        assert!(!phone.paired && !phone.connected);
        assert_eq!(phone.rssi_dbm, None);
    }

    #[test]
    fn traffic_is_added_by_address_and_a_device_only_the_recording_saw_is_listed() {
        let known = parse_bluez(BLUEZ).expect("devices");
        let mut traffic = BTreeMap::new();
        traffic.insert("11:22:33:44:55:66".to_owned(), seen(5, true));
        traffic.insert("DE:AD:BE:EF:00:01".to_owned(), seen(900, true));
        let merged = merge(known, &traffic);
        assert_eq!(merged.len(), 3);
        let mouse = merged
            .iter()
            .find(|d| d.address == "11:22:33:44:55:66")
            .expect("mouse");
        assert_eq!((mouse.bytes_sent, mouse.bytes_received), (5, 7));
        assert_eq!(mouse.channels, ["HID"]);
        assert!(mouse.connected_since.is_some());
        let stranger = merged
            .iter()
            .find(|d| d.address == "DE:AD:BE:EF:00:01")
            .expect("stranger");
        assert!(stranger.connected && stranger.name.is_none());
        assert_eq!(stranger.bytes_sent, 900);
        assert!(!merged[2].connected, "the idle phone comes last");
    }

    #[test]
    fn a_report_is_cut_to_what_the_hub_accepts() {
        let device = |n: usize| BluetoothDevice {
            address: format!("{n:012X}"),
            name: Some("é".repeat(MAX_TEXT)),
            kind: Some("evil\u{1b}[31m".to_owned()),
            paired: false,
            connected: false,
            connected_since: None,
            rssi_dbm: None,
            services: vec!["u".to_owned(); MAX_DEVICE_ITEMS + 5],
            channels: vec!["c".repeat(MAX_TEXT + 9); MAX_DEVICE_ITEMS + 5],
            bytes_sent: 0,
            bytes_received: 0,
        };
        let mut report = Connectivity {
            networks: parse_networks(DEVICES, WIFI)
                .into_iter()
                .cycle()
                .take(MAX_NETWORKS + 3)
                .collect(),
            bluetooth: (0..MAX_BLUETOOTH_DEVICES + 10).map(device).collect(),
            bluetooth_blocked: None,
            local_overrides: vec!["x".repeat(500)],
        };
        report.networks[0].dns = vec!["8.8.8.8".to_owned(); 100];
        report.networks[0].name = "a\nb".repeat(100);
        assert!(!report.within_limits());
        fit(&mut report);
        assert!(report.within_limits());
        assert_eq!(report.bluetooth.len(), MAX_BLUETOOTH_DEVICES);
    }

    #[test]
    fn only_the_known_overrides_are_reported() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        assert_eq!(local_overrides(dir.path()), Vec::<String>::new());
        let folder = dir.path().join(OVERRIDES);
        std::fs::create_dir_all(&folder).expect("folder");
        for name in ["block_bluetooth", "other", "wifi"] {
            std::fs::write(folder.join(name), "").expect("file");
        }
        assert_eq!(local_overrides(dir.path()), ["wifi", "block_bluetooth"]);
    }

    #[test]
    fn hostile_tool_output_never_panics_and_always_fits() {
        // The names in the output are chosen by whoever runs a network or a device nearby.
        let mut seed = 0x9e37_79b9_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let pieces = [
            "GENERAL.DEVICE",
            "GENERAL.TYPE",
            "wifi",
            "ethernet",
            "100 (connected)",
            "IP4.ADDRESS[1]",
            "yes",
            ":",
            "\\",
            "\\:",
            "\n",
            "\u{1b}[2J",
            "é",
            "--",
            "",
            "99999999999",
            "-1",
            "5180 MHz",
            "{",
            "}",
            "[",
            "]",
            "\"data\"",
            "\"org.bluez.Device1\"",
            "null",
            "\u{0}",
        ];
        for _ in 0..5_000 {
            let mut text = String::new();
            for _ in 0..(next() % 40) {
                text.push_str(pieces[(next() as usize) % pieces.len()]);
            }
            let wifi = text.chars().rev().collect::<String>();
            let mut report = Connectivity {
                networks: parse_networks(&text, &wifi),
                bluetooth: parse_bluez(&text).unwrap_or_default(),
                ..Connectivity::default()
            };
            fit(&mut report);
            assert!(report.within_limits());
        }
        // Every cut of a real answer, and a very long name.
        for cut in 0..BLUEZ.len() {
            if BLUEZ.is_char_boundary(cut) {
                let _ = parse_bluez(&BLUEZ[..cut]);
            }
        }
        for cut in 0..DEVICES.len() {
            if DEVICES.is_char_boundary(cut) {
                let _ = parse_networks(&DEVICES[..cut], &WIFI[..cut.min(WIFI.len() - 1)]);
            }
        }
        let long = format!(
            "GENERAL.DEVICE:{}\nGENERAL.TYPE:wifi\nGENERAL.STATE:100\n",
            "x".repeat(1 << 16)
        );
        let mut report = Connectivity {
            networks: parse_networks(&long, ""),
            ..Connectivity::default()
        };
        fit(&mut report);
        assert!(report.within_limits());
    }
}
