//! Turn one readsb `--net-json-port` line into a [`Fix`].

use serde_json::Value;

use crate::frame::{Aircraft, Callsign, EmergencyKind, Fix, Icao, deg_e7};

/// One `--net-json-port` line. `None` means skip the line.
///
/// `now` has to be a Unix second that fits in a `u32`. Latitude and longitude have to be present.
/// `seen_pos` is ignored. On this port it is 0. Contest time is ground arrival, not `now`.
pub fn fix_from_json_line(bytes: &[u8]) -> Option<Fix> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    parse_now(&value)?;
    Some(Fix {
        aircraft: aircraft_from_position(&value)?,
    })
}

fn parse_now(value: &Value) -> Option<u32> {
    let now = value.get("now").and_then(Value::as_f64)?;
    if !now.is_finite() || now < 0.0 || now > f64::from(u32::MAX) {
        return None;
    }
    Some(now.trunc() as u32)
}

fn aircraft_from_position(entry: &Value) -> Option<Aircraft> {
    let hex = entry.get("hex")?.as_str()?;
    let icao = parse_icao(hex)?;
    let latitude = finite_number(entry.get("lat")?)?;
    let longitude = finite_number(entry.get("lon")?)?;
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return None;
    }
    Some(Aircraft {
        icao,
        callsign: Callsign::pad(entry.get("flight").and_then(Value::as_str).unwrap_or("")),
        latitude_e7: deg_e7(latitude),
        longitude_e7: deg_e7(longitude),
        altitude_ft: altitude(entry),
        ground_speed_kt: ground_speed(entry),
        track_deg: track(entry),
        emergency: emergency_kind(entry),
    })
}

/// A known name wins. `reserved` still yields to squawk 7700, 7600, or 7500.
/// Those squawks apply when the name is missing, empty, `none`, or unknown.
fn emergency_kind(entry: &Value) -> Option<EmergencyKind> {
    let named = entry
        .get("emergency")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty() && !text.eq_ignore_ascii_case("none"))
        .and_then(kind_from_name);
    let squawk = kind_from_squawk(entry);
    match named {
        Some(kind) if kind != EmergencyKind::Reserved => Some(kind),
        named => squawk.or(named),
    }
}

fn kind_from_name(text: &str) -> Option<EmergencyKind> {
    const NAMES: &[(&str, EmergencyKind)] = &[
        ("general", EmergencyKind::General),
        ("lifeguard", EmergencyKind::Lifeguard),
        ("minfuel", EmergencyKind::MinFuel),
        ("nordo", EmergencyKind::Nordo),
        ("unlawful", EmergencyKind::Unlawful),
        ("downed", EmergencyKind::Downed),
        ("reserved", EmergencyKind::Reserved),
    ];
    NAMES
        .iter()
        .find(|(name, _)| text.eq_ignore_ascii_case(name))
        .map(|(_, kind)| *kind)
}

fn kind_from_squawk(entry: &Value) -> Option<EmergencyKind> {
    match entry.get("squawk")? {
        Value::String(text) => squawk_code(text.trim()),
        Value::Number(number) => squawk_code(&number.as_u64()?.to_string()),
        _ => None,
    }
}

/// readsb prints four digits. `07700` is not `7700`.
fn squawk_code(text: &str) -> Option<EmergencyKind> {
    match text {
        "7700" => Some(EmergencyKind::General),
        "7600" => Some(EmergencyKind::Nordo),
        "7500" => Some(EmergencyKind::Unlawful),
        _ => None,
    }
}

/// readsb writes six hex digits, optionally with one leading `~`.
fn parse_icao(hex: &str) -> Option<Icao> {
    let digits = hex.strip_prefix('~').unwrap_or(hex);
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16)
        .ok()
        .and_then(Icao::from_u24)
}

fn finite_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn altitude(entry: &Value) -> Option<i32> {
    match entry.get("alt_baro") {
        Some(Value::Number(number)) => match number.as_f64() {
            Some(n) => round_i32(n),
            None => geometric(entry),
        },
        _ => geometric(entry),
    }
}

fn geometric(entry: &Value) -> Option<i32> {
    entry
        .get("alt_geom")
        .and_then(finite_number)
        .and_then(round_i32)
}

fn round_i32(number: f64) -> Option<i32> {
    if !number.is_finite() {
        return None;
    }
    let rounded = number.round();
    if rounded <= f64::from(i32::MIN) || rounded > f64::from(i32::MAX) {
        None
    } else {
        Some(rounded as i32)
    }
}

fn ground_speed(entry: &Value) -> Option<u16> {
    let knots = entry.get("gs").and_then(finite_number)?;
    if knots < 0.0 {
        return None;
    }
    let rounded = knots.round();
    if rounded >= 65535.0 {
        Some(65534)
    } else {
        Some(rounded as u16)
    }
}

fn track(entry: &Value) -> Option<u16> {
    let degrees = entry.get("track").and_then(finite_number)?;
    let rounded = degrees.round();
    if !(0.0..=360.0).contains(&rounded) {
        return None;
    }
    let degrees = rounded as u16;
    if degrees == 360 {
        Some(0)
    } else {
        Some(degrees)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::pack_frame;

    const PUBLISHED_LINE: &str = r#"{"now":1700000000.9,"hex":"40621d","flight":"BAW123","lat":52.2572021484375,"lon":3.91937255859375,"alt_baro":38000,"gs":450.2,"track":271.4}"#;

    fn icao(n: u32) -> Icao {
        Icao::from_u24(n).expect("24-bit")
    }

    #[test]
    fn a_json_line_is_one_frame_and_a_document_is_not() {
        let fix = fix_from_json_line(PUBLISHED_LINE.as_bytes()).expect("line");
        assert_eq!(fix.aircraft.icao, icao(0x40621D));
        assert_eq!(fix.aircraft.callsign.as_bytes(), *b"BAW123  ");
        assert_eq!(fix.aircraft.altitude_ft, Some(38_000));
        assert_eq!(fix.aircraft.ground_speed_kt, Some(450));
        assert_eq!(fix.aircraft.track_deg, Some(271));
        assert!(
            fix_from_json_line(
                br#"{"now":1700000000.9,"aircraft":[{"hex":"40621d","lat":52.2572021484375,"lon":3.91937255859375}]}"#
            )
            .is_none()
        );
    }

    #[test]
    fn a_line_requires_now_lat_and_lon() {
        let fresh = fix_from_json_line(
            br#"{"now":1700000000.9,"hex":"40621d","lat":52.2572021484375,"lon":3.91937255859375,"seen_pos":0}"#,
        )
        .expect("fresh");
        assert_eq!(fresh.aircraft.icao, icao(0x40621D));

        let old = fix_from_json_line(
            br#"{"now":1700000000.9,"hex":"40621d","lat":52.2572021484375,"lon":3.91937255859375,"seen_pos":100}"#,
        )
        .expect("old position still a line");
        assert_eq!(old.aircraft.icao, icao(0x40621D));

        assert!(fix_from_json_line(br#"{"hex":"40621d","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":-1,"hex":"40621d","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":1700000000,"hex":"40621d","lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":1700000000,"hex":"40621d","lat":1}"#).is_none());
        assert!(
            fix_from_json_line(br#"{"now":"1700000000","hex":"40621d","lat":1,"lon":2}"#).is_none()
        );
        assert!(fix_from_json_line(br#"{"now":1e20,"hex":"40621d","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(b"not json").is_none());
        assert!(fix_from_json_line(br#"{"now":1,"aircraft":[]}"#).is_none());
        assert!(
            fix_from_json_line(
                br#"{"now":30,"hex":"40621d","squawk":"7700","emergency":"general"}"#
            )
            .is_none()
        );
    }

    #[test]
    fn line_sentinels_and_track_wrap() {
        let unknown =
            fix_from_json_line(br#"{"now":10,"hex":"abc123","lat":0,"lon":0,"gs":-1,"track":-5}"#)
                .expect("unknown");
        assert_eq!(unknown.aircraft.altitude_ft, None);
        assert_eq!(unknown.aircraft.ground_speed_kt, None);
        assert_eq!(unknown.aircraft.track_deg, None);

        let saturated = fix_from_json_line(
            br#"{"now":10,"hex":"abc124","lat":0,"lon":1,"alt_baro":"ground","gs":65534.6,"track":360}"#,
        )
        .expect("saturated");
        assert_eq!(saturated.aircraft.altitude_ft, None);
        assert_eq!(saturated.aircraft.ground_speed_kt, Some(65534));
        assert_eq!(saturated.aircraft.track_deg, Some(0));

        let on_ground = fix_from_json_line(
            br#"{"now":10,"hex":"000001","lat":1,"lon":2,"alt_baro":"ground","alt_geom":3280.4}"#,
        )
        .expect("ground uses geom");
        assert_eq!(on_ground.aircraft.altitude_ft, Some(3280));

        let geometric =
            fix_from_json_line(br#"{"now":10,"hex":"000001","lat":1,"lon":2,"alt_geom":3280.4}"#)
                .expect("geom");
        assert_eq!(geometric.aircraft.altitude_ft, Some(3280));
        assert_eq!(geometric.aircraft.ground_speed_kt, None);
        assert_eq!(geometric.aircraft.track_deg, None);
        let frame = pack_frame(&geometric);
        assert_eq!(i32::from_le_bytes(frame[23..27].try_into().unwrap()), 3280);
    }

    fn callsign_on_wire(line: &[u8]) -> [u8; 8] {
        let frame = pack_frame(&fix_from_json_line(line).expect("line"));
        frame[7..15].try_into().expect("callsign")
    }

    #[test]
    fn callsign_is_eight_space_padded_bytes() {
        assert_eq!(
            callsign_on_wire(br#"{"now":10,"hex":"abc123","lat":0,"lon":0}"#),
            *b"        "
        );
        assert_eq!(
            callsign_on_wire(br#"{"now":10,"hex":"abc123","flight":"BAW123","lat":0,"lon":0}"#),
            *b"BAW123  "
        );
        assert_eq!(
            callsign_on_wire(br#"{"now":10,"hex":"abc123","flight":"ABCDEFGH","lat":0,"lon":0}"#),
            *b"ABCDEFGH"
        );
        assert_eq!(
            callsign_on_wire(br#"{"now":10,"hex":"abc123","flight":"ABCDEFGHIJ","lat":0,"lon":0}"#),
            *b"ABCDEFGH"
        );
    }

    #[test]
    fn drops_a_bad_hex() {
        let tilde =
            fix_from_json_line(br#"{"now":1,"hex":"~40621d","lat":1,"lon":2}"#).expect("tilde");
        assert_eq!(tilde.aircraft.icao, icao(0x40621D));
        assert!(Icao::from_u24(0x0100_0000).is_none());
        assert!(fix_from_json_line(br#"{"now":1,"hex":"40G621","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":1,"hex":"abcdefg","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":1,"hex":" abc","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":1,"hex":"~~40621d","lat":1,"lon":2}"#).is_none());
        assert!(fix_from_json_line(br#"{"now":1,"hex":"40621d","lat":91,"lon":2}"#).is_none());
    }

    #[test]
    fn emergency_names_and_squawks_on_a_line() {
        let cases = [
            (r#""squawk":"7700""#, 1u8),
            (r#""squawk":"7600""#, 4),
            (r#""squawk":"7500""#, 5),
            (r#""squawk":7700"#, 1),
            (r#""squawk":7600"#, 4),
            (r#""squawk":7500"#, 5),
            (r#""squawk":" 7700 ""#, 1),
            (r#""squawk":"07700""#, 0),
            (r#""squawk":"77000""#, 0),
            (r#""squawk":"0770""#, 0),
            (r#""emergency":"general""#, 1),
            (r#""emergency":"lifeguard""#, 2),
            (r#""emergency":"minfuel""#, 3),
            (r#""emergency":"nordo""#, 4),
            (r#""emergency":"unlawful""#, 5),
            (r#""emergency":"downed""#, 6),
            (r#""emergency":"GENERAL""#, 1),
            (r#""emergency":"unlawful","squawk":"7700""#, 5),
            (r#""emergency":"none","squawk":"7700""#, 1),
            (r#""emergency":"","squawk":"7600""#, 4),
            (r#""emergency":"none""#, 0),
            (r#""squawk":"1000""#, 0),
            (r#""emergency":"medical""#, 0),
            (r#""emergency":"medical","squawk":"7700""#, 1),
            (r#""emergency":"reserved""#, 7),
            (r#""emergency":"RESERVED""#, 7),
            (r#""emergency":"reserved","squawk":"1000""#, 7),
            (r#""emergency":"reserved","squawk":"7700""#, 1),
            (r#""emergency":"reserved","squawk":"7600""#, 4),
            (r#""emergency":"reserved","squawk":"7500""#, 5),
        ];
        for (extra, code) in cases {
            let line = format!(
                r#"{{"now":1700000000.9,"hex":"40621d","lat":52.2572021484375,"lon":3.91937255859375,{extra}}}"#
            );
            let fix = fix_from_json_line(line.as_bytes()).expect(extra);
            let frame = pack_frame(&fix);
            assert_eq!(frame[31], code, "{extra}");
        }

        let named = fix_from_json_line(
            br#"{"now":1700000000.9,"hex":"40621d","flight":"BAW123","lat":52.2572021484375,"lon":3.91937255859375,"alt_baro":38000,"gs":450.2,"track":271.4,"emergency":"general"}"#,
        )
        .expect("named");
        let squawk = fix_from_json_line(
            br#"{"now":1700000000.9,"hex":"40621d","flight":"BAW123","lat":52.2572021484375,"lon":3.91937255859375,"alt_baro":38000,"gs":450.2,"track":271.4,"squawk":"7700"}"#,
        )
        .expect("squawk");
        assert_eq!(pack_frame(&named), pack_frame(&squawk));
        assert_eq!(named.aircraft.emergency, Some(EmergencyKind::General));
    }
}
