//! Native non-mutating array intrinsic implementations.

use std::sync::Arc;

use husk_stdlib::ArrayIntrinsic;

use super::StdCall;
use crate::{Value, join_values, saturating_i64, slice_bounds};

pub(super) fn call(operation: ArrayIntrinsic, call: &StdCall<'_>) -> anyhow::Result<Value> {
    let values = call.array_receiver()?;
    match operation {
        ArrayIntrinsic::Len => Ok(Value::Int(saturating_i64(values.len()))),
        ArrayIntrinsic::IsEmpty => Ok(Value::Bool(values.is_empty())),
        ArrayIntrinsic::Get => {
            let value = usize::try_from(call.integer(0)?)
                .ok()
                .and_then(|index| values.get(index))
                .cloned();
            Ok(Value::option(value))
        }
        ArrayIntrinsic::First => Ok(Value::option(values.first().cloned())),
        ArrayIntrinsic::Last => Ok(Value::option(values.last().cloned())),
        ArrayIntrinsic::Slice => {
            let range = slice_bounds(
                values.len(),
                Some(call.integer(0)?),
                Some(call.integer(1)?),
                false,
            );
            Ok(Value::Array(Arc::new(values[range].to_vec())))
        }
        ArrayIntrinsic::Join => Ok(Value::String(join_values(values, call.string(0)?))),
        ArrayIntrinsic::IndexOf => {
            let needle = call.argument(0)?;
            Ok(Value::Int(
                values
                    .iter()
                    .position(|value| value == needle)
                    .map_or(-1, saturating_i64),
            ))
        }
        ArrayIntrinsic::LastIndexOf => {
            let needle = call.argument(0)?;
            Ok(Value::Int(
                values
                    .iter()
                    .rposition(|value| value == needle)
                    .map_or(-1, saturating_i64),
            ))
        }
        ArrayIntrinsic::Contains => Ok(Value::Bool(values.contains(call.argument(0)?))),
        ArrayIntrinsic::Iter => match call.receiver {
            Value::Array(values) => Ok(Value::Array(Arc::clone(values))),
            _ => unreachable!("array receiver was checked before dispatch"),
        },
        ArrayIntrinsic::Push
        | ArrayIntrinsic::Sort
        | ArrayIntrinsic::Reverse
        | ArrayIntrinsic::Pop
        | ArrayIntrinsic::Shift
        | ArrayIntrinsic::Unshift => {
            anyhow::bail!("mutable array intrinsic requires the instance heap")
        }
    }
}
