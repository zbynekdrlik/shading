//! The operator's own names for Bluetooth cameras (shading#45, owner 15.12.2026): a camera's
//! Bluetooth name cannot be changed on the camera, so the panel names it ("cam5"). The camera stays
//! keyed by its address. The map lives in [`NAMES_FILE`] (JSON, `{"AA:BB:..": "cam5"}`), written
//! through the read-only root's rw window like relay.env, so it survives a reboot.

use std::collections::BTreeMap;
use std::path::Path;

/// Where the names live (the relay's own file; camera-box's provisioning does not write it).
pub const NAMES_FILE: &str = "/etc/bkshading/ble-names.json";

/// The names in `path`. A missing file = no names; an unreadable or damaged one is logged and read
/// as no names (the relay still runs; the next rename writes a good file).
pub fn load(path: &Path) -> BTreeMap<String, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(e) => {
            tracing::error!(file = %path.display(), error = %e, "cannot read the camera names");
            return BTreeMap::new();
        }
    };
    match parse(&text) {
        Ok(names) => {
            tracing::info!(file = %path.display(), count = names.len(), "camera names loaded");
            names
        }
        Err(e) => {
            tracing::error!(file = %path.display(), error = %e, "the camera names file is damaged");
            BTreeMap::new()
        }
    }
}

/// The map from the file's text: addresses upper-cased, empty names dropped. Pure.
pub fn parse(text: &str) -> Result<BTreeMap<String, String>, String> {
    let raw: BTreeMap<String, String> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    Ok(raw
        .into_iter()
        .map(|(a, n)| (a.trim().to_ascii_uppercase(), n.trim().to_string()))
        .filter(|(_, n)| !n.is_empty())
        .collect())
}

/// The file's text for `names` (one entry per line, sorted, a trailing newline). Pure.
pub fn render(names: &BTreeMap<String, String>) -> String {
    let mut text = serde_json::to_string_pretty(names).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

/// `names` with `address` set to `name`, or removed for an empty name. Pure.
pub fn with_name(
    names: &BTreeMap<String, String>,
    address: &str,
    name: &str,
) -> BTreeMap<String, String> {
    let mut out = names.clone();
    let key = address.trim().to_ascii_uppercase();
    if name.is_empty() {
        out.remove(&key);
    } else {
        out.insert(key, name.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_map_round_trips_keyed_by_the_upper_case_address_45() {
        let names = with_name(&BTreeMap::new(), "b4:e3:f9:4b:12:08", "cam5");
        let text = render(&names);
        assert!(text.ends_with('\n'));
        assert_eq!(parse(&text).unwrap(), names);
        assert_eq!(
            names.get("B4:E3:F9:4B:12:08").map(String::as_str),
            Some("cam5")
        );
        assert!(with_name(&names, "B4:E3:F9:4B:12:08", "").is_empty());
        let parsed = parse(r#"{"aa:bb:cc:dd:ee:ff": " cam1 ", "11:22:33:44:55:66": ""}"#).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed["AA:BB:CC:DD:EE:FF"], "cam1");
        assert!(parse("not json").is_err());
    }
}
