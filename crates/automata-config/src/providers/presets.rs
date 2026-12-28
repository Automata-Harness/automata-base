//! Shipped provider templates for the approved providers.

/// `OpenCode` v2-shaped template with the refuseless provider.
pub const OPENCODE_PRESET: &str = include_str!("../../../../fixtures/providers/opencode.json");
/// PI-shaped `models.json` preset with the same providers.
pub const PI_PRESET: &str = include_str!("../../../../fixtures/providers/pi-models.json");
/// Workspace TOML parity fixture for the same catalog.
pub const TOML_PRESET: &str = include_str!("../../../../fixtures/providers/workspace.toml");

/// Parse the bundled `OpenCode` preset.
///
/// # Errors
/// Returns a parser refusal if the bundled fixture is malformed.
pub fn opencode() -> Result<super::ProviderTemplate, super::TemplateError> {
    super::opencode::parse(OPENCODE_PRESET)
}

/// Parse the bundled PI preset.
///
/// # Errors
/// Returns a parser refusal if the bundled fixture is malformed.
pub fn pi() -> Result<super::ProviderTemplate, super::TemplateError> {
    super::pi::parse(PI_PRESET)
}
