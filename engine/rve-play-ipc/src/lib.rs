//! Line protocol shared by the editor and an editor-launched player process.

use std::error::Error;
use std::fmt;

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROTOCOL_VERSION: u32 = 3;
pub const MAX_RECORD_BYTES: usize = 64 * 1024;

const PREFIX: &str = "\u{1e}@rve-play ";
const TRUNCATED_MARKER: &str = " [record truncated]";

pub const fn is_supported_protocol_version(version: u32) -> bool {
    version == PROTOCOL_VERSION
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerStatus {
    Loading,
    Running,
    Stopping,
}

impl PlayerStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Running => "running",
            Self::Stopping => "stopping",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "loading" => Self::Loading,
            "running" => Self::Running,
            "stopping" => Self::Stopping,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl PlayerLogLevel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "trace" => Self::Trace,
            "debug" => Self::Debug,
            "info" => Self::Info,
            "warn" => Self::Warn,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlayerMessage {
    Hello {
        protocol_version: u32,
        pid: u32,
        runtime_version: String,
    },
    Status(PlayerStatus),
    Log {
        level: PlayerLogLevel,
        target: String,
        text: String,
    },
    Exit {
        code: i32,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EditorMessage {
    Start {
        password: Option<String>,
        scene: Option<String>,
        /// Показать сплешскрины проекта перед сценой.
        splash: bool,
    },
    Stop,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodedPlayerMessage {
    Message(PlayerMessage),
    /// Строка без маркера протокола: обычный вывод игры или сторонних библиотек.
    Raw(String),
    /// Неизвестный тип записи. Получатель может его пропустить ради совместимости вперёд.
    Unknown {
        kind: String,
    },
    /// Известный тип с испорченным, неизвестным или обрезанным полем. Решение о последствиях
    /// принимает получатель: `hello` требует реакции, журнал достаточно показать предупреждением.
    Malformed {
        kind: String,
        error: ProtocolError,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    MissingField(&'static str),
    InvalidValue(&'static str),
    InvalidEscape,
    TooLong,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField(field) => write!(f, "missing {field} field"),
            Self::InvalidValue(field) => write!(f, "invalid {field} field"),
            Self::InvalidEscape => f.write_str("invalid escape sequence"),
            Self::TooLong => write!(f, "record longer than {MAX_RECORD_BYTES} bytes"),
        }
    }
}

impl Error for ProtocolError {}

pub fn encode_player_message(message: &PlayerMessage) -> String {
    let fields = match message {
        PlayerMessage::Hello {
            protocol_version,
            pid,
            runtime_version,
        } => vec![
            "hello".to_owned(),
            protocol_version.to_string(),
            pid.to_string(),
            escape(runtime_version),
        ],
        PlayerMessage::Status(status) => vec!["status".to_owned(), status.as_str().to_owned()],
        PlayerMessage::Log {
            level,
            target,
            text,
        } => vec![
            "log".to_owned(),
            level.as_str().to_owned(),
            escape(target),
            escape(text),
        ],
        PlayerMessage::Exit { code } => vec!["exit".to_owned(), code.to_string()],
    };
    format!("{PREFIX}{}\n", fields.join("\t"))
}

/// Decodes a complete stdout record, including the record separator when present.
/// Lines without the protocol marker are returned as raw player output.
pub fn decode_player_record(record: &str) -> DecodedPlayerMessage {
    let record = record.strip_suffix('\r').unwrap_or(record);
    let Some(payload) = record.strip_prefix(PREFIX) else {
        return DecodedPlayerMessage::Raw(record.to_owned());
    };
    let kind = payload.split('\t').next().unwrap_or_default();
    match decode_payload(payload) {
        Ok(Some(message)) => DecodedPlayerMessage::Message(message),
        Ok(None) => DecodedPlayerMessage::Unknown {
            kind: kind.to_owned(),
        },
        Err(error) => DecodedPlayerMessage::Malformed {
            kind: kind.to_owned(),
            error,
        },
    }
}

/// `Ok(None)` — тип записи неизвестен; ошибка — известный тип с плохим полем.
fn decode_payload(payload: &str) -> Result<Option<PlayerMessage>, ProtocolError> {
    let fields: Vec<_> = payload.split('\t').collect();
    let kind = fields.first().copied().unwrap_or_default();
    let get = |index: usize, name| {
        fields
            .get(index)
            .copied()
            .ok_or(ProtocolError::MissingField(name))
    };
    let message = match kind {
        "hello" => PlayerMessage::Hello {
            protocol_version: get(1, "protocol version")?
                .parse()
                .map_err(|_| ProtocolError::InvalidValue("protocol version"))?,
            pid: get(2, "process id")?
                .parse()
                .map_err(|_| ProtocolError::InvalidValue("process id"))?,
            runtime_version: unescape(get(3, "runtime version")?)?,
        },
        "status" => PlayerMessage::Status(
            PlayerStatus::parse(get(1, "status")?).ok_or(ProtocolError::InvalidValue("status"))?,
        ),
        "log" => PlayerMessage::Log {
            level: PlayerLogLevel::parse(get(1, "log level")?)
                .ok_or(ProtocolError::InvalidValue("log level"))?,
            target: unescape(get(2, "log target")?)?,
            text: unescape(get(3, "log text")?)?,
        },
        "exit" => PlayerMessage::Exit {
            code: get(1, "exit code")?
                .parse()
                .map_err(|_| ProtocolError::InvalidValue("exit code"))?,
        },
        _ => return Ok(None),
    };
    Ok(Some(message))
}

pub fn encode_editor_message(message: &EditorMessage) -> String {
    match message {
        EditorMessage::Start {
            password: None,
            scene: None,
            splash: false,
        } => "start\n".to_owned(),
        EditorMessage::Start {
            password: Some(password),
            scene: None,
            splash: false,
        } => format!("start\t{}\n", escape(password)),
        EditorMessage::Start {
            password,
            scene,
            splash,
        } => format!(
            "start\t{}\t{}{}\n",
            password.as_deref().map(escape).unwrap_or_default(),
            scene.as_deref().map(escape).unwrap_or_default(),
            if *splash { "\tsplash" } else { "" }
        ),
        EditorMessage::Stop => "stop\n".to_owned(),
    }
}

/// Unknown editor commands are ignored so newer editors can communicate with older players.
pub fn decode_editor_line(line: &str) -> Result<Option<EditorMessage>, ProtocolError> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut fields = line.split('\t');
    match fields.next().unwrap_or_default() {
        "start" => {
            let password_field = fields.next();
            let scene_field = fields.next();
            let password = match (password_field, scene_field) {
                (Some(""), Some(_)) => None,
                (Some(password), _) => Some(unescape(password)?),
                (None, _) => None,
            };
            let scene = scene_field
                .filter(|scene| !scene.is_empty())
                .map(unescape)
                .transpose()?;
            let splash = fields.next() == Some("splash");
            Ok(Some(EditorMessage::Start {
                password,
                scene,
                splash,
            }))
        }
        "stop" => Ok(Some(EditorMessage::Stop)),
        _ => Ok(None),
    }
}

/// Incrementally separates newline-delimited records and RS-prefixed protocol records.
/// This lets a protocol event follow raw stdout that did not end with a newline.
#[derive(Default)]
pub struct PlayerStreamDecoder {
    buffer: Vec<u8>,
    truncated: bool,
}

impl PlayerStreamDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<DecodedPlayerMessage> {
        let mut records = Vec::new();
        for byte in bytes {
            match *byte {
                b'\x1e' => {
                    self.emit(&mut records);
                    self.push_byte(*byte);
                }
                b'\n' => self.emit(&mut records),
                byte => self.push_byte(byte),
            }
        }
        records
    }

    pub fn finish(&mut self) -> Vec<DecodedPlayerMessage> {
        let mut records = Vec::new();
        self.emit(&mut records);
        records
    }

    fn push_byte(&mut self, byte: u8) {
        if self.buffer.len() < MAX_RECORD_BYTES {
            self.buffer.push(byte);
        } else {
            self.truncated = true;
        }
    }

    fn emit(&mut self, records: &mut Vec<DecodedPlayerMessage>) {
        if self.buffer.is_empty() && !self.truncated {
            return;
        }
        let bytes = std::mem::take(&mut self.buffer);
        let truncated = std::mem::take(&mut self.truncated);
        let record = if truncated {
            decode_truncated(&bytes)
        } else {
            decode_player_record(&String::from_utf8_lossy(&bytes))
        };
        records.push(record);
    }
}

/// Запись длиннее лимита: журнал сохраняет уровень и target, текст получает пометку. Остальные
/// обрезанные записи не имеют смысла по частям и отмечаются как испорченные.
fn decode_truncated(bytes: &[u8]) -> DecodedPlayerMessage {
    let text = String::from_utf8_lossy(bytes);
    let Some(payload) = text.strip_prefix(PREFIX) else {
        return DecodedPlayerMessage::Raw(format!("{text}{TRUNCATED_MARKER}"));
    };
    let kind = payload.split('\t').next().unwrap_or_default().to_owned();
    match truncated_log(payload) {
        Some(message) => DecodedPlayerMessage::Message(message),
        None => DecodedPlayerMessage::Malformed {
            kind,
            error: ProtocolError::TooLong,
        },
    }
}

fn truncated_log(payload: &str) -> Option<PlayerMessage> {
    let mut fields = payload.splitn(4, '\t');
    if fields.next()? != "log" {
        return None;
    }
    let level = PlayerLogLevel::parse(fields.next()?)?;
    let target = unescape(fields.next()?).ok()?;
    let text = unescape_truncated(fields.next()?);
    Some(PlayerMessage::Log {
        level,
        target,
        text: format!("{text}{TRUNCATED_MARKER}"),
    })
}

/// Экранирование текста: `\t`, `\n`, `\r`, `\\` и `\x1e` (RS, разделитель записей). Значение
/// никогда не содержит сырого RS, поэтому разбор потока по RS не ломается внутри поля.
fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\t' => escaped.push_str("\\t"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\u{1e}' => escaped.push_str("\\x1e"),
            character => escaped.push(character),
        }
    }
    escaped
}

fn unescape(value: &str) -> Result<String, ProtocolError> {
    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match characters.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some('x') if characters.as_str().starts_with("1e") => {
                characters.next();
                characters.next();
                output.push('\u{1e}');
            }
            _ => return Err(ProtocolError::InvalidEscape),
        }
    }
    Ok(output)
}

/// Разбор обрезанного текста: незавершённый хвост экранирования отбрасывается, остальное
/// остаётся как есть, чтобы не терять видимую часть сообщения.
fn unescape_truncated(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match characters.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some('x') if characters.as_str().starts_with("1e") => {
                characters.next();
                characters.next();
                output.push('\u{1e}');
            }
            // Обрезка пришлась внутри `\x1e`: это хвост записи, дальше текста нет.
            Some('x') if "1e".starts_with(characters.as_str()) => break,
            Some(other) => {
                output.push('\\');
                output.push(other);
            }
            None => {}
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(message: PlayerMessage) {
        let encoded = encode_player_message(&message);
        let decoded = decode_player_record(encoded.trim_end());
        assert_eq!(decoded, DecodedPlayerMessage::Message(message));
    }

    #[test]
    fn player_messages_round_trip() {
        round_trip(PlayerMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            pid: 42,
            runtime_version: "0.40.0".into(),
        });
        for status in [
            PlayerStatus::Loading,
            PlayerStatus::Running,
            PlayerStatus::Stopping,
        ] {
            round_trip(PlayerMessage::Status(status));
        }
        round_trip(PlayerMessage::Log {
            level: PlayerLogLevel::Warn,
            target: "engine::scene".into(),
            text: "a warning".into(),
        });
        round_trip(PlayerMessage::Exit { code: 3 });
    }

    #[test]
    fn player_messages_escape_controls_and_multiline_text() {
        let message = PlayerMessage::Log {
            level: PlayerLogLevel::Info,
            target: "a\\b\tc\nd\re\u{1e}f".into(),
            text: "first line\nsecond\tthird\\fourth\rfifth\u{1e}sixth".into(),
        };
        let encoded = encode_player_message(&message);
        // Единственный сырой RS — маркер записи в начале; внутри полей его быть не должно.
        assert_eq!(encoded.matches('\u{1e}').count(), 1);
        round_trip(message);
    }

    #[test]
    fn raw_unknown_and_malformed_records_are_distinguished() {
        assert_eq!(
            decode_player_record("ordinary output"),
            DecodedPlayerMessage::Raw("ordinary output".into())
        );
        assert_eq!(
            decode_player_record("\u{1e}@rve-play future\tfield"),
            DecodedPlayerMessage::Unknown {
                kind: "future".into()
            }
        );
        assert_eq!(
            decode_player_record("\u{1e}@rve-play hello\t1"),
            DecodedPlayerMessage::Malformed {
                kind: "hello".into(),
                error: ProtocolError::MissingField("process id"),
            }
        );
        assert_eq!(
            decode_player_record("\u{1e}@rve-play log\tinfo\ttarget\tbad\\q"),
            DecodedPlayerMessage::Malformed {
                kind: "log".into(),
                error: ProtocolError::InvalidEscape,
            }
        );
    }

    #[test]
    fn unknown_values_of_known_records_are_malformed_not_fatal_types() {
        assert_eq!(
            decode_player_record("\u{1e}@rve-play status\tpaused"),
            DecodedPlayerMessage::Malformed {
                kind: "status".into(),
                error: ProtocolError::InvalidValue("status"),
            }
        );
        assert_eq!(
            decode_player_record("\u{1e}@rve-play log\tverbose\ttarget\ttext"),
            DecodedPlayerMessage::Malformed {
                kind: "log".into(),
                error: ProtocolError::InvalidValue("log level"),
            }
        );
    }

    #[test]
    fn hello_version_is_available_for_compatibility_checks() {
        let decoded = decode_player_record("\u{1e}@rve-play hello\t4\t42\t0.40.0");
        assert_eq!(
            decoded,
            DecodedPlayerMessage::Message(PlayerMessage::Hello {
                protocol_version: PROTOCOL_VERSION + 1,
                pid: 42,
                runtime_version: "0.40.0".into(),
            })
        );
        assert!(!is_supported_protocol_version(PROTOCOL_VERSION + 1));
        assert!(is_supported_protocol_version(PROTOCOL_VERSION));
    }

    #[test]
    fn stream_decoder_splits_raw_output_before_rs_protocol_record() {
        let mut decoder = PlayerStreamDecoder::default();
        let mut messages = decoder.push(b"raw output without newline");
        messages.extend(
            decoder.push(
                encode_player_message(&PlayerMessage::Status(PlayerStatus::Loading)).as_bytes(),
            ),
        );
        assert_eq!(
            messages,
            vec![
                DecodedPlayerMessage::Raw("raw output without newline".into()),
                DecodedPlayerMessage::Message(PlayerMessage::Status(PlayerStatus::Loading)),
            ]
        );
    }

    #[test]
    fn stream_decoder_caps_record_size_and_marks_truncation() {
        let mut decoder = PlayerStreamDecoder::default();
        let records = decoder.push(&vec![b'x'; MAX_RECORD_BYTES + 20]);
        assert!(records.is_empty());
        let mut records = decoder.finish();
        assert_eq!(records.len(), 1);
        let Some(DecodedPlayerMessage::Raw(raw)) = records.pop() else {
            panic!("truncated record should be raw output");
        };
        assert_eq!(raw.len(), MAX_RECORD_BYTES + TRUNCATED_MARKER.len());
        assert!(raw.ends_with(TRUNCATED_MARKER));
    }

    #[test]
    fn truncated_log_keeps_level_and_target_and_marks_only_the_text() {
        let message = PlayerMessage::Log {
            level: PlayerLogLevel::Error,
            target: "engine::scripts".into(),
            text: "a".repeat(MAX_RECORD_BYTES + 100),
        };
        let mut decoder = PlayerStreamDecoder::default();
        let mut records = decoder.push(encode_player_message(&message).as_bytes());
        records.extend(decoder.finish());
        assert_eq!(records.len(), 1);
        let Some(DecodedPlayerMessage::Message(PlayerMessage::Log {
            level,
            target,
            text,
        })) = records.pop()
        else {
            panic!("truncated log should keep its level and target");
        };
        assert_eq!(level, PlayerLogLevel::Error);
        assert_eq!(target, "engine::scripts");
        assert!(text.starts_with('a'));
        assert!(text.ends_with(TRUNCATED_MARKER));
        assert!(text.len() <= MAX_RECORD_BYTES + TRUNCATED_MARKER.len());
    }

    #[test]
    fn truncated_log_drops_an_unfinished_escape_at_the_cut() {
        assert_eq!(
            truncated_log("log\tinfo\ttarget\tabc\\"),
            Some(PlayerMessage::Log {
                level: PlayerLogLevel::Info,
                target: "target".into(),
                text: format!("abc{TRUNCATED_MARKER}"),
            })
        );
        assert_eq!(
            truncated_log("log\tinfo\ttarget\tabc\\x1"),
            Some(PlayerMessage::Log {
                level: PlayerLogLevel::Info,
                target: "target".into(),
                text: format!("abc{TRUNCATED_MARKER}"),
            })
        );
        assert!(truncated_log("log\tinf").is_none());
        assert!(truncated_log("status\trunning").is_none());
    }

    #[test]
    fn truncated_protocol_records_other_than_log_are_malformed() {
        let mut decoder = PlayerStreamDecoder::default();
        let mut bytes = b"\x1e@rve-play status\t".to_vec();
        bytes.extend(std::iter::repeat_n(b'x', MAX_RECORD_BYTES));
        let mut records = decoder.push(&bytes);
        records.extend(decoder.finish());
        assert_eq!(
            records,
            vec![DecodedPlayerMessage::Malformed {
                kind: "status".into(),
                error: ProtocolError::TooLong,
            }]
        );
    }

    #[test]
    fn editor_messages_round_trip_and_ignore_unknown_commands() {
        for message in [
            EditorMessage::Start {
                password: None,
                scene: None,
                splash: false,
            },
            EditorMessage::Start {
                password: Some("pa\\ss\tword\nnext".into()),
                scene: None,
                splash: false,
            },
            EditorMessage::Start {
                password: None,
                scene: Some("scenes/current scene.rvescene".into()),
                splash: false,
            },
            EditorMessage::Start {
                password: Some("secret".into()),
                scene: Some("scenes/current.rvescene".into()),
                splash: false,
            },
            EditorMessage::Start {
                password: None,
                scene: Some("scenes/start.rvescene".into()),
                splash: true,
            },
            EditorMessage::Start {
                password: None,
                scene: None,
                splash: true,
            },
            EditorMessage::Stop,
        ] {
            let encoded = encode_editor_message(&message);
            assert_eq!(
                decode_editor_line(encoded.trim_end()).unwrap(),
                Some(message)
            );
        }
        assert_eq!(decode_editor_line("future\tcommand").unwrap(), None);
        assert_eq!(decode_editor_line("junk").unwrap(), None);
    }
}
