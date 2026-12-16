//! Bounded data conversion between the editor's shared host values and Lua.
//! Functions and suspended tasks stay in the instance, outside this boundary.
use std::{collections::BTreeMap, sync::Arc};

use super::HostValue;
use anyhow::{bail, ensure, Context, Result};
use mlua::{Lua, LuaSerdeExt, Table, Value};

pub(super) fn to_lua(lua: &Lua, value: &HostValue) -> Result<Value> {
    Ok(mlua::IntoLua::into_lua(Borrowed(value), lua)?)
}

// Let mlua fill each table in one pass over borrowed fields. This avoids
// separately looking up the table and locking the VM for every raw_set.
struct Borrowed<'a>(&'a HostValue);
impl mlua::IntoLua for Borrowed<'_> {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        Ok(match self.0 {
            HostValue::Unit | HostValue::Missing(_) => Value::Nil,
            HostValue::Null => lua.null(),
            HostValue::Bool(v) => Value::Boolean(*v),
            HostValue::Int(v) => Value::Integer(*v),
            HostValue::Float(v) => Value::Number(*v),
            HostValue::String(v) => Value::String(lua.create_string(v)?),
            HostValue::Array(items) | HostValue::Tuple(items) => {
                let t = lua.create_sequence_from(items.iter().map(Borrowed))?;
                t.set_metatable(Some(lua.array_metatable()))?;
                Value::Table(t)
            }
            HostValue::Object(fields) | HostValue::Struct { fields, .. } => Value::Table(
                lua.create_table_from(fields.iter().map(|(k, v)| (k.as_str(), Borrowed(v))))?,
            ),
            _ => lua.to_value(&HostValue::to_host_json(self.0))?,
        })
    }
}

pub(super) fn from_lua(lua: &Lua, value: Value) -> Result<HostValue> {
    Decode {
        lua,
        remaining: super::HEAP_LIMIT,
        path: Vec::new(),
    }
    .decode(value)
}

struct Decode<'a> {
    lua: &'a Lua,
    remaining: usize,
    path: Vec<*const std::ffi::c_void>,
}

impl Decode<'_> {
    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .context("host payload exceeds 64 MiB")?;
        Ok(())
    }

    fn decode(&mut self, value: Value) -> Result<HostValue> {
        self.charge(std::mem::size_of::<HostValue>())?;
        Ok(match value {
            Value::Nil => HostValue::Null,
            Value::LightUserData(p) if p.0.is_null() => HostValue::Null,
            Value::Boolean(v) => HostValue::Bool(v),
            Value::Integer(v) => HostValue::Int(v),
            Value::Number(v) if v.is_finite() => HostValue::Float(v),
            Value::String(v) => {
                self.charge(v.as_bytes().len())?;
                HostValue::String(v.to_str()?.to_string())
            }
            Value::Table(t) => {
                let ptr = t.to_pointer();
                ensure!(!self.path.contains(&ptr), "cyclic table");
                ensure!(self.path.len() < 64, "table nesting exceeds 64 levels");
                self.path.push(ptr);
                let result = self.table(t)?;
                self.path.pop();
                result
            }
            other => bail!("cannot pass {} as editor data", other.type_name()),
        })
    }

    fn table(&mut self, t: Table) -> Result<HostValue> {
        let len = t.raw_len();
        if len > 0 || t.metatable() == Some(self.lua.array_metatable()) {
            let mut items = Vec::new();
            for i in 1..=len {
                let value = t.raw_get::<Value>(i)?;
                ensure!(!value.is_nil(), "array has a hole at {i}");
                items.push(self.decode(value).with_context(|| format!("item [{i}]"))?);
            }
            t.for_each::<Value, Value>(|k, _| {
                if matches!(k,Value::Integer(i) if i>0 && i as usize <= len) {
                    Ok(())
                } else {
                    Err(mlua::Error::runtime("expected a dense array"))
                }
            })?;
            return Ok(HostValue::Array(Arc::new(items)));
        }
        let mut map = BTreeMap::new();
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            let Value::String(name) = k else {
                bail!("record keys must be strings")
            };
            self.charge(name.as_bytes().len())?;
            let name = name.to_str()?.to_string();
            let field = self.decode(v).with_context(|| format!("field {name}"))?;
            map.insert(name, field);
        }
        Ok(HostValue::Object(Arc::new(map)))
    }
}
