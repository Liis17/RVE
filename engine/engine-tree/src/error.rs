use std::fmt;

/// Ошибка чтения, проверки или генерации дерева.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeError {
    /// TOML не разобран или не соответствует схеме.
    Format(String),
    UnsupportedVersion(i64),
    OutOfRange {
        field: String,
        value: f32,
        min: f32,
        max: f32,
    },
    Invalid {
        field: String,
        message: String,
    },
    /// Геометрия превысила бы предел; меш при этом не выделяется.
    TooComplex {
        what: &'static str,
        count: u64,
        limit: u64,
    },
    /// Параметры не дают ни коры, ни листьев.
    Empty,
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(message) => write!(f, "invalid tree file: {message}"),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported tree format version {version}, expected 1")
            }
            Self::OutOfRange {
                field,
                value,
                min,
                max,
            } => write!(
                f,
                "{field} must be a finite number between {min} and {max}, got {value}"
            ),
            Self::Invalid { field, message } => write!(f, "{field}: {message}"),
            Self::TooComplex { what, count, limit } => write!(
                f,
                "tree is too complex: {count} {what}, the limit is {limit}; \
                 reduce branch counts or foliage density, or increase leaf_size"
            ),
            Self::Empty => f.write_str("tree has neither bark nor foliage"),
        }
    }
}

impl std::error::Error for TreeError {}
