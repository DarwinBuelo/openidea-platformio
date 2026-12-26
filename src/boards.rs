//! Boards and devices, as PlatformIO Core reports them, plus the USB-id
//! matching that turns a plugged-in device into a board id.
//!
//! Everything here is pure: the host (and `lib.rs`) does the shelling out and
//! the file reading, this module only parses JSON and matches.

use serde_json::Value;
use std::fmt;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub mcu: String,
    pub vendor: String,
    pub frameworks: Vec<String>,
}

impl Board {
    /// `vendor · mcu`, skipping anything the board definition leaves out.
    #[allow(dead_code)]
    pub fn summary(&self) -> String {
        [self.vendor.as_str(), self.mcu.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub port: String,
    pub description: String,
    pub hwid: String,
}

impl Device {
    /// The USB id of this device, if Core reported one.
    pub fn usb_id(&self) -> Option<UsbId> {
        UsbId::parse(&self.hwid)
    }
}

/// A USB id as `239A:80ED`, uppercase hex, four digits per part.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UsbId {
    pub vid: String,
    pub pid: String,
}

impl UsbId {
    /// Parses the formats Core/PySerial report across platforms:
    /// `239A:80ED`, `0x239A:0x80ED`, `239a:80ed`,
    /// `USB VID:PID=303A:1001 SER=...`, and Windows hardware ids such as
    /// `USB\VID_303A&PID_1001\...` or `FTDIBUS\VID_0403+PID_6001+...`.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty()
            || raw.eq_ignore_ascii_case("n/a")
            || raw.eq_ignore_ascii_case("none")
            || raw.eq_ignore_ascii_case("null")
        {
            return None;
        }
        if let Some(idx) = find_ascii_case_insensitive(raw, "VID:PID=") {
            let rest = raw[idx + "VID:PID=".len()..].trim_start();
            if let Some(id) = parse_colon_pair(rest) {
                return Some(id);
            }
        }
        if let Some(id) = parse_tagged(raw) {
            return Some(id);
        }
        parse_colon_pair(raw)
    }

    pub fn from_pair(vid: &str, pid: &str) -> Option<Self> {
        Some(Self {
            vid: Self::part(vid)?,
            pid: Self::part(pid)?,
        })
    }

    fn part(raw: &str) -> Option<String> {
        let raw = raw.trim();
        let raw = raw
            .strip_prefix("0x")
            .or_else(|| raw.strip_prefix("0X"))
            .unwrap_or(raw);
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = u32::from_str_radix(raw, 16).ok()?;
        Some(format!("{:04X}", n))
    }
}

impl fmt::Display for UsbId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.vid, self.pid)
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let hay = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

fn parse_colon_pair(raw: &str) -> Option<UsbId> {
    let token = raw.split_whitespace().next()?;
    let token = token.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}'));
    let (vid, pid) = token.split_once(':')?;
    if vid.contains(':') || pid.contains(':') {
        return None;
    }
    UsbId::from_pair(vid, pid)
}

/// Parses Windows-style `VID_XXXX&PID_YYYY` / `VID_XXXX+PID_YYYY` hardware ids.
fn parse_tagged(raw: &str) -> Option<UsbId> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        if bytes[i..i + 4].eq_ignore_ascii_case(b"VID_") {
            if let Some(vid) = hex4(bytes, i + 4) {
                let search_end = (i + 32).min(bytes.len());
                let mut j = i + 8;
                while j + 8 <= search_end {
                    if bytes[j..j + 4].eq_ignore_ascii_case(b"PID_") {
                        if let Some(pid) = hex4(bytes, j + 4) {
                            return UsbId::from_pair(vid, pid);
                        }
                    }
                    j += 1;
                }
            }
        }
        i += 1;
    }
    None
}

fn hex4(bytes: &[u8], start: usize) -> Option<&str> {
    let end = start.checked_add(4)?;
    let slice = bytes.get(start..end)?;
    if slice.iter().all(u8::is_ascii_hexdigit) {
        std::str::from_utf8(slice).ok()
    } else {
        None
    }
}

/// A board an installed platform provides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardRef {
    pub id: String,
    pub platform: String,
    pub name: String,
    pub usb_product: Vec<String>,
    pub usb_vendor: Vec<String>,
}

/// A connected device matched to an installed board definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub board: BoardRef,
    pub port: String,
    pub usb_id: UsbId,
    pub description: String,
}

/// Result of matching connected devices against installed board definitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detection {
    /// No device exposed a USB id declared by any installed board.
    Unknown,
    /// Exactly one distinct `(platform, board id)` matched.
    Unique(Candidate),
    /// Multiple distinct boards matched and product descriptions could not
    /// narrow them to one.
    Ambiguous(Vec<Candidate>),
}

/// Index of USB id → board, built from the board JSON files under
/// `<core_dir>/platforms/*/boards/*.json`.
#[derive(Default)]
pub struct HwidIndex {
    entries: Vec<(UsbId, BoardRef)>,
}

impl HwidIndex {
    /// Records the USB ids a board definition declares. Duplicate `(id, platform)`
    /// entries for the same id are ignored.
    pub fn add(&mut self, platform: &str, id: &str, definition: &str) {
        let Ok(value) = serde_json::from_str::<Value>(definition) else {
            return;
        };
        let Some(build) = value.get("build") else {
            return;
        };
        let Some(hwids) = build.get("hwids").and_then(|h| h.as_array()) else {
            return;
        };
        let board = BoardRef {
            id: id.to_owned(),
            platform: platform.to_owned(),
            name: value
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned(),
            usb_product: string_or_strings(build.get("usb_product")),
            usb_vendor: string_or_strings(build.get("usb_vendor")),
        };
        for entry in hwids {
            let Some(arr) = entry.as_array() else { continue };
            if arr.len() < 2 {
                continue;
            }
            let vid = arr[0].as_str().unwrap_or("");
            let pid = arr[1].as_str().unwrap_or("");
            let Some(usb) = UsbId::from_pair(vid, pid) else {
                continue;
            };
            if self
                .entries
                .iter()
                .any(|(u, r)| u == &usb && r.id == id && r.platform == platform)
            {
                continue;
            }
            self.entries.push((usb, board.clone()));
        }
    }

    /// Every board declaring this USB id, in insertion order.
    pub fn boards_for(&self, usb: &UsbId) -> Vec<&BoardRef> {
        self.entries
            .iter()
            .filter(|(u, _)| u == usb)
            .map(|(_, r)| r)
            .collect()
    }
}

/// Matches connected devices to installed boards using only USB ids.
///
/// Non-USB ports (no VID/PID) are ignored, so serial-port selection remains
/// independent. When several boards share a USB id, USB product descriptions
/// may narrow the candidates, but only when a description reliably matches a
/// board's declared `usb_product`; they never reject all valid VID/PID matches.
pub fn identify(devices: &[Device], index: &HwidIndex) -> Detection {
    let mut candidates: Vec<Candidate> = Vec::new();
    for device in devices {
        let Some(usb) = device.usb_id() else { continue };
        for board in index.boards_for(&usb) {
            let already = candidates.iter().any(|c| {
                c.board.platform == board.platform && c.board.id == board.id
            });
            if already {
                continue;
            }
            candidates.push(Candidate {
                board: board.clone(),
                port: device.port.clone(),
                usb_id: usb.clone(),
                description: device.description.clone(),
            });
        }
    }

    if candidates.is_empty() {
        return Detection::Unknown;
    }

    if candidates.len() > 1 {
        let scores: Vec<Option<u8>> = candidates
            .iter()
            .map(|c| board_product_score(&c.board, &c.description))
            .collect();
        if let Some(best) = scores.iter().filter_map(|score| *score).max() {
            let narrowed: Vec<Candidate> = candidates
                .iter()
                .zip(scores.iter())
                .filter(|(_, score)| **score == Some(best))
                .map(|(candidate, _)| candidate.clone())
                .collect();
            if !narrowed.is_empty() {
                candidates = narrowed;
            }
        }
    }

    if candidates.len() == 1 {
        Detection::Unique(candidates.remove(0))
    } else {
        Detection::Ambiguous(candidates)
    }
}

fn string_or_strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_owned()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn board_product_score(board: &BoardRef, description: &str) -> Option<u8> {
    board
        .usb_product
        .iter()
        .filter_map(|product| product_match_score(product, description))
        .max()
}

/// Scores how reliably a device description supports one `usb_product`.
/// Exact token equality is stronger than a contiguous token match (which
/// allows platform decorations such as `(COM3)`). Very short products are
/// ignored so generic words cannot pretend to identify a board.
fn product_match_score(product: &str, description: &str) -> Option<u8> {
    let product_tokens = normalized_tokens(product);
    if product_tokens.is_empty() {
        return None;
    }
    let chars: usize = product_tokens.iter().map(String::len).sum();
    if chars < 3 {
        return None;
    }
    let description_tokens = normalized_tokens(description);
    if description_tokens.is_empty() {
        return None;
    }
    if product_tokens == description_tokens {
        return Some(2);
    }
    if contains_tokens(&description_tokens, &product_tokens) {
        return Some(1);
    }
    None
}

fn normalized_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(|token| token.to_lowercase())
        .collect()
}

fn contains_tokens(haystack: &[String], needle: &[String]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// Extra properties of one board, read from its definition JSON file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoardInfo {
    pub name: String,
    pub mcu: String,
    pub vendor: String,
    pub frameworks: Vec<String>,
}

/// Parses a single board definition JSON (from `~/.platformio/platforms/<p>/boards/<id>.json`).
pub fn parse_board_info(json: &str) -> Option<BoardInfo> {
    let value: Value = serde_json::from_str(json).ok()?;
    let obj = value.as_object()?;
    Some(BoardInfo {
        name: obj.get("name").and_then(|v| v.as_str()).unwrap_or("").to_owned(),
        mcu: obj
            .get("mcu")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("build").and_then(|b| b.get("mcu")).and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_owned(),
        vendor: obj.get("vendor").and_then(|v| v.as_str()).unwrap_or("").to_owned(),
        frameworks: obj
            .get("frameworks")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default(),
    })
}

/// Parses `pio boards --json-output`.
pub fn parse_boards(json: &str) -> Vec<Board> {
    parse_boards_result(json).unwrap_or_default()
}

/// Like [`parse_boards`], but reports JSON that is not the expected array so
/// callers can distinguish a parse failure from an empty board list.
pub fn parse_boards_result(json: &str) -> Result<Vec<Board>, String> {
    let value = serde_json::from_str::<Value>(json)
        .map_err(|e| format!("`pio boards` returned invalid JSON: {e}"))?;
    let arr = value
        .as_array()
        .ok_or_else(|| "`pio boards` returned JSON that is not an array".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else { continue };
        let id = get_str(obj, "id");
        if id.is_empty() {
            continue;
        }
        out.push(Board {
            id,
            name: get_str(obj, "name"),
            platform: get_str(obj, "platform"),
            mcu: get_str(obj, "mcu"),
            vendor: get_str(obj, "vendor"),
            frameworks: obj
                .get("frameworks")
                .and_then(|f| f.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Parses `pio device list --json-output`.
#[allow(dead_code)]
pub fn parse_devices(json: &str) -> Vec<Device> {
    parse_devices_result(json).unwrap_or_default()
}

/// Like [`parse_devices`], but reports unexpected JSON instead of silently
/// returning an empty device list.
pub fn parse_devices_result(json: &str) -> Result<Vec<Device>, String> {
    let value = serde_json::from_str::<Value>(json)
        .map_err(|e| format!("`pio device list` returned invalid JSON: {e}"))?;
    let arr = value
        .as_array()
        .ok_or_else(|| "`pio device list` returned JSON that is not an array".to_string())?;
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else { continue };
        out.push(Device {
            port: get_str(obj, "port"),
            description: get_str(obj, "description"),
            hwid: get_str(obj, "hwid"),
        });
    }
    Ok(out)
}

fn get_str(obj: &serde_json::Map<String, Value>, key: &str) -> String {
    obj
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARDS_SAMPLE: &str = r#"[
      {"id":"esp32dev","name":"ESP32 Dev Module","platform":"espressif32","mcu":"ESP32","vendor":"Espressif","frameworks":["arduino","espidf"]},
      {"id":"esp32-c3-devkitm-1","name":"ESP32-C3-DevKitM-1","platform":"espressif32","mcu":"ESP32C3","vendor":"Espressif","frameworks":["arduino"]}
    ]"#;

    #[test]
    fn parses_boards() {
        let boards = parse_boards(BOARDS_SAMPLE);
        assert_eq!(boards.len(), 2);
        assert_eq!(boards[0].id, "esp32dev");
        assert_eq!(boards[0].summary(), "Espressif · ESP32");
        assert_eq!(boards[1].frameworks, vec!["arduino"]);
    }

    #[test]
    fn ignores_garbage() {
        assert!(parse_boards("not json").is_empty());
        assert!(parse_boards("42").is_empty());
    }

    #[test]
    fn result_parsers_report_unexpected_json() {
        assert!(parse_boards_result("not json").is_err());
        assert!(parse_boards_result("42").is_err());
        assert!(parse_boards_result("{}").is_err());
        assert!(parse_devices_result("not json").is_err());
        assert!(parse_devices_result("{}").is_err());
        assert_eq!(parse_devices_result("[]").unwrap().len(), 0);
        assert_eq!(parse_boards_result(BOARDS_SAMPLE).unwrap().len(), 2);
    }

    const DEVICES_SAMPLE: &str = r#"[
      {"port":"/dev/cu.usbmodem1","description":"USB JTAG","hwid":"239A:80ED"},
      {"port":"/dev/cu.debug-console","description":"n/a","hwid":"n/a"}
    ]"#;

    #[test]
    fn parses_devices_and_normalises_hwid() {
        let devices = parse_devices(DEVICES_SAMPLE);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].usb_id().map(|u| u.to_string()), Some("239A:80ED".into()));
        assert!(devices[1].usb_id().is_none());
    }

    #[test]
    fn parses_vidpid_from_usb_string() {
        let d = Device {
            port: "/dev/cu.usbmodem".into(),
            description: "USB JTAG".into(),
            hwid: "USB VID:PID=303A:1001 SER=10:00:3B:AE:DB:F8 LOCATION=2-1".into(),
        };
        assert_eq!(d.usb_id().map(|u| u.to_string()), Some("303A:1001".into()));
    }

    #[test]
    fn parses_windows_hardware_ids() {
        for (hwid, expected) in [
            (r"USB\VID_303A&PID_1001\10:00:3B:AE:DB:F8", "303A:1001"),
            (r"USB\VID_303A&PID_1001&MI_00\7&123456&0&0000", "303A:1001"),
            (r"FTDIBUS\VID_0403+PID_6001+A50285BI\0000", "0403:6001"),
            (r"usb\vid_303a&pid_1001\serial", "303A:1001"),
        ] {
            assert_eq!(
                UsbId::parse(hwid).map(|u| u.to_string()).as_deref(),
                Some(expected),
                "{hwid}"
            );
        }
    }

    #[test]
    fn usb_id_handles_hex_prefix_and_case() {
        assert_eq!(UsbId::parse("0x239a:0x80ed").unwrap().to_string(), "239A:80ED");
        assert_eq!(UsbId::parse("0X303A:0x1001").unwrap().to_string(), "303A:1001");
        assert!(UsbId::parse("n/a").is_none());
        assert!(UsbId::parse("no-colon").is_none());
    }

    const BOARD_DEF: &str = r#"{"build":{"hwids":[["0x239A","0x80ED"],["0x239A","0x8117"]]}}"#;

    #[test]
    fn hwid_index_matches_a_device() {
        let mut index = HwidIndex::default();
        index.add("espressif32", "adafruit_feather_esp32s2", BOARD_DEF);
        let usb = UsbId::parse("239A:80ED").unwrap();
        let hits = index.boards_for(&usb);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "adafruit_feather_esp32s2");
        assert_eq!(hits[0].platform, "espressif32");
        // a different id does not match
        let other = UsbId::parse("1234:5678").unwrap();
        assert!(index.boards_for(&other).is_empty());
    }

    #[test]
    fn hwid_index_dedupes_identical_entries() {
        let mut index = HwidIndex::default();
        index.add("espressif32", "board", BOARD_DEF);
        index.add("espressif32", "board", BOARD_DEF);
        let usb = UsbId::parse("239A:80ED").unwrap();
        assert_eq!(index.boards_for(&usb).len(), 1);
    }

    #[test]
    fn hwid_index_reads_board_metadata() {
        let mut index = HwidIndex::default();
        index.add(
            "arduino",
            "leonardo",
            r#"{
              "name": "Arduino Leonardo",
              "build": {
                "hwids": [["0x2341", "0x8036"]],
                "usb_product": "Arduino Leonardo",
                "usb_vendor": "Arduino LLC"
              }
            }"#,
        );
        let usb = UsbId::parse("2341:8036").unwrap();
        let hits = index.boards_for(&usb);
        assert_eq!(hits[0].name, "Arduino Leonardo");
        assert_eq!(hits[0].usb_product, vec!["Arduino Leonardo"]);
        assert_eq!(hits[0].usb_vendor, vec!["Arduino LLC"]);
    }

    fn device(port: &str, description: &str, hwid: &str) -> Device {
        Device {
            port: port.into(),
            description: description.into(),
            hwid: hwid.into(),
        }
    }

    #[test]
    fn identify_unique_and_unknown() {
        let mut index = HwidIndex::default();
        index.add("espressif32", "adafruit_feather_esp32s2", BOARD_DEF);

        let unique = identify(&[device("/dev/cu.usbmodem1", "USB JTAG", "239A:80ED")], &index);
        let Detection::Unique(candidate) = unique else { panic!("expected unique: {unique:?}") };
        assert_eq!(candidate.board.id, "adafruit_feather_esp32s2");
        assert_eq!(candidate.port, "/dev/cu.usbmodem1");

        // Non-USB ports and unknown USB ids provide no board evidence.
        assert_eq!(
            identify(
                &[
                    device("COM3", "Serial Port", "n/a"),
                    device("COM4", "Unknown USB", "1234:5678"),
                ],
                &index
            ),
            Detection::Unknown
        );
        assert_eq!(identify(&[], &index), Detection::Unknown);
    }

    #[test]
    fn identify_reports_ambiguous_shared_usb_ids() {
        let mut index = HwidIndex::default();
        index.add("arduino", "leonardo", BOARD_DEF);
        index.add("arduino", "arduboy", BOARD_DEF);
        let detection = identify(
            &[device("COM5", "USB Serial Device (COM5)", "239A:80ED")],
            &index,
        );
        let Detection::Ambiguous(candidates) = detection else {
            panic!("expected ambiguous: {detection:?}")
        };
        let ids: Vec<_> = candidates.iter().map(|c| c.board.id.as_str()).collect();
        assert_eq!(ids, vec!["leonardo", "arduboy"]);
    }

    #[test]
    fn identify_treats_same_id_on_different_platforms_as_distinct() {
        let mut index = HwidIndex::default();
        index.add("platform-a", "board", BOARD_DEF);
        index.add("platform-b", "board", BOARD_DEF);
        let detection = identify(&[device("COM5", "USB", "239A:80ED")], &index);
        let Detection::Ambiguous(candidates) = detection else {
            panic!("expected ambiguous: {detection:?}")
        };
        assert_eq!(candidates.len(), 2);
    }

    #[test]
    fn identify_uses_usb_product_to_refine_shared_id() {
        let mut index = HwidIndex::default();
        index.add(
            "platform-a",
            "board-a",
            r#"{"name":"Board A","build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino Leonardo"}}"#,
        );
        index.add(
            "platform-b",
            "board-b",
            r#"{"name":"Board B","build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino Uno"}}"#,
        );
        let detection = identify(
            &[device("COM5", "Arduino Leonardo (COM5)", "2341:8036")],
            &index,
        );
        let Detection::Unique(candidate) = detection else {
            panic!("expected unique: {detection:?}")
        };
        assert_eq!(candidate.board.id, "board-a");
    }

    #[test]
    fn product_description_never_rejects_valid_usb_id_matches() {
        // Unique VID/PID match with a different product string stays unique.
        let mut index = HwidIndex::default();
        index.add(
            "platform-a",
            "board-a",
            r#"{"build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino Leonardo"}}"#,
        );
        let detection = identify(&[device("COM5", "Some Other Product", "2341:8036")], &index);
        let Detection::Unique(candidate) = detection else {
            panic!("expected unique: {detection:?}")
        };
        assert_eq!(candidate.board.id, "board-a");

        // With an ambiguous VID/PID, no product match keeps every candidate.
        index.add(
            "platform-b",
            "board-b",
            r#"{"build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino Uno"}}"#,
        );
        let detection = identify(&[device("COM5", "Some Other Product", "2341:8036")], &index);
        let Detection::Ambiguous(candidates) = detection else {
            panic!("expected ambiguous: {detection:?}")
        };
        assert_eq!(candidates.len(), 2);
    }

    #[test]
    fn product_description_refinement_keeps_multiple_matches_ambiguous() {
        let mut index = HwidIndex::default();
        index.add(
            "platform-a",
            "board-a",
            r#"{"build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino"}}"#,
        );
        index.add(
            "platform-b",
            "board-b",
            r#"{"build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino Leonardo"}}"#,
        );
        // Both products appear in the description; the exact longer match wins.
        let detection = identify(&[device("COM5", "Arduino Leonardo", "2341:8036")], &index);
        let Detection::Unique(candidate) = detection else {
            panic!("expected unique: {detection:?}")
        };
        assert_eq!(candidate.board.id, "board-b");

        // A generic description matching both products stays ambiguous.
        let mut index = HwidIndex::default();
        index.add(
            "platform-a",
            "board-a",
            r#"{"build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino"}}"#,
        );
        index.add(
            "platform-b",
            "board-b",
            r#"{"build":{"hwids":[["0x2341","0x8036"]],"usb_product":"Arduino Leonardo"}}"#,
        );
        let detection = identify(
            &[device("COM5", "Arduino Leonardo (COM5)", "2341:8036")],
            &index,
        );
        let Detection::Ambiguous(candidates) = detection else {
            panic!("expected ambiguous: {detection:?}")
        };
        assert_eq!(candidates.len(), 2);
    }
}
