// Fixture: multibyte characters before a symbol, so that a character offset
// and a byte offset differ. Café, naïve, 日本語.

const PREFIX: &str = "café"; const SECOND: u8 = 2;

const NAÏVE: u8 = 3;

fn naïve() -> u8 {
    SECOND
}

/// Doc with accents: café.
pub fn after_unicode() -> u8 {
    naïve() + PREFIX.len() as u8
}
