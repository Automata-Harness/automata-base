//! The capability schema: one declaration, two surfaces.
//!
//! A capability is described once, here, and that description produces three
//! things that must not disagree: the [`CapabilityDescriptor`] the kernel's
//! registry enforces the determinism claim from, the Python stub a model reads
//! through `help(ai.fs)` and completes against, and the argument check a call
//! runs before it reaches a handler. The three are generated from the same
//! fields, and `tests/stub_drift.rs` regenerates the Python and compares the
//! bytes, so "one schema generates both surfaces" is a test rather than a claim
//! about how the code was written.
//!
//! # Why the parameter type is a [`ValueKind`] and not a `String`
//!
//! A Python annotation is a string, and a check of a JSON argument against a
//! string would be a second, weaker language. [`ValueKind`] is the small closed
//! set both surfaces actually need - `str`, `int`, `float`, `bool`, `dict`,
//! `list` - and it produces the annotation *and* the check, so a parameter
//! declared `Integer` cannot be documented as a `str` and validated as a
//! `float`. Anything richer belongs in the handler, which is typed Rust and is
//! where a real domain type is enforced.
//!
//! # Why a schema has a docstring as well as a summary
//!
//! The summary is one sentence, and it is what `capability.list` shows: the
//! catalog the model reads to decide what to call. The docstring is what
//! `help(ai.fs)` shows once it has decided, and it is where the rules that make
//! a call succeed live - what the arguments mean, what the result holds, what a
//! refusal means. A capability without one is a capability whose contract is in
//! a source file the model cannot read.
//!
//! # A deterministic declaration is a claim about the arguments
//!
//! [`CapabilitySchema::new`] takes a [`Determinism`] and there is no default,
//! because the field is not documentation: it is a promise the registry enforces
//! and then acts on. `Deterministic` says *for one set of arguments there is one
//! answer, forever*. The registry proves it by running the capability twice on
//! first use and comparing the two results, and it then **memoizes** the answer
//! under those arguments, so every later identical call returns the stored bytes
//! without running anything.
//!
//! The memo is what makes the promise load-bearing, and it is why this rule has
//! to be stated rather than assumed:
//!
//! > **A capability that reads mutable world state must not declare itself
//! > deterministic.**
//!
//! A file, a clock, a network, a process table, a git repository: the second
//! reading may differ from the first, and the memo turns the first reading into
//! the permanent one. The capability is not misbehaving when that happens - it
//! is answering a question about a world that moved - but the declaration has
//! told the host to stop asking. So `fs.read` is `Nondeterministic` even though
//! two reads of an unchanged file agree, and it pays for one handler call per
//! call; the alternative is a cell that edits a file, reads it, and is handed
//! the text it started with.
//!
//! The one mutable state a deterministic capability may read is the host's own
//! schema table, and only because the table is not the world: it is the thing
//! being published, and `CapabilityRegistry` keys its memo on the table's
//! declaration generation so that declaring a capability invalidates the answers
//! computed before it. `capability.list` is deterministic on exactly that basis.
//! Anything outside the bridge's own table is world state, and world state is
//! `Nondeterministic`.

use core::fmt;

use crate::replen_kernel::capability::{CapabilityDescriptor, Deferral, Determinism};
use serde_json::Value;

/// The type one parameter takes, on both surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    /// Any JSON value. The handler decides what it will accept.
    Any,
    /// A string.
    String,
    /// An integer. `1.0` is not one: a typed function distinguishes them.
    Integer,
    /// A number, integer or fractional.
    Number,
    /// A boolean.
    Boolean,
    /// A JSON object, which is a Python `dict`.
    Object,
    /// A JSON array, which is a Python `list`.
    Array,
}

impl ValueKind {
    /// The Python annotation a stub carries.
    #[must_use]
    pub const fn annotation(self) -> &'static str {
        match self {
            Self::Any => "object",
            Self::String => "str",
            Self::Integer => "int",
            Self::Number => "float",
            Self::Boolean => "bool",
            // The stub is Python source read by a checker: a bare `dict` or
            // `list` is `dict[Any, Any]` or `list[Any]` there, which a strict
            // configuration refuses. The schema's own `as_str` below keeps the
            // JSON spelling for the wire catalog.
            Self::Object => "dict[str, object]",
            Self::Array => "list[object]",
        }
    }

    /// The spelling the generated manifest uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Object => "object",
            Self::Array => "array",
        }
    }

    /// Whether a JSON value is the type this kind names.
    ///
    /// Deliberately strict about numbers: `1` and `1.0` are two arguments to a
    /// typed function, which is the same rule the registry's memo key follows.
    #[must_use]
    pub fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Any => true,
            Self::String => value.is_string(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Number => value.is_number(),
            Self::Boolean => value.is_boolean(),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
        }
    }
}

/// One keyword argument a capability takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parameter {
    /// The keyword's name, a Python identifier.
    pub name: String,
    /// The type it takes.
    pub kind: ValueKind,
    /// Whether a call may leave it out.
    pub optional: bool,
    /// One sentence, for `help()`.
    pub description: String,
}

impl Parameter {
    /// The Python annotation, including the `None` an optional parameter takes.
    #[must_use]
    pub fn annotation(&self) -> String {
        if self.optional {
            format!("{} | None", self.kind.annotation())
        } else {
            self.kind.annotation().to_owned()
        }
    }
}

/// One capability, as its declaration, its stub and its argument check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilitySchema {
    /// `namespace.member`.
    pub name: String,
    /// Which side of the determinism boundary, enforced by the registry.
    pub determinism: Determinism,
    /// Whether a call may be deferred, and whether it must be.
    pub deferral: Deferral,
    /// Whether a running job can be cancelled without killing the kernel.
    pub cancellable: bool,
    /// One sentence, for the catalog.
    pub summary: String,
    /// What `help()` shows: the rules a call has to satisfy.
    pub docstring: String,
    /// The keyword arguments, in the order the stub declares them.
    pub parameters: Vec<Parameter>,
    /// The return type's Python annotation.
    pub returns: String,
    /// One sentence about what the value holds.
    pub returns_doc: String,
}

impl CapabilitySchema {
    /// Start a schema, checking the name's shape.
    ///
    /// # Errors
    ///
    /// [`SchemaError::Descriptor`] when `name` is not a `namespace.member`
    /// capability name.
    pub fn new(name: &str, determinism: Determinism, summary: &str) -> Result<Self, SchemaError> {
        // The kernel's own validation, reused rather than restated: the name a
        // schema accepts is the name a descriptor accepts, so a capability
        // cannot be declared here and refused there.
        CapabilityDescriptor::new(name, determinism, summary)?;
        Ok(Self {
            name: name.to_owned(),
            determinism,
            deferral: Deferral::Never,
            cancellable: false,
            summary: summary.to_owned(),
            docstring: String::new(),
            parameters: Vec::new(),
            returns: "dict".to_owned(),
            returns_doc: String::new(),
        })
    }

    /// Declare the deferral class.
    ///
    /// The class is a claim about the call, not about one backend: `optional`
    /// lets the caller choose a job, `always` refuses a synchronous call, and
    /// `never` is the restrictive default. The registry checks the class against
    /// the determinism declaration, so a deterministic capability cannot claim
    /// one.
    #[must_use]
    pub const fn deferring(mut self, deferral: Deferral) -> Self {
        self.deferral = deferral;
        self
    }

    /// Declare whether a running job can be cancelled.
    ///
    /// A job that waits on a process, a server request or a worker can be
    /// interrupted; a pure in-memory transform is `never` and has no job to
    /// cancel. The flag is what a later cell and the TUI read before offering a
    /// kill.
    /// Declare that a running job can be cancelled.
    #[must_use]
    pub const fn cancellable(mut self) -> Self {
        self.cancellable = true;
        self
    }

    /// The long description `help()` shows.
    #[must_use]
    pub fn described(mut self, docstring: &str) -> Self {
        docstring.clone_into(&mut self.docstring);
        self
    }

    /// Add a required keyword argument.
    ///
    /// # Errors
    ///
    /// [`SchemaError::Parameter`] when `name` is not a Python identifier, is
    /// declared twice, or would place a required parameter after an optional
    /// one.
    pub fn parameter(
        mut self,
        name: &str,
        kind: ValueKind,
        description: &str,
    ) -> Result<Self, SchemaError> {
        self.push_parameter(Parameter {
            name: name.to_owned(),
            kind,
            optional: false,
            description: description.to_owned(),
        })?;
        Ok(self)
    }

    /// Add a keyword argument a call may leave out.
    ///
    /// # Errors
    ///
    /// [`SchemaError::Parameter`] when `name` is not a Python identifier or is
    /// declared twice.
    pub fn optional_parameter(
        mut self,
        name: &str,
        kind: ValueKind,
        description: &str,
    ) -> Result<Self, SchemaError> {
        self.push_parameter(Parameter {
            name: name.to_owned(),
            kind,
            optional: true,
            description: description.to_owned(),
        })?;
        Ok(self)
    }

    /// The return type and what it holds.
    #[must_use]
    pub fn returns(mut self, annotation: &str, doc: &str) -> Self {
        annotation.clone_into(&mut self.returns);
        doc.clone_into(&mut self.returns_doc);
        self
    }

    /// The namespace half of the name, `capability` in `capability.list`.
    #[must_use]
    pub fn namespace(&self) -> &str {
        self.name.split('.').next().unwrap_or_default()
    }

    /// The member half of the name.
    #[must_use]
    pub fn member(&self) -> &str {
        self.name.split('.').nth(1).unwrap_or_default()
    }

    /// The descriptor the registry enforces.
    ///
    /// # Errors
    ///
    /// [`SchemaError::Descriptor`] when the schema's name is not a
    /// `namespace.member` capability name.
    pub fn descriptor(&self) -> Result<CapabilityDescriptor, SchemaError> {
        let descriptor =
            CapabilityDescriptor::new(self.name.clone(), self.determinism, self.summary.clone())?
                .deferring(self.deferral);
        let descriptor = if self.cancellable {
            descriptor.cancellable()
        } else {
            descriptor
        };
        Ok(descriptor)
    }

    /// Check a call's arguments against the schema.
    ///
    /// The violation names the parameter and what was expected, because
    /// `docs/errors.md` says `tool.invalid_argument` returns the schema
    /// violation and not the whole schema: a model told "unexpected keyword
    /// `pth`" fixes the call, and one handed the schema has to diff it.
    ///
    /// # Errors
    ///
    /// [`ArgumentViolation`] naming the first problem found: arguments that are
    /// not one JSON object, a keyword the schema does not declare, a value of
    /// the wrong type, or a required keyword that was left out.
    pub fn validate_arguments(&self, arguments: &Value) -> Result<(), ArgumentViolation> {
        let Some(object) = arguments.as_object() else {
            return Err(ArgumentViolation {
                parameter: None,
                reason: "the arguments are one JSON object".to_owned(),
            });
        };
        for supplied in object.keys() {
            if !self.parameters.iter().any(|p| &p.name == supplied) {
                return Err(ArgumentViolation {
                    parameter: Some(supplied.clone()),
                    reason: format!(
                        "`{}` takes no argument `{supplied}`; it takes [{}]",
                        self.name,
                        self.accepted()
                    ),
                });
            }
        }
        for parameter in &self.parameters {
            match object.get(&parameter.name) {
                Some(value) => {
                    if !parameter.kind.accepts(value) {
                        return Err(ArgumentViolation {
                            parameter: Some(parameter.name.clone()),
                            reason: format!(
                                "`{}` expects `{}`, which is {}",
                                parameter.name,
                                parameter.annotation(),
                                parameter.kind.as_str()
                            ),
                        });
                    }
                }
                None if parameter.optional => {}
                None => {
                    return Err(ArgumentViolation {
                        parameter: Some(parameter.name.clone()),
                        reason: format!("`{}` is required and no value was given", parameter.name),
                    });
                }
            }
        }
        Ok(())
    }

    /// The parameter names, in declaration order.
    #[must_use]
    pub fn accepted(&self) -> String {
        self.parameters
            .iter()
            .map(|parameter| parameter.name.clone())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn push_parameter(&mut self, parameter: Parameter) -> Result<(), SchemaError> {
        if !is_identifier(&parameter.name) {
            return Err(SchemaError::Parameter {
                name: parameter.name,
                reason: "must be a Python identifier: a keyword argument has a name".to_owned(),
            });
        }
        if self.parameters.iter().any(|p| p.name == parameter.name) {
            return Err(SchemaError::Parameter {
                name: parameter.name,
                reason: "is declared twice".to_owned(),
            });
        }
        // Python refuses a defaulted parameter before a required one, and the
        // stub is Python: a schema that allowed it would generate a module that
        // does not import.
        if !parameter.optional && self.parameters.iter().any(|p| p.optional) {
            return Err(SchemaError::Parameter {
                name: parameter.name,
                reason: "is required but follows an optional parameter".to_owned(),
            });
        }
        self.parameters.push(parameter);
        Ok(())
    }
}

/// The documentation gaps in one schema, in the order a reviewer reads them.
///
/// The error result and the stub docstring both come from these fields, so a
/// schema with an empty summary, a summary repeated as the long help, an
/// undocumented parameter or an undocumented return is a tool the model cannot
/// call correctly from its own error. One function so every surface's audit
/// asks the same question.
#[must_use]
pub fn documentation_violations(schema: &CapabilitySchema) -> Vec<String> {
    let mut violations = Vec::new();
    if schema.summary.trim().is_empty() {
        violations.push(format!("`{}`: the summary is empty", schema.name));
    } else if schema.summary.contains('\n') {
        violations.push(format!("`{}`: the summary must be one line", schema.name));
    }
    if schema.docstring.trim().is_empty() {
        violations.push(format!("`{}`: the long help is empty", schema.name));
    } else if schema.docstring.len() <= schema.summary.len() {
        violations.push(format!(
            "`{}`: the long help does not say more than the summary",
            schema.name
        ));
    }
    for parameter in &schema.parameters {
        if parameter.description.trim().is_empty() {
            violations.push(format!(
                "`{}`: parameter `{}` has no description",
                schema.name, parameter.name
            ));
        }
    }
    if schema.returns.trim().is_empty() {
        violations.push(format!("`{}`: the return type is empty", schema.name));
    }
    if schema.returns_doc.trim().is_empty() {
        violations.push(format!(
            "`{}`: the return value has no description",
            schema.name
        ));
    }
    violations
}

/// A parameter name is a lowercase ASCII identifier.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_');
    starts
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.is_empty()
}

/// What a call got wrong about a capability's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentViolation {
    /// The parameter at fault, when one is.
    pub parameter: Option<String>,
    /// One sentence, in the shape `tool.invalid_argument` carries.
    pub reason: String,
}

/// Why a schema was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    /// The name or the descriptor is not a capability.
    Descriptor(crate::replen_kernel::capability::DescriptorError),
    /// A parameter is not a keyword argument a Python stub can declare.
    Parameter {
        /// The parameter's name.
        name: String,
        /// Why it was refused.
        reason: String,
    },
}

impl From<crate::replen_kernel::capability::DescriptorError> for SchemaError {
    fn from(error: crate::replen_kernel::capability::DescriptorError) -> Self {
        Self::Descriptor(error)
    }
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Descriptor(error) => write!(f, "{error}"),
            Self::Parameter { name, reason } => {
                write!(f, "parameter `{name}` is refused: {reason}")
            }
        }
    }
}

impl std::error::Error for SchemaError {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read() -> Result<CapabilitySchema, SchemaError> {
        CapabilitySchema::new("fs.read", Determinism::Deterministic, "Read a file.")
    }

    #[test]
    fn an_optional_parameter_annotates_as_none_taking() -> Result<(), SchemaError> {
        let schema = read()?
            .parameter("path", ValueKind::String, "The file.")?
            .optional_parameter("limit", ValueKind::Integer, "The most bytes.")?;
        assert_eq!(schema.parameters[0].annotation(), "str");
        assert_eq!(schema.parameters[1].annotation(), "int | None");
        Ok(())
    }

    #[test]
    fn a_required_parameter_may_not_follow_an_optional_one() -> Result<(), SchemaError> {
        let schema = read()?.optional_parameter("limit", ValueKind::Integer, "The most.")?;
        let refused = schema.parameter("path", ValueKind::String, "The file.");
        assert!(matches!(refused, Err(SchemaError::Parameter { .. })));
        Ok(())
    }

    #[test]
    fn a_parameter_name_is_a_python_identifier() -> Result<(), SchemaError> {
        let schema = read()?;
        for name in ["Path", "2path", "a-b", ""] {
            assert!(
                matches!(
                    schema.clone().parameter(name, ValueKind::String, ""),
                    Err(SchemaError::Parameter { .. })
                ),
                "`{name}` was accepted"
            );
        }
        Ok(())
    }

    #[test]
    fn an_unknown_argument_names_itself_and_the_accepted_set()
    -> Result<(), Box<dyn std::error::Error>> {
        let schema = read()?.parameter("path", ValueKind::String, "The file.")?;
        let violation = schema
            .validate_arguments(&json!({"pth": "a.txt"}))
            .err()
            .ok_or("an unknown argument was accepted")?;
        assert_eq!(violation.parameter.as_deref(), Some("pth"));
        assert!(violation.reason.contains("takes [path]"), "{violation:?}");
        Ok(())
    }

    #[test]
    fn a_missing_required_argument_is_refused_and_an_absent_optional_one_is_not()
    -> Result<(), SchemaError> {
        let schema = read()?
            .parameter("path", ValueKind::String, "The file.")?
            .optional_parameter("limit", ValueKind::Integer, "The most.")?;
        assert!(schema.validate_arguments(&json!({})).is_err());
        assert!(schema.validate_arguments(&json!({"path": "a.txt"})).is_ok());
        Ok(())
    }

    #[test]
    fn a_type_mismatch_is_refused_and_one_and_one_point_zero_are_different()
    -> Result<(), SchemaError> {
        let schema = read()?.parameter("limit", ValueKind::Integer, "The most.")?;
        assert!(schema.validate_arguments(&json!({"limit": 1})).is_ok());
        assert!(
            schema.validate_arguments(&json!({"limit": 1.0})).is_err(),
            "`1.0` is not an integer argument"
        );
        assert!(schema.validate_arguments(&json!({"limit": "1"})).is_err());
        Ok(())
    }

    #[test]
    fn the_namespace_and_the_member_split_at_the_one_dot() -> Result<(), SchemaError> {
        let schema = read()?;
        assert_eq!(schema.namespace(), "fs");
        assert_eq!(schema.member(), "read");
        Ok(())
    }
}
