use crate::fsx::atomic_write;
use anyhow::{Context, Result};
use serde::de::{Deserializer, MapAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::ser::Formatter;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

const STATE_FILE: &str = "state.json";

pub struct PythonJson {
    ascii: bool,
}

impl Formatter for PythonJson {
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        w: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        if !self.ascii {
            return w.write_all(fragment.as_bytes());
        }
        for c in fragment.chars() {
            if c.is_ascii() {
                w.write_all(&[c as u8])?;
            } else {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    write!(w, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

fn render(value: &impl Serialize, ascii: bool) -> String {
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, PythonJson { ascii });
    value
        .serialize(&mut serializer)
        .expect("serializing in-memory JSON cannot fail");
    String::from_utf8(out).expect("serde_json writes UTF-8")
}

pub fn python_json(value: &impl Serialize) -> String {
    render(value, false)
}

pub enum Field {
    Value(Value),
    Fields(Event),
}

impl<T: Into<Value>> From<T> for Field {
    fn from(value: T) -> Self {
        Field::Value(value.into())
    }
}

impl From<Event> for Field {
    fn from(event: Event) -> Self {
        Field::Fields(event)
    }
}

impl Serialize for Field {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Field::Value(v) => v.serialize(s),
            Field::Fields(e) => e.serialize(s),
        }
    }
}

#[derive(Default)]
pub struct Event(Vec<(String, Field)>);

impl Event {
    pub fn set(&mut self, key: &str, value: impl Into<Field>) {
        let value = value.into();
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    pub fn append(&mut self, key: &str, item: &str) {
        if let Some((_, Field::Value(Value::Array(items)))) =
            self.0.iter_mut().find(|(k, _)| k == key)
        {
            items.push(item.into());
        }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.iter().any(|(k, _)| k == key)
    }

    pub fn is(&self, key: &str, text: &str) -> bool {
        self.0
            .iter()
            .any(|(k, v)| k == key && matches!(v, Field::Value(Value::String(s)) if s == text))
    }

    pub fn line(&self) -> String {
        python_json(self)
    }
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

fn required<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub tag: String,
    pub had_binary: bool,
    #[serde(deserialize_with = "required")]
    pub service: Option<String>,
}

impl Pending {
    pub fn event(&self) -> Event {
        let mut e = Event::default();
        e.set("tag", self.tag.as_str());
        e.set("had_binary", self.had_binary);
        e.set("service", self.service.clone());
        e
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct State {
    #[serde(deserialize_with = "required")]
    pub installed: Option<String>,
    #[serde(deserialize_with = "required")]
    pub previous: Option<String>,
    pub failed: Vec<String>,
    #[serde(deserialize_with = "required")]
    pub pin: Option<String>,
    #[serde(deserialize_with = "required")]
    pub pending: Option<Pending>,
}

impl State {
    pub fn load(dir: &Path) -> Result<State> {
        let path = dir.join(STATE_FILE);
        let data = match fs::read(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::default()),
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "{}을 읽지 못했습니다. 파일 권한을 확인하십시오",
                        path.display()
                    )
                });
            }
        };
        serde_json::from_slice(&data).with_context(|| {
            format!(
                "{}의 형식이 틀렸습니다. installed, previous, failed, pin, pending 다섯 칸만 있어야 합니다. 백업에서 되돌리거나 고친 뒤 다시 실행하십시오",
                path.display()
            )
        })
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        atomic_write(&dir.join(STATE_FILE), render(self, true).as_bytes())
    }

    pub fn fill(&self, event: &mut Event) {
        event.set("installed", self.installed.clone());
        event.set("previous", self.previous.clone());
        event.set("failed", self.failed.clone());
        event.set("pin", self.pin.clone());
        match &self.pending {
            Some(p) => event.set("pending", p.event()),
            None => event.set("pending", Value::Null),
        }
    }

    pub fn block(&mut self, tag: &str) {
        self.failed.push(tag.to_owned());
    }
}

#[derive(Default)]
pub struct Journal(Vec<(String, Option<String>)>);

impl Journal {
    pub fn set(&mut self, key: &str, value: Option<String>) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    pub fn set_default(&mut self, key: &str, value: String) -> Option<String> {
        match self.0.iter().find(|(k, _)| k == key) {
            Some((_, existing)) => existing.clone(),
            None => {
                self.0.push((key.to_owned(), Some(value.clone())));
                Some(value)
            }
        }
    }

    pub fn render(&self) -> String {
        python_json(self)
    }
}

impl Serialize for Journal {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Journal {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Journal;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object of hold names")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Journal, A::Error> {
                let mut journal = Journal::default();
                while let Some((k, v)) = map.next_entry::<String, Option<String>>()? {
                    journal.set(&k, v);
                }
                Ok(journal)
            }
        }
        d.deserialize_map(Ordered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_in_python_layout() {
        let text = r#"{"installed": "main-20261126-2344-f0889f0", "previous": null, "failed": ["main-20261125-0900-abcdef0"], "pin": null, "pending": {"tag": "main-20261126-2344-f0889f0", "had_binary": true, "service": null}}"#;
        let state: State = serde_json::from_str(text).unwrap();
        assert_eq!(render(&state, true), text);
    }

    #[test]
    fn state_rejects_missing_and_unknown_fields() {
        assert!(
            serde_json::from_str::<State>(
                r#"{"installed": null, "previous": null, "failed": [], "pending": null}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<State>(r#"{"installed": null, "previous": null, "failed": [], "pin": null, "pending": null, "extra": 1}"#).is_err());
    }

    #[test]
    fn event_keeps_first_position_and_python_escaping() {
        let mut e = Event::default();
        e.set("result", "available");
        e.set("tag", "한글\u{1}");
        e.set("result", "error");
        assert_eq!(
            e.line(),
            "{\"result\": \"error\", \"tag\": \"한글\\u0001\"}"
        );
        assert_eq!(render(&"한", true), "\"\\ud55c\"");
    }
}
