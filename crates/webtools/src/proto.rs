//! Protobuf in URLs, as data. Some sites keep a search's state in a query parameter that holds an
//! encoded protobuf message (Google Hotels' `ts` holds the dates and guests). A site file writes
//! the message as JSON, and `{name}` in its `url` becomes the message encoded as base64url; a
//! rule reads a field back from a link the page itself builds. Nothing here knows a site: the
//! field numbers are the site file's.
use crate::sites::Trip;
use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// The most bytes a message takes: a template can't grow into a bomb by repeating itself.
const MAX: usize = 4096;

/// The most times a field repeats.
const TIMES_MAX: u64 = 255;

/// A message written in a site file: an object of field numbers. A field's value is one of
///
/// - a whole number, written as a varint;
/// - a string, written as it is;
/// - `{ "int": "{nights}" }`: a whole number the trip fills in (`{adults}`, `{nights}`, or a date
///   as `{checkin:yyyy}`);
/// - `{ "times": "{adults}", "of": value }`: `value`, that many times;
/// - an object: a message inside the message.
///
/// A list holds one field's values, one after the other. Fields are written in order of number.
#[derive(Debug)]
pub struct Message(BTreeMap<u32, Vec<Field>>);

#[derive(Debug)]
enum Field {
    Num(u64),
    Int(String),
    Text(String),
    Times(String, Box<Field>),
    Message(Message),
}

impl schemars::JsonSchema for Message {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ProtobufMessage".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A protobuf message as an object of field numbers (positive whole numbers) to a value or a list of values: a whole number, a string, `{\"int\": \"{nights}\"}`, `{\"times\": \"{adults}\", \"of\": value}`, or an object, a message inside the message.",
            "type": "object",
            "propertyNames": { "pattern": "^[1-9][0-9]*$" }
        })
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        if !v.is_object() {
            return Err(serde::de::Error::custom(
                "a protobuf message is an object of field numbers",
            ));
        }
        Message::parse(&v).map_err(serde::de::Error::custom)
    }
}

impl Message {
    fn parse(v: &Value) -> Result<Message, String> {
        let Value::Object(fields) = v else {
            return Err("a message is an object of field numbers".into());
        };
        let mut out = BTreeMap::new();
        for (k, v) in fields {
            let n: u32 = (k.parse().ok())
                .filter(|n| (1..1 << 29).contains(n))
                .ok_or(format!("{k:?} is no field number (1 and up)"))?;
            let values = match v {
                Value::Array(all) => all.iter().map(Field::parse).collect::<Result<_, _>>()?,
                v => vec![Field::parse(v)?],
            };
            out.insert(n, values);
        }
        Ok(Message(out))
    }

    /// Whether a number of the message the trip fills in names `placeholder`, such as `{adults}`.
    pub fn mentions(&self, placeholder: &str) -> bool {
        self.0.values().flatten().any(|f| f.mentions(placeholder))
    }

    /// The message with the trip's values filled in, as base64url without padding.
    pub fn encode(&self, trip: &Trip) -> Result<String> {
        let mut out = Vec::new();
        self.write(trip, &mut out)?;
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(out))
    }

    fn write(&self, trip: &Trip, out: &mut Vec<u8>) -> Result<()> {
        for (n, values) in &self.0 {
            for v in values {
                v.write(*n, trip, out)?;
            }
        }
        Ok(())
    }
}

impl Field {
    fn parse(v: &Value) -> Result<Field, String> {
        match v {
            Value::Number(n) => (n.as_u64().map(Field::Num))
                .ok_or_else(|| format!("{n} is no whole number of 0 or more")),
            Value::String(s) => Ok(Field::Text(s.clone())),
            Value::Object(o) if o.contains_key("int") => match (o.len(), &o["int"]) {
                (1, Value::String(t)) => Ok(Field::Int(t.clone())),
                _ => Err("`int` is the only key of `{ \"int\": \"{nights}\" }`".into()),
            },
            Value::Object(o) if o.contains_key("times") => {
                match (o.len(), &o["times"], o.get("of")) {
                    (2, Value::String(t), Some(of)) => {
                        Ok(Field::Times(t.clone(), Box::new(Field::parse(of)?)))
                    }
                    _ => Err("`times` takes `{ \"times\": \"{adults}\", \"of\": value }`".into()),
                }
            }
            Value::Object(_) => Ok(Field::Message(Message::parse(v)?)),
            _ => Err(format!("{v} is no number, string or object")),
        }
    }

    fn mentions(&self, placeholder: &str) -> bool {
        match self {
            Field::Num(_) | Field::Text(_) => false,
            Field::Int(t) => t.contains(placeholder),
            Field::Times(t, of) => t.contains(placeholder) || of.mentions(placeholder),
            Field::Message(m) => m.mentions(placeholder),
        }
    }

    fn write(&self, n: u32, trip: &Trip, out: &mut Vec<u8>) -> Result<()> {
        if out.len() > MAX {
            bail!("a protobuf message is at most {MAX} bytes");
        }
        let tag = u64::from(n) << 3;
        match self {
            Field::Num(v) => {
                varint(tag, out);
                varint(*v, out);
            }
            Field::Int(t) => {
                varint(tag, out);
                varint(whole(t, trip)?, out);
            }
            Field::Text(s) => bytes(tag, s.as_bytes(), out),
            Field::Message(m) => {
                let mut inner = Vec::new();
                m.write(trip, &mut inner)?;
                bytes(tag, &inner, out);
            }
            Field::Times(t, of) => {
                let times = whole(t, trip)?;
                if times > TIMES_MAX {
                    bail!("`times` {t:?} is {times}: at most {TIMES_MAX}");
                }
                for _ in 0..times {
                    of.write(n, trip, out)?;
                }
            }
        }
        Ok(())
    }
}

/// `text` with the trip's placeholders filled, as a whole number.
fn whole(text: &str, trip: &Trip) -> Result<u64> {
    let filled = trip.fill(text);
    filled
        .parse()
        .map_err(|_| anyhow!("{text:?} is {filled:?}, no whole number"))
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn bytes(tag: u64, v: &[u8], out: &mut Vec<u8>) {
    varint(tag | 2, out);
    varint(v.len() as u64, out);
    out.extend_from_slice(v);
}

/// Where a rule reads a protobuf message from the links of a page, such as the `ts` of a link
/// Google builds for the dates it priced.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct Read {
    /// The query parameter of the link that holds the message, as base64url.
    param: String,
    /// The field to read: field numbers from the top, joined by dots (`3.2.2.1`). A list's
    /// first value counts.
    path: String,
    /// The field is a date, a message of the year (1), the month (2) and the day (3): read it as
    /// `yyyy-mm-dd`.
    #[serde(default)]
    date: bool,
    /// Read how many times the field is there, not its value; none when it is there no time or
    /// its message is not.
    #[serde(default)]
    count: bool,
}

impl Read {
    /// Why this can't read anything, for a site file's check.
    pub fn check(&self) -> Result<()> {
        if self.param.is_empty() {
            bail!("`protobuf.param` names a query parameter, such as \"ts\"");
        }
        if self.date && self.count {
            bail!("`protobuf` reads a `date` or a `count`, not both");
        }
        self.numbers().map(drop)
    }

    fn numbers(&self) -> Result<Vec<u32>> {
        let all: Result<Vec<u32>, _> = self.path.split('.').map(str::parse).collect();
        all.map_err(|_| anyhow!("`protobuf.path` is field numbers joined by dots, such as 3.2.2.1"))
    }

    /// What `link` holds at the path: its parameter's message decoded. Nothing when the link has
    /// no such parameter, the message is not one, or it lacks the field.
    pub fn read(&self, link: &str) -> Option<String> {
        let base = url::Url::parse("https://link.invalid/").ok()?;
        let url = base.join(link).ok()?;
        let value = url.query_pairs().find(|(k, _)| *k == self.param)?.1;
        let message = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(value.trim_end_matches('='))
            .ok()?;
        let path = self.numbers().ok()?;
        let (last, parents) = path.split_last()?;
        let mut at = message.as_slice();
        for n in parents {
            at = fields(at)?.into_iter().find_map(|(f, w)| match w {
                Wire::Bytes(b) if f == *n => Some(b),
                _ => None,
            })?;
        }
        let found: Vec<Wire> = (fields(at)?.into_iter())
            .filter(|(f, _)| f == last)
            .map(|(_, w)| w)
            .collect();
        if self.count {
            // None is not zero: a message with no such field says nothing of how many.
            return Some(found.len().to_string()).filter(|n| n != "0");
        }
        match (found.first()?, self.date) {
            (Wire::Bytes(b), true) => {
                let part = |n| {
                    fields(b)?.into_iter().find_map(|(f, w)| match w {
                        Wire::Varint(v) if f == n => Some(v),
                        _ => None,
                    })
                };
                Some(format!("{:04}-{:02}-{:02}", part(1)?, part(2)?, part(3)?))
            }
            (_, true) => None,
            (Wire::Varint(v), false) => Some(v.to_string()),
            (Wire::Bytes(b), false) => {
                Some(String::from_utf8(b.to_vec()).ok()?).filter(|s| !s.is_empty())
            }
        }
    }
}

enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

/// The fields of the message `b`, in order; nothing when it is not a well-formed one.
fn fields(mut b: &[u8]) -> Option<Vec<(u32, Wire<'_>)>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let tag = take_varint(&mut b)?;
        let n = u32::try_from(tag >> 3).ok().filter(|n| *n > 0)?;
        let wire = match tag & 7 {
            0 => Wire::Varint(take_varint(&mut b)?),
            2 => {
                let len = usize::try_from(take_varint(&mut b)?).ok()?;
                let (field, rest) = b.split_at_checked(len)?;
                b = rest;
                Wire::Bytes(field)
            }
            // Fixed-width numbers: skipped, as no field a site reads is one.
            1 => {
                b = b.get(8..)?;
                continue;
            }
            5 => {
                b = b.get(4..)?;
                continue;
            }
            _ => return None,
        };
        out.push((n, wire));
    }
    Some(out)
}

fn take_varint(b: &mut &[u8]) -> Option<u64> {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let (&byte, rest) = b.split_first()?;
        *b = rest;
        v |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trip(checkin: &str, checkout: &str, adults: u8) -> Trip {
        Trip::new(checkin.parse().unwrap(), checkout.parse().unwrap(), adults)
    }

    /// Google's `ts` as the issues give it: the place, the dates, the guests and the currency.
    fn google(extra: &str, place: &str, flags: &str, currency: &str) -> Message {
        let date = |d: &str| {
            format!(
                r#"{{"1": {{"int": "{{{d}:yyyy}}"}}, "2": {{"int": "{{{d}:mm}}"}}, "3": {{"int": "{{{d}:dd}}"}}}}"#
            )
        };
        let json = format!(
            r#"{{"1": 1, {extra}
                "3": {{{place} "2": {{"2": {{"1": {}, "2": {}, "3": {{"int": "{{nights}}"}}}}, "6": {flags}}}}},
                "5": {currency}}}"#,
            date("checkin"),
            date("checkout")
        );
        serde_json::from_str(&json).unwrap()
    }

    const ITAIM: &str = r#""1": {"2": {"1": "/m/076y27q", "7": "Itaim Bibi"}, "3": ""},"#;
    const BRL: &str = r#"{"1": {"7": "BRL"}, "3": ""}"#;
    const ADULTS: &str = r#""2": {"1": {"times": "{adults}", "of": {"1": 3}}, "2": 1},"#;

    #[test]
    fn google_s_ts_for_one_adult_is_what_the_page_made() {
        // Issue #151: Itaim Bibi, 10 to 11 December 2026, one adult.
        let got = google(ADULTS, ITAIM, r#"{"1": 1}"#, BRL)
            .encode(&trip("2026-12-10", "2026-12-11", 1))
            .unwrap();
        assert_eq!(
            got,
            "CAESBgoCCAMQARo6ChwSGAoKL20vMDc2eTI3cToKSXRhaW0gQmliaRoAEhoSFAoHCOoPEAwYChIHCOoPEAwYCxgBMgIIASoJCgU6A0JSTBoA"
        );
    }

    #[test]
    fn a_field_repeats_once_for_each_adult() {
        let got = google(ADULTS, ITAIM, r#"{"1": 1}"#, BRL)
            .encode(&trip("2026-12-10", "2026-12-11", 3))
            .unwrap();
        assert_eq!(
            got,
            "CAESDgoCCAMKAggDCgIIAxABGjoKHBIYCgovbS8wNzZ5MjdxOgpJdGFpbSBCaWJpGgASGhIUCgcI6g8QDBgKEgcI6g8QDBgLGAEyAggBKgkKBToDQlJMGgA"
        );
    }

    #[test]
    fn text_zero_and_the_nights_come_out_as_the_page_wrote_them() {
        // The default stay of the first comment of #151: no guests field, accents in the place,
        // a `6` of `{2: 0}`, and 1 night.
        let place = r#""1": {"2": {"1": "/g/1td21crf", "7": "São Paulo"}},"#;
        let got = google("", place, r#"{"2": 0}"#, r#"{"1": {"7": "BRL"}}"#)
            .encode(&trip("2026-12-15", "2026-12-16", 2))
            .unwrap();
        assert_eq!(
            got,
            "CAEaOQobEhkKCy9nLzF0ZDIxY3JmOgpTw6NvIFBhdWxvEhoSFAoHCOoPEAwYDxIHCOoPEAwYEBgBMgIQACoHCgU6A0JSTA"
        );
        // Three nights across the new year, as the page of the fixture writes them.
        let place = r#""1": {"2": {"1": "/m/0l3q2", "7": "Belo Horizonte"}},"#;
        let got = google("", place, r#"{"1": 1}"#, r#"{"1": {"7": "BRL"}}"#)
            .encode(&trip("2026-12-30", "2027-01-02", 2))
            .unwrap();
        assert_eq!(
            got,
            "CAEaOgocEhoKCC9tLzBsM3EyOg5CZWxvIEhvcml6b250ZRIaEhQKBwjqDxAMGB4SBwjrDxABGAIYAzICCAEqBwoFOgNCUkw"
        );
    }

    #[test]
    fn a_template_that_cannot_be_says_what_is_wrong() {
        let why = |json: &str| match serde_json::from_str::<Message>(json) {
            Ok(m) => m
                .encode(&trip("2026-12-10", "2026-12-11", 2))
                .unwrap_err()
                .to_string(),
            Err(e) => e.to_string(),
        };
        assert!(why(r#"{"x": 1}"#).contains("no field number"));
        assert!(why(r#"{"0": 1}"#).contains("no field number"));
        assert!(why(r#"{"1": -1}"#).contains("no whole number"));
        assert!(why(r#"{"1": true}"#).contains("no number, string or object"));
        assert!(why(r#"{"1": {"int": 1}}"#).contains("only key"));
        assert!(why(r#"{"1": {"times": "2"}}"#).contains("takes"));
        assert!(why("[1]").contains("object of field numbers"));
        assert!(why(r#"{"1": {"int": "{checkin}"}}"#).contains("no whole number"));
        assert!(why(r#"{"1": {"times": "300", "of": 1}}"#).contains("at most 255"));
        // A template that repeats itself into a large message stops.
        let bomb =
            r#"{"1": {"times": "255", "of": {"1": {"times": "255", "of": {"1": "xxxxxxxx"}}}}}"#;
        assert!(why(bomb).contains("at most 4096 bytes"));
    }

    fn read(path: &str, kind: &str) -> Read {
        serde_json::from_str(&format!(r#"{{"param": "ts", "path": "{path}"{kind}}}"#)).unwrap()
    }

    #[test]
    fn a_link_s_ts_says_the_dates_and_guests_the_page_priced() {
        let link = |ts: &str| format!("/travel/hotels/entity/Cho?q=x&ts={ts}&ei=y");
        let one = link(
            "CAESBgoCCAMQARo6ChwSGAoKL20vMDc2eTI3cToKSXRhaW0gQmliaRoAEhoSFAoHCOoPEAwYChIHCOoPEAwYCxgBMgIIASoJCgU6A0JSTBoA",
        );
        let (checkin, checkout) = (
            read("3.2.2.1", r#", "date": true"#),
            read("3.2.2.2", r#", "date": true"#),
        );
        assert_eq!(checkin.read(&one).as_deref(), Some("2026-12-10"));
        assert_eq!(checkout.read(&one).as_deref(), Some("2026-12-11"));
        let adults = read("2.1", r#", "count": true"#);
        assert_eq!(adults.read(&one).as_deref(), Some("1"));
        let three = link(
            "CAESDgoCCAMKAggDCgIIAxABGjoKHBIYCgovbS8wNzZ5MjdxOgpJdGFpbSBCaWJpGgASGhIUCgcI6g8QDBgKEgcI6g8QDBgLGAEyAggBKgkKBToDQlJMGgA",
        );
        assert_eq!(adults.read(&three).as_deref(), Some("3"));
        // The default stay has no guests field: the page says nothing of them.
        let default = link(
            "CAEaOQobEhkKCy9nLzF0ZDIxY3JmOgpTw6NvIFBhdWxvEhoSFAoHCOoPEAwYDxIHCOoPEAwYEBgBMgIQACoHCgU6A0JSTA",
        );
        assert_eq!(adults.read(&default), None);
        // Nor does a guests field that holds no guest.
        assert_eq!(adults.read(&link("CAESAhAB")), None);
        assert_eq!(checkout.read(&default).as_deref(), Some("2026-12-16"));
        // The nights, a plain number; a text.
        assert_eq!(read("3.2.2.3", "").read(&default).as_deref(), Some("1"));
        assert_eq!(
            read("3.1.2.7", "").read(&default).as_deref(),
            Some("São Paulo")
        );
        // Not a link with the parameter, nor a message, nor that field, nor a date there.
        assert_eq!(checkin.read("/travel/search?q=x"), None);
        assert_eq!(checkin.read("/travel?ts=!!"), None);
        assert_eq!(checkin.read("/travel?ts=CAEaAA"), None);
        assert_eq!(read("3.2.2.3", r#", "date": true"#).read(&default), None);
        assert_eq!(read("3.1.2.7", r#", "date": true"#).read(&default), None);
        // Absolute links read as relative ones do.
        let absolute = format!("https://www.google.com{}", one);
        assert_eq!(checkin.read(&absolute).as_deref(), Some("2026-12-10"));
    }

    #[test]
    fn a_read_that_cannot_be_says_what_is_wrong() {
        let why = |json: &str| {
            serde_json::from_str::<Read>(json)
                .unwrap()
                .check()
                .unwrap_err()
                .to_string()
        };
        assert!(why(r#"{"param": "", "path": "1"}"#).contains("names a query parameter"));
        assert!(why(r#"{"param": "ts", "path": "a.b"}"#).contains("joined by dots"));
        assert!(
            why(r#"{"param": "ts", "path": "1", "date": true, "count": true}"#)
                .contains("not both")
        );
        assert!(read("3.2.2.1", r#", "date": true"#).check().is_ok());
    }
}
