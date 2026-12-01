//! Released and pending host operations consumed by the runtime validator and Lua author tools.
use once_cell::sync::Lazy;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct HostApiSchema {
    pub lua_helpers: Vec<LuaHelper>,
    pub events: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub version: String,
    pub calls: Vec<HostCall>,
}

#[derive(Debug, Deserialize)]
pub struct LuaHelper {
    pub name: String,
    pub native: Option<String>,
    pub params: String,
    pub returns: String,
    pub phase: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct HostCall {
    pub lua: String,
    pub description: String,
    pub name: String,
    pub kind: String,
    pub signature: String,
    pub introduced: String,
}

pub static HOST_API: Lazy<HostApiSchema> = Lazy::new(|| {
    let schema: HostApiSchema = serde_json::from_str(include_str!("../plugin/host_api.json"))
        .expect("the embedded plugin host API schema must be valid");
    assert!(
        schema
            .calls
            .iter()
            .all(|call| !call.signature.is_empty() && !call.introduced.is_empty()),
        "every host API call needs a signature and introduction version"
    );
    schema
});

pub(crate) fn signature_parameters(signature: &str) -> Vec<(&str, &str, bool)> {
    let body = signature
        .strip_prefix('(')
        .and_then(|body| body.strip_suffix(')'))
        .unwrap_or(signature)
        .trim();
    if body.is_empty() {
        return Vec::new();
    }
    body.split(',')
        .filter_map(|parameter| {
            let (name, ty) = parameter.trim().split_once(':')?;
            let name = name.trim();
            let ty = ty.trim();
            Some((
                name.trim_end_matches('?'),
                ty.trim_end_matches('?'),
                name.ends_with('?') || ty.ends_with('?'),
            ))
        })
        .collect()
}
