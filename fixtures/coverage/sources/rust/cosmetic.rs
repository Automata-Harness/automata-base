/// Opens the gate.
///
/// The doc is part of the signature a note describes.
pub fn open(path: &str, retries: u32) -> bool {
    // The same body: the local is renamed and the layout changed.
    let mut tries = retries;
    tries += 1;

    if path.is_empty() { return false; }
    tries > 0
}

pub fn helper(value: u32) -> u32 {
    value + 1
}

pub fn caller(value: u32) -> u32 {
    helper(value)
}
