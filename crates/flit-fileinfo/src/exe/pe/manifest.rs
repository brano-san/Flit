use crate::{Field, Found, Section};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

const MAX_EVENTS: usize = 100_000;

#[derive(Default)]
struct Manifest {
    level: Option<String>,
    ui_access: Option<String>,
    dpi_aware: Option<String>,
    dpi_awareness: Option<String>,
    long_paths: Option<String>,
    systems: Vec<&'static str>,
}

pub(super) fn read(bytes: &[u8], found: &mut Found) {
    let text = decode(bytes);
    let m = parse(&text);
    if let Some(level) = m.level {
        found.field(Section::Manifest, Field::ExecutionLevel, level);
    }
    if let Some(ui) = m.ui_access {
        found.field(Section::Manifest, Field::UiAccess, yes_no(&ui));
    }
    if let Some(dpi) = m.dpi_awareness.or(m.dpi_aware) {
        found.field(Section::Manifest, Field::DpiAware, dpi.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "));
    }
    if let Some(long) = m.long_paths {
        found.field(Section::Manifest, Field::LongPaths, yes_no(&long));
    }
    if !m.systems.is_empty() {
        found.field(Section::Manifest, Field::SupportedOs, m.systems.join(", "));
    }
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |be: bool, body: &[u8]| {
        let units: Vec<u16> = body.as_chunks::<2>().0.iter().map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xff, 0xfe, rest @ ..] => utf16(false, rest),
        [0xfe, 0xff, rest @ ..] => utf16(true, rest),
        [b'<', 0, ..] => utf16(false, bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn yes_no(value: &str) -> &'static str {
    if value.trim().eq_ignore_ascii_case("true") {
        crate::YES
    } else {
        crate::NO
    }
}

fn parse(text: &str) -> Manifest {
    let mut m = Manifest::default();
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut current: Option<Vec<u8>> = None;
    for _ in 0..MAX_EVENTS {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                element(&e, &mut m);
                current = Some(e.local_name().as_ref().to_ascii_lowercase());
            }
            Ok(Event::Empty(e)) => {
                element(&e, &mut m);
                current = None;
            }
            Ok(Event::Text(t)) => {
                let Ok(value) = t.decode() else { continue };
                let value = value.trim().to_owned();
                if value.is_empty() {
                    continue;
                }
                match current.as_deref() {
                    Some(b"dpiaware") => m.dpi_aware = Some(value),
                    Some(b"dpiawareness") => m.dpi_awareness = Some(value),
                    Some(b"longpathaware") => m.long_paths = Some(value),
                    _ => {}
                }
            }
            Ok(Event::End(_)) => current = None,
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    m
}

fn element(e: &BytesStart<'_>, m: &mut Manifest) {
    let name = e.local_name().as_ref().to_ascii_lowercase();
    let attr = |key: &[u8]| e.attributes().flatten().find(|a| a.key.local_name().as_ref().eq_ignore_ascii_case(key)).and_then(|a| a.normalized_value(XmlVersion::default()).ok().map(|v| v.trim().to_owned())).filter(|v| !v.is_empty());
    match name.as_slice() {
        b"requestedexecutionlevel" => {
            m.level = attr(b"level").or(m.level.take());
            m.ui_access = attr(b"uiAccess").or(m.ui_access.take());
        }
        b"supportedos" => {
            if let Some(system) = attr(b"Id").and_then(|id| windows(&id)) {
                if !m.systems.contains(&system) {
                    m.systems.push(system);
                }
            }
        }
        _ => {}
    }
}

fn windows(id: &str) -> Option<&'static str> {
    let id = id.trim_matches(|c| c == '{' || c == '}').to_ascii_lowercase();
    Some(match id.as_str() {
        "e2011457-1546-43c5-a5fe-008deee3d3f0" => "Windows Vista",
        "35138b9a-5d96-4fbd-8e2d-a2440225f93a" => "Windows 7",
        "4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38" => "Windows 8",
        "1f676c76-80e1-4239-95bb-83d0f6d0da78" => "Windows 8.1",
        "8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a" => "Windows 10+",
        _ => return None,
    })
}
