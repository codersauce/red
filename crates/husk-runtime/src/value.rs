//! Runtime values, their JSON projections, and scalar-indexed collection operations.
use super::{Callback, FunctionHandle, ResourceHandle};
use husk_ast::Span;
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
enum JsonMode {
    Tagged,
    Host,
}

/// A dynamically typed value crossing the Husk/host boundary.
#[derive(Debug, Clone)]
pub enum Value {
    /// Husk's no-value result.
    Unit,
    /// Explicit JSON-like null.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Signed integer value.
    Int(i64),
    /// Floating-point value.
    Float(f64),
    /// Owned UTF-8 string.
    String(String),
    /// Shared array whose cloning does not recursively clone its elements.
    Array(Arc<Vec<Value>>),
    Tuple(Arc<Vec<Value>>),
    Range {
        start: i64,
        end: i64,
        inclusive: bool,
    },
    /// Shared string-keyed object whose cloning does not recursively clone its fields.
    Object(Arc<BTreeMap<String, Value>>),
    Struct {
        type_name: String,
        fields: Arc<BTreeMap<String, Value>>,
    },
    Variant {
        type_name: String,
        case: String,
        fields: Arc<Vec<Value>>,
    },
    /// Opaque handle to a resource owned by one extension instance.
    Resource {
        type_name: String,
        handle: ResourceHandle,
    },
    /// Opaque JSON from legacy host paths. New runtime values use `Array` and
    /// `Object` so cloning plugin state does not recursively clone JSON.
    Json(serde_json::Value),
    /// Reference to a loaded plugin function.
    Callback(Callback),
    /// A closure owned by this runtime instance.
    Closure(FunctionHandle),
    /// Deferred missing-field value that preserves diagnostic context.
    Missing(MissingValue),
}

/// A missing JSON field that remains null-like until code tries to use it as a
/// value. Keeping its origin makes chained field failures point at the first
/// wrong field instead of a later access on `null`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingValue {
    pub(super) field: String,
    pub(super) span: Span,
    pub(super) available_fields: Vec<String>,
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unit, Self::Unit)
            | (Self::Null, Self::Null)
            | (Self::Unit, Self::Null)
            | (Self::Null, Self::Unit) => true,
            (Self::Missing(_), Self::Null)
            | (Self::Null, Self::Missing(_))
            | (Self::Missing(_), Self::Unit)
            | (Self::Unit, Self::Missing(_))
            | (Self::Missing(_), Self::Missing(_)) => true,
            (Self::Bool(left), Self::Bool(right)) => left == right,
            (Self::Int(left), Self::Int(right)) => left == right,
            (Self::Float(left), Self::Float(right)) => left == right,
            (Self::String(left), Self::String(right)) => left == right,
            (Self::Array(left), Self::Array(right)) => left == right,
            (Self::Tuple(left), Self::Tuple(right)) => left == right,
            (
                Self::Range {
                    start: left_start,
                    end: left_end,
                    inclusive: left_inclusive,
                },
                Self::Range {
                    start: right_start,
                    end: right_end,
                    inclusive: right_inclusive,
                },
            ) => {
                left_start == right_start
                    && left_end == right_end
                    && left_inclusive == right_inclusive
            }
            (Self::Object(left), Self::Object(right)) => left == right,
            (
                Self::Struct {
                    type_name: left_name,
                    fields: left_fields,
                },
                Self::Struct {
                    type_name: right_name,
                    fields: right_fields,
                },
            ) => left_name == right_name && left_fields == right_fields,
            (
                Self::Variant {
                    type_name: left_type,
                    case: left_case,
                    fields: left_fields,
                },
                Self::Variant {
                    type_name: right_type,
                    case: right_case,
                    fields: right_fields,
                },
            ) => left_type == right_type && left_case == right_case && left_fields == right_fields,
            (
                Self::Resource {
                    type_name: left_type,
                    handle: left_handle,
                },
                Self::Resource {
                    type_name: right_type,
                    handle: right_handle,
                },
            ) => left_type == right_type && left_handle == right_handle,
            (Self::Json(left), Self::Json(right)) => left == right,
            (Self::Callback(left), Self::Callback(right)) => left == right,
            (Self::Closure(left), Self::Closure(right)) => left == right,
            (
                Self::Array(_)
                | Self::Tuple(_)
                | Self::Range { .. }
                | Self::Object(_)
                | Self::Struct { .. }
                | Self::Variant { .. },
                Self::Json(_),
            )
            | (
                Self::Json(_),
                Self::Array(_)
                | Self::Tuple(_)
                | Self::Range { .. }
                | Self::Object(_)
                | Self::Struct { .. }
                | Self::Variant { .. },
            ) => self.to_json() == other.to_json(),
            _ => false,
        }
    }
}

impl Value {
    /// Returns the borrowed string when this value is [`Value::String`].
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// Returns the boolean when this value is [`Value::Bool`].
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub(super) fn kind_name(&self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Null | Self::Missing(_) => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Tuple(_) => "tuple",
            Self::Range { .. } => "range",
            Self::Object(_) => "object",
            Self::Struct { .. } => "struct",
            Self::Variant { .. } => "enum variant",
            Self::Resource { .. } => "resource",
            Self::Json(serde_json::Value::Array(_)) => "array",
            Self::Json(serde_json::Value::Object(_)) => "object",
            Self::Json(_) => "JSON value",
            Self::Callback(_) | Self::Closure(_) => "function",
        }
    }

    /// Converts JSON into Husk's shared runtime representation.
    #[must_use]
    pub fn from_json(value: serde_json::Value) -> Value {
        Self::decode_json(value, true)
    }

    // Member reads historically allocate their own records. Keep them from
    // evicting host records that share storage under the VM's heap budget.
    pub(super) fn from_json_member(value: serde_json::Value) -> Value {
        Self::decode_json(value, false)
    }

    fn decode_json(value: serde_json::Value, cache_records: bool) -> Value {
        let decode = |v| Self::decode_json(v, cache_records);
        match value {
            serde_json::Value::Null => Value::Null,
            serde_json::Value::Bool(value) => Value::Bool(value),
            serde_json::Value::Number(value) => {
                if let Some(integer) = value.as_i64() {
                    Value::Int(integer)
                } else if let Some(float) = value.as_f64() {
                    Value::Float(float)
                } else {
                    Value::Json(serde_json::Value::Number(value))
                }
            }
            serde_json::Value::String(value) => Value::String(value),
            serde_json::Value::Array(values) => {
                Value::Array(Arc::new(values.into_iter().map(decode).collect()))
            }
            serde_json::Value::Object(values) => {
                let fingerprint = if cache_records {
                    scalar_json_object_fingerprint(&values)
                } else {
                    None
                };
                if let Some(cached) =
                    fingerprint.and_then(|key| cached_scalar_json_object(&values, key))
                {
                    return Value::Object(cached);
                }
                let mut object = BTreeMap::new();
                for (key, value) in values {
                    object.insert(key, decode(value));
                }
                let object = Arc::new(object);
                if let Some(fingerprint) = fingerprint {
                    SCALAR_JSON_OBJECT_CACHE.with(|cache| {
                        cache.borrow_mut()
                            [(fingerprint as usize) & (SCALAR_JSON_OBJECT_CACHE_SLOTS - 1)] =
                            Some((fingerprint, Arc::clone(&object)));
                    });
                }
                Value::Object(object)
            }
        }
    }

    /// Constructs a nominal Husk Option.
    pub fn option(value: Option<Self>) -> Self {
        let case = if value.is_some() { "Some" } else { "None" };
        super::enum_variant_value("Option", case, value.into_iter().collect())
    }

    /// Payload to expose for a nominal Option at a data-only host boundary.
    /// None and malformed options project to null. Other values have no override.
    pub fn host_option_payload(&self) -> Option<&Self> {
        if let Self::Variant {
            type_name,
            case,
            fields,
        } = self
            && type_name == "Option"
        {
            Some(match (case.as_str(), fields.as_slice()) {
                ("Some", [value]) => value,
                _ => &Value::Null,
            })
        } else {
            None
        }
    }

    /// Converts a value into tagged JSON, preserving enum identity.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        self.encode_json(JsonMode::Tagged)
    }

    /// Converts a value for data-only host calls. Unwraps options recursively
    /// and represents callable and resource handles as null.
    #[must_use]
    pub fn to_host_json(&self) -> serde_json::Value {
        self.encode_json(JsonMode::Host)
    }

    fn encode_json(&self, mode: JsonMode) -> serde_json::Value {
        let encode = |item: &Self| item.encode_json(mode);
        if mode == JsonMode::Host
            && let Some(payload) = self.host_option_payload()
        {
            return encode(payload);
        }
        match self {
            Value::Unit | Value::Null | Value::Missing(_) => serde_json::Value::Null,
            Value::Bool(value) => serde_json::Value::Bool(*value),
            Value::Int(value) => serde_json::Value::Number((*value).into()),
            Value::Float(value) => serde_json::Number::from_f64(*value)
                .map_or(serde_json::Value::Null, serde_json::Value::Number),
            Value::String(value) => serde_json::Value::String(value.clone()),
            Value::Array(values) | Value::Tuple(values) => {
                serde_json::Value::Array(values.iter().map(encode).collect())
            }
            Value::Object(fields) | Value::Struct { fields, .. } => serde_json::Value::Object(
                fields
                    .iter()
                    .map(|(name, value)| (name.clone(), encode(value)))
                    .collect(),
            ),
            Value::Variant {
                type_name,
                case,
                fields,
            } => serde_json::Value::Object(serde_json::Map::from_iter([
                ("$type".into(), type_name.clone().into()),
                ("$case".into(), case.clone().into()),
                (
                    "$fields".into(),
                    serde_json::Value::Array(fields.iter().map(encode).collect()),
                ),
            ])),
            Value::Range {
                start,
                end,
                inclusive,
            } => serde_json::json!({
                "$range": {
                    "start": start,
                    "end": end,
                    "inclusive": inclusive,
                }
            }),

            Value::Json(value) => value.clone(),
            Value::Resource { .. } | Value::Callback(_) | Value::Closure(_) => match mode {
                JsonMode::Host => serde_json::Value::Null,
                JsonMode::Tagged => self.to_log_string().into(),
            },
        }
    }

    /// Interprets a numeric value as a float, allowing integer rounding.
    pub fn to_f64_lossy(&self) -> Option<f64> {
        match self {
            Value::Int(value) => Some(*value as f64),
            Value::Float(value) => Some(*value),
            _ => None,
        }
    }

    /// Permissive integer conversion used by compatibility calls.
    pub fn coerce_i64(&self) -> Option<i64> {
        match self {
            Value::Int(value) => Some(*value),
            Value::Float(value) => Some(*value as i64),
            Value::String(value) => value.parse().ok(),
            Value::Json(serde_json::Value::Number(value)) => value.as_i64(),
            Value::Json(serde_json::Value::String(value)) => value.parse().ok(),
            _ => None,
        }
    }

    /// Renders a value as text for logs, string conversion and interpolation.
    pub fn to_log_string(&self) -> String {
        match self {
            Value::Unit => "()".to_string(),
            Value::Null | Value::Missing(_) => "null".to_string(),
            Value::Bool(value) => value.to_string(),
            Value::Int(value) => value.to_string(),
            Value::Float(value) => value.to_string(),
            Value::String(value) => value.clone(),
            Value::Array(_) | Value::Tuple(_) | Value::Object(_) => self.to_json().to_string(),
            Value::Range {
                start,
                end,
                inclusive,
            } => {
                if *inclusive {
                    format!("{start}..={end}")
                } else {
                    format!("{start}..{end}")
                }
            }
            Value::Struct { type_name, .. } => format!("{type_name} {}", self.to_json()),
            Value::Variant {
                type_name,
                case,
                fields,
            } => {
                if fields.is_empty() {
                    format!("{type_name}::{case}")
                } else {
                    format!("{type_name}::{case}({})", join_values(fields, ", "))
                }
            }
            Value::Resource { type_name, .. } => format!("<resource:{type_name}>"),
            Value::Json(value) => value.to_string(),
            Value::Callback(callback) => format!("{}::{}", callback.plugin, callback.function),
            Value::Closure(_) => "<closure>".to_string(),
        }
    }
}

const SCALAR_JSON_OBJECT_CACHE_SLOTS: usize = 32;

type ScalarJsonObjectCacheEntry = (u64, Arc<BTreeMap<String, Value>>);

thread_local! {
    static SCALAR_JSON_OBJECT_CACHE: RefCell<[Option<ScalarJsonObjectCacheEntry>; SCALAR_JSON_OBJECT_CACHE_SLOTS]> =
        const { RefCell::new([const { None }; SCALAR_JSON_OBJECT_CACHE_SLOTS]) };
}

fn scalar_json_object_fingerprint(
    values: &serde_json::Map<String, serde_json::Value>,
) -> Option<u64> {
    if values.len() != 2 {
        return None;
    }

    let mut fingerprint = 0xcbf2_9ce4_8422_2325_u64;
    for (name, value) in values {
        for byte in name.bytes() {
            fingerprint ^= u64::from(byte);
            fingerprint = fingerprint.wrapping_mul(0x0100_0000_01b3);
        }
        let encoded = match value {
            serde_json::Value::Bool(value) => u64::from(*value),
            serde_json::Value::Number(value) => value.as_i64()? as u64,
            _ => return None,
        };
        fingerprint ^= encoded;
        fingerprint = fingerprint.wrapping_mul(0x0100_0000_01b3);
    }
    Some(fingerprint)
}

fn cached_scalar_json_object(
    values: &serde_json::Map<String, serde_json::Value>,
    fingerprint: u64,
) -> Option<Arc<BTreeMap<String, Value>>> {
    SCALAR_JSON_OBJECT_CACHE.with(|cache| {
        let cache = cache.borrow();
        let (cached_fingerprint, cached) =
            cache[(fingerprint as usize) & (SCALAR_JSON_OBJECT_CACHE_SLOTS - 1)].as_ref()?;
        if *cached_fingerprint != fingerprint || cached.len() != values.len() {
            return None;
        }
        cached
            .iter()
            .zip(values)
            .all(|((cached_name, cached_value), (name, value))| {
                cached_name == name
                    && match (cached_value, value) {
                        (Value::Bool(cached), serde_json::Value::Bool(value)) => cached == value,
                        (Value::Int(cached), serde_json::Value::Number(value)) => {
                            value.as_i64() == Some(*cached)
                        }
                        _ => false,
                    }
            })
            .then(|| Arc::clone(cached))
    })
}

/// Joins the text representations of runtime values.
pub fn join_values(values: &[Value], separator: &str) -> String {
    let mut output = String::new();
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            output.push_str(separator);
        }
        if let Value::String(text) = value {
            output.push_str(text);
        } else {
            output.push_str(&value.to_log_string());
        }
    }
    output
}

/// Returns the Unicode scalar at the given position, or an empty string outside the string.
pub fn char_at(text: &str, index: i64) -> String {
    scalar_at(text, index).map_or_else(String::new, |ch| ch.to_string())
}

pub(super) fn scalar_at(text: &str, index: i64) -> Option<char> {
    text.chars().nth(usize::try_from(index).ok()?)
}

/// Selects Unicode scalars with optional bounds and negative positions relative to the end.
pub fn slice_string(value: &str, start: Option<i64>, end: Option<i64>, inclusive: bool) -> String {
    let range = slice_bounds(value.chars().count(), start, end, inclusive);
    value.chars().skip(range.start).take(range.len()).collect()
}

pub(super) fn slice_bounds(
    length: usize,
    start: Option<i64>,
    end: Option<i64>,
    inclusive: bool,
) -> std::ops::Range<usize> {
    let len = super::saturating_i64(length);
    let start = normalize_string_index(start.unwrap_or(0), len) as usize;
    let mut end = normalize_string_index(end.unwrap_or(len), len) as usize;
    if inclusive && end < length {
        end += 1;
    }
    start..end.max(start)
}

fn normalize_string_index(index: i64, len: i64) -> i64 {
    if index < 0 {
        (len + index).clamp(0, len)
    } else {
        index.clamp(0, len)
    }
}

#[test]
fn opaque_values_inside_options_have_distinct_data_and_log_projections() {
    let value = Value::option(Some(Value::Callback(Callback::new("tree", "refresh"))));
    assert_eq!(value.to_log_string(), "Option::Some(tree::refresh)");
    assert_eq!(value.to_host_json(), serde_json::Value::Null);
    assert_eq!(
        value.to_json(),
        serde_json::json!({"$type":"Option","$case":"Some","$fields":["tree::refresh"]})
    );
}

#[test]
fn member_reads_preserve_the_heap_sharing_of_host_records() {
    let record = |id| serde_json::json!({"a":true,"b":id});
    let Value::Object(first) = Value::from_json(record(0)) else {
        panic!()
    };
    Value::from_json_member(record(SCALAR_JSON_OBJECT_CACHE_SLOTS));
    let Value::Object(second) = Value::from_json(record(0)) else {
        panic!()
    };
    assert!(Arc::ptr_eq(&first, &second));
}
