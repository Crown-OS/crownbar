//! The value of a default-device metadata key: `{"name":"<node.name>"}`.

use serde_json::Value;

pub fn decode(value: &str) -> Option<String> {
    let value: Value = serde_json::from_str(value).ok()?;
    Some(value.get("name")?.as_str()?.to_owned())
}

pub fn encode(name: &str) -> String {
    serde_json::json!({ "name": name }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_survives_the_round_trip() {
        for name in ["alsa_output.pci-0000_00_1f.3.analog-stereo", r#"a "b" \c"#] {
            assert_eq!(decode(&encode(name)).as_deref(), Some(name));
        }
    }

    #[test]
    fn a_value_without_a_name_is_no_default() {
        for value in ["", "null", "{}", r#"{"name":3}"#, "speakers"] {
            assert_eq!(decode(value), None, "{value}");
        }
    }
}
