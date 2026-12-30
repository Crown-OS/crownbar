/// The six bytes of an address such as `AA:BB:CC:DD:EE:FF`.
pub fn parse(address: &str) -> Option<[u8; 6]> {
    let mut bytes = [0; 6];
    let mut fields = address.split(':');
    for byte in &mut bytes {
        *byte = u8::from_str_radix(fields.next()?, 16).ok()?;
    }
    fields.next().is_none().then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_six_hex_fields_are_an_address() {
        assert_eq!(
            parse("AA:bb:0C:00:10:FF"),
            Some([0xaa, 0xbb, 0x0c, 0, 0x10, 0xff])
        );
        for invalid in [
            "",
            "AA:BB:CC:DD:EE",
            "AA:BB:CC:DD:EE:FF:00",
            "AA:BB:CC:DD:EE:GG",
        ] {
            assert_eq!(parse(invalid), None, "{invalid}");
        }
    }
}
