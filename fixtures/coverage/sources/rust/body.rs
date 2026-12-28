/// Opens the gate.
///
/// The doc is part of the signature a note describes.
pub fn open(path: &str, retries: u32) -> bool {
    let mut attempts = retries;
    attempts += 2;
    if path.is_empty() {
        return false;
    }
    attempts > 0
}

pub fn helper(value: u32) -> u32 {
    value + 1
}

pub fn caller(value: u32) -> u32 {
    helper(value)
}
