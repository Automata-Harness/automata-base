// SPDX-License-Identifier: MIT OR Apache-2.0
//! Print the versioned plugin SDK schema JSON to stdout.
//!
//! Regenerate the committed SDK schema fixture with:
//! cargo run --locked -p replen-plugins --example `print_schema`
//! > ../replen-plugin-sdk/schema.json

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "{}",
        replen_base::replen_plugins::schema::plugin_schema_json()?
    );
    Ok(())
}
