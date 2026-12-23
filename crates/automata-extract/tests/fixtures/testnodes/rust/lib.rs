//! Fixture workspace: one test per attribution edge kind, and one that reaches
//! nothing.
//!
//! This file is extracted, never compiled: it is the shape the producer has to
//! read, not a crate in the workspace. Every test lives in one file with the
//! functions it reaches, because the extractor draws an attribution edge only
//! when the target is a definition in the same file.

/// A function a test calls.
pub fn greet() -> &'static str {
    "hi"
}

/// A function nothing reaches.
pub fn unreached() -> u64 {
    0
}

/// The in-file half of the cross-file witness.
pub fn local() -> u64 {
    1
}

/// A macro a test invokes. Its expansion is the reader's blind spot; the macro
/// itself is a symbol the graph holds.
macro_rules! twice {
    ($value:expr) => {
        $value + $value
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn through_call() {
        assert_eq!(greet(), "hi");
    }

    #[test]
    fn through_macro() {
        assert_eq!(twice!(2), 4);
    }

    #[test]
    fn through_reexport() {
        use crate::greet as reexported;
        let _ = reexported;
    }

    #[test]
    fn through_binding() {
        let call = greet;
        assert_eq!(call(), "hi");
    }

    #[test]
    fn mixed_in_file_and_cross_file() {
        // One call the outline can place and one it cannot. The reader must
        // attribute this test to `local` and still say `unknown` for
        // `external`, rather than calling the test fully covered.
        assert_eq!(local(), 1);
        assert_eq!(external(), 2);
    }

    #[test]
    fn reaches_nothing() {
        // Every name in the body belongs to another file or to a library: the
        // extractor cannot see a target for it, so it draws no edge and the
        // reader calls this test unattributed rather than pretending it is
        // covered.
        assert!(std::env::var("HOME").is_ok());
    }
}
