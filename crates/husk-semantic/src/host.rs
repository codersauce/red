//! Calling conventions supplied by trusted in-process hosts. Inspect the
//! declarations that the host supplies independently of script source.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Arity {
    required: usize,
    count: usize,
    rest: bool,
}

impl Arity {
    pub fn accepts(self, count: usize) -> bool {
        count >= self.required && (self.rest || count <= self.count)
    }

    pub fn parameter(self, index: usize) -> usize {
        if self.rest {
            index.min(self.count - 1)
        } else {
            index
        }
    }
}

impl std::fmt::Display for Arity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.rest {
            write!(f, "at least {}", self.required)
        } else if self.required != self.count {
            write!(f, "{}..={}", self.required, self.count)
        } else {
            write!(f, "{}", self.count)
        }
    }
}

impl Arity {
    pub fn exact(count: usize) -> Self {
        Self {
            required: count,
            count,
            rest: false,
        }
    }

    fn from_parameters(params: &[Param]) -> Option<Self> {
        let has =
            |param: &Param, name: &str| param.attributes.iter().any(|attr| attr.name.name == name);
        let rest = params.last().is_some_and(|param| has(param, "rest"));
        let required = params
            .iter()
            .take(params.len() - usize::from(rest))
            .rposition(|param| !has(param, "optional"))
            .map_or(0, |x| x + 1);
        (required != params.len()).then_some(Self {
            required,
            count: params.len(),
            rest,
        })
    }
}

impl MethodContext {
    /// Opaque host records whose literals construct dictionaries in this module.
    pub fn host_payload_types(&self) -> Vec<String> {
        self.0
            .env
            .structs
            .keys()
            .filter(|name| self.0.is_payload_name(name))
            .cloned()
            .collect()
    }
}

impl TypeChecker {
    pub(super) fn host_arity(&self, module: &str, name: &str, params: &[Param]) -> Option<Arity> {
        Arity::from_parameters(params).or_else(|| {
            // Module descriptors repeat the registered function’s signature
            // without source attributes. Preserve trusted calling conventions.
            let previous = self.env.modules.get(module)?.functions.get(name)?;
            previous.host_arity.filter(|_| {
                previous
                    .params
                    .iter()
                    .map(|p| p.ty.to_string())
                    .eq(params.iter().map(|p| p.ty.to_string()))
            })
        })
    }

    pub(super) fn is_host_payload(&self, ty: &Type) -> bool {
        matches!(ty,Type::Named{name,args} if args.is_empty() && self.is_payload_name(name))
    }
    fn is_payload_name(&self, name: &str) -> bool {
        self.env.structs.get(name).is_some_and(|v| v.host_payload)
            && !self.env.enums.contains_key(name)
            && !self.env.type_aliases.contains_key(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trusted_calling_conventions_follow_the_resolved_function() {
        let parse = |s: &str| husk_parser::parse_str(s).file.unwrap();
        let declarations = parse(
            r#"
            #[host_payload] extern "husk" { struct Payload; }
            extern "host" { mod global host {
                fn write(label:String, #[rest] values:i32);
                fn read(#[optional] key:String)->Payload;
            }}
        "#,
        );
        let errors = |s: &str| {
            analyze_file_with_declarations_and_options(
                &parse(s),
                std::slice::from_ref(&declarations),
                SemanticOptions::native(),
            )
            .type_errors
        };
        for code in [
            "use host::read; fn f(){let s:String=read().name;}",
            "use host::write; fn f(){write(\"x\",1,2);}",
            "fn f(){host.write(\"x\");}",
        ] {
            assert!(errors(code).is_empty(), "{code}: {:?}", errors(code));
        }
        for code in [
            "fn f(){host::write();}",
            "fn f(){host::read(1);}",
            "fn f(){host.write(\"x\",1,false);}",
            "use host::write; fn f(){write(\"x\",1,false);}",
            "fn write(#[rest] value:i32){} fn f(){write();}",
            "struct Payload {value:i32} fn f(x:Payload){let s:String=x.unknown;}",
            "#[host_payload] extern \"fake\" {struct Fake;} fn f(x:Fake){let s:String=x.unknown;}",
        ] {
            assert!(!errors(code).is_empty(), "{code}");
        }
    }
}
