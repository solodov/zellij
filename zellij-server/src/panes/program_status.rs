use base64::alphabet::STANDARD;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::{DecodePaddingMode, Engine as _};
use std::collections::HashMap;
use std::time::Instant;

const MAX_SEQUENCE_BYTES: usize = 4096;
const MAX_RECORDS: usize = 256;
const STATUS_PREFIX: &[u8] = b"\x1b]7501;";
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Pane-local activity, observed before display output can be buffered in scrollback.
#[derive(Default)]
pub(crate) struct ProgramStatus {
    ingress: Ingress,
    records: HashMap<String, Record>,
    revision: u64,
    application_owned: bool,
    application_since: Option<Instant>,
    shell_since: Option<Instant>,
    shell_suppressed: bool,
}

impl ProgramStatus {
    /// Observe activity at ingress and pass valid reports through for the grid's attention handling.
    pub fn preprocess(&mut self, bytes: &[u8], now: Instant) -> Vec<u8> {
        let mut output = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            self.advance(byte, now, &mut output);
        }
        output
    }

    /// Return the same effective clock for title rendering and animation scheduling.
    pub fn busy_since(&self) -> Option<Instant> {
        if self.application_owned {
            self.application_since
        } else {
            self.shell_since
        }
    }

    /// Expire active records without discarding retained outcomes when the attached process exits.
    pub fn process_exited(&mut self) {
        self.end_context();
        self.ingress = Ingress::default();
    }

    fn advance(&mut self, byte: u8, now: Instant, output: &mut Vec<u8>) {
        match self.ingress.state {
            ParseState::Ground => {
                if byte == 0x1b {
                    self.ingress.state = ParseState::Escape;
                } else {
                    output.push(byte);
                }
            },
            ParseState::Escape => match byte {
                b']' => {
                    self.ingress.state = ParseState::Osc;
                    self.ingress.buffer.extend_from_slice(b"\x1b]");
                },
                0x1b => output.push(0x1b),
                _ => {
                    output.extend_from_slice(&[0x1b, byte]);
                    self.ingress.state = match byte {
                        b'[' => ParseState::Csi,
                        b'P' | b'_' | b'^' | b'X' => ParseState::String,
                        0x20..=0x2f => ParseState::EscapeIntermediate,
                        _ => ParseState::Ground,
                    };
                    if byte == b'c' {
                        self.records.clear();
                        self.end_context();
                    }
                },
            },
            ParseState::Csi | ParseState::EscapeIntermediate => {
                if byte == 0x1b {
                    self.ingress.state = ParseState::Escape;
                } else {
                    output.push(byte);
                    if (0x40..=0x7e).contains(&byte) || matches!(byte, 0x18 | 0x1a) {
                        self.ingress.state = ParseState::Ground;
                    }
                }
            },
            ParseState::String => {
                output.push(byte);
                if byte == 0x1b {
                    self.ingress.state = ParseState::StringEscape;
                } else if matches!(byte, 0x18 | 0x1a) {
                    self.ingress.state = ParseState::Ground;
                }
            },
            ParseState::StringEscape => {
                output.push(byte);
                self.ingress.state = match byte {
                    b'\\' | 0x18 | 0x1a => ParseState::Ground,
                    0x1b => ParseState::StringEscape,
                    _ => ParseState::String,
                };
            },
            ParseState::Osc => match byte {
                0x1b => self.ingress.state = ParseState::OscEscape,
                0x07 => {
                    self.ingress.push(byte, output);
                    self.finish_osc(1, now, output);
                },
                0x18 | 0x1a => {
                    self.ingress.abort(output);
                    output.push(byte);
                },
                _ => self.ingress.push(byte, output),
            },
            ParseState::OscEscape => {
                if byte == b'\\' {
                    self.ingress.push(0x1b, output);
                    self.ingress.push(byte, output);
                    self.finish_osc(2, now, output);
                } else {
                    self.ingress.abort(output);
                    self.ingress.state = ParseState::Escape;
                    self.advance(byte, now, output);
                }
            },
        }
    }

    fn finish_osc(&mut self, terminator_len: usize, now: Instant, output: &mut Vec<u8>) {
        let sequence = std::mem::take(&mut self.ingress.buffer);
        let discarded = self.ingress.discarded;
        self.ingress = Ingress::default();
        if discarded || sequence.is_empty() {
            return;
        }
        let body = &sequence[2..sequence.len() - terminator_len];
        if let Some(report) = body.strip_prefix(b"7501;") {
            if report == b"?" {
                // Grid answers queries at their original position, before a following DA reply.
                output.extend_from_slice(&sequence);
            } else if let Some((id, record)) = parse_report(report) {
                self.apply(id, record, now);
                output.extend_from_slice(&sequence);
            }
        } else {
            if let Some(marker) = body.strip_prefix(b"133;").and_then(|b| b.split(|b| *b == b';').next()) {
                self.shell_marker(marker, now);
            }
            output.extend_from_slice(&sequence);
        }
    }

    fn apply(&mut self, id: String, mut record: Record, now: Instant) {
        self.application_owned = true;
        self.shell_since = None;
        self.shell_suppressed = true;
        if record.state == Activity::Clear {
            if id.is_empty() {
                self.records.clear();
                self.application_owned = false;
            } else {
                let descendants = format!("{id}/");
                self.records.retain(|key, _| key != &id && !key.starts_with(&descendants));
            }
        } else {
            if !self.records.contains_key(&id) && self.records.len() == MAX_RECORDS {
                let oldest = self.records.iter().min_by_key(|(_, record)| record.revision)
                    .map(|(id, _)| id.clone()).unwrap();
                self.records.remove(&oldest);
            }
            self.revision += 1;
            record.revision = self.revision;
            self.records.insert(id, record);
        }
        if self.records.values().any(|r| r.state == Activity::Working) {
            self.application_since.get_or_insert(now);
        } else {
            self.application_since = None;
        }
    }

    fn shell_marker(&mut self, marker: &[u8], now: Instant) {
        match marker {
            b"A" | b"P" => self.end_context(),
            b"B" | b"I" | b"D" => {
                self.shell_since = None;
                self.shell_suppressed = false;
            },
            b"C" if !self.application_owned && !self.shell_suppressed => {
                self.shell_since.get_or_insert(now);
            },
            _ => {},
        }
    }

    fn end_context(&mut self) {
        self.records.retain(|_, record| matches!(record.state, Activity::Done | Activity::Error));
        self.application_owned = false;
        self.application_since = None;
        self.shell_since = None;
        self.shell_suppressed = false;
    }

    /// Resolve inheritance on read, so replacing a parent also changes its descendants' app.
    #[allow(dead_code)]
    fn app(&self, mut id: &str) -> Option<&str> {
        loop {
            if let Some(app) = self.records.get(id).and_then(|record| record.app.as_deref()) {
                return Some(app);
            }
            if id.is_empty() {
                return None;
            }
            id = id.rsplit_once('/').map(|(parent, _)| parent).unwrap_or("");
        }
    }
}

#[derive(Default)]
struct Ingress {
    state: ParseState,
    buffer: Vec<u8>,
    discarded: bool,
    streaming: bool,
}

impl Ingress {
    fn push(&mut self, byte: u8, output: &mut Vec<u8>) {
        if self.discarded {
            return;
        }
        if self.streaming {
            output.push(byte);
        } else if self.buffer.len() == MAX_SEQUENCE_BYTES {
            if self.buffer.starts_with(STATUS_PREFIX) {
                self.discarded = true;
                self.buffer.clear();
            } else {
                // Other OSCs retain their existing handling, including large clipboard transfers.
                output.append(&mut self.buffer);
                output.push(byte);
                self.streaming = true;
            }
        } else {
            self.buffer.push(byte);
        }
    }

    fn abort(&mut self, output: &mut Vec<u8>) {
        if !self.buffer.starts_with(STATUS_PREFIX) && !self.discarded {
            output.append(&mut self.buffer);
        }
        *self = Self::default();
    }
}

#[derive(Clone, Copy, Default)]
enum ParseState {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    Osc,
    OscEscape,
    String,
    StringEscape,
}

#[derive(Debug, PartialEq, Eq)]
enum Activity {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

// Keep validated metadata even though the title currently displays only activity.
#[allow(dead_code)]
#[derive(Debug)]
struct Record {
    state: Activity,
    app: Option<String>,
    kind: Option<String>,
    progress: Option<u8>,
    title: Option<String>,
    message: Option<String>,
    revision: u64,
}

/// Validate every pair before replacing a record, including fields superseded by duplicate keys.
fn parse_report(body: &[u8]) -> Option<(String, Record)> {
    let mut fields = HashMap::new();
    for pair in body.split(|b| *b == b':') {
        let Some(equals) = pair.iter().position(|b| *b == b'=') else { continue };
        let key = pair[..equals].trim_ascii();
        let value = pair[equals + 1..].trim_ascii();
        if key.len() > 16 {
            return None;
        }
        let limit = match key {
            b"msg" => 2732,
            b"title" => 256,
            b"app" => 32,
            b"id" => 128,
            _ => MAX_SEQUENCE_BYTES,
        };
        if value.len() > limit {
            return None;
        }
        let valid_value = value.iter().all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(b));
        if key.is_empty() || !key.iter().all(u8::is_ascii_lowercase) || !valid_value {
            // A malformed named id must never turn a report into an implicit root update.
            if key == b"id" { return None; }
            continue;
        }
        let value = if matches!(key, b"msg" | b"title") {
            decode_text(value, if key == b"msg" { 2048 } else { 192 })?
        } else {
            String::from_utf8(value.to_vec()).ok()?
        };
        fields.insert(key, value);
    }
    let state = match fields.get(&b"state"[..])?.as_str() {
        "idle" => Activity::Idle,
        "working" => Activity::Working,
        "done" => Activity::Done,
        "blocked" => Activity::Blocked,
        "error" => Activity::Error,
        "clear" => Activity::Clear,
        _ => return None,
    };
    let id = match fields.remove(&b"id"[..]) {
        Some(id) if id.split('/').count() <= 8 && id.split('/').all(valid_segment) => id,
        Some(_) => return None,
        None => String::new(),
    };
    let app = fields.remove(&b"app"[..]).filter(|app| valid_segment(app));
    let kind = fields.remove(&b"kind"[..]).filter(|kind| state == Activity::Blocked && matches!(kind.as_str(), "permission" | "question" | "auth"));
    let progress = fields.remove(&b"progress"[..]).and_then(|progress| {
        if matches!(state, Activity::Working | Activity::Blocked) && !progress.is_empty() && progress.bytes().all(|b| b.is_ascii_digit()) {
            progress.parse::<u8>().ok().filter(|p| *p <= 100)
        } else { None }
    });
    Some((id, Record {
        state, app, kind, progress,
        title: fields.remove(&b"title"[..]),
        message: fields.remove(&b"msg"[..]),
        revision: 0,
    }))
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty() && segment.len() <= 32
        && segment.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
}

fn decode_text(encoded: &[u8], limit: usize) -> Option<String> {
    let decoded = BASE64.decode(encoded).ok()?;
    if decoded.len() > limit { return None; }
    let text = String::from_utf8(decoded).ok()?;
    if text.chars().any(|c| c.is_control()) { return None; }
    Some(text)
}

#[cfg(test)]
#[path = "unit/program_status_tests.rs"]
mod tests;
