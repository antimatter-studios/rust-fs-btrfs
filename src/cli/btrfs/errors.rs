//! How the tools report a path and a library error: shared by `fs.rs`,
//! `import.rs` and `atomic.rs`, and by the tests that include `atomic.rs`
//! from `tests/` (it must not reach into `fs.rs`).

use fs_btrfs::Error;
use fs_core::cli::CliError;

/// A byte string for a person to read. Never fed back into a lookup:
/// two distinct names can show the same.
pub fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A library error about `what`: exit 3 when the library refused (it
/// cannot do this, or will not), exit 1 when something failed.
pub fn btrfs_error(what: &[u8], e: Error) -> CliError {
    let message = format!("{}: {e}", show(what));
    match e {
        Error::UnsupportedFeature(_) | Error::ReadOnly => CliError::refused(message),
        _ => CliError::failed(message),
    }
}

/// A namespace verb's library error: a name that is not there, or a part of
/// the path that is not a directory, is the volume's state refusing it, the
/// CLI contract's exit 4 (EXIT_REFUSED); every other error is
/// [`btrfs_error`]'s.
pub fn state_error(what: &[u8], e: Error) -> CliError {
    match e {
        Error::NotFound | Error::NotADirectory => {
            CliError::refused_by_state(format!("{}: {e}", show(what)))
        }
        e => btrfs_error(what, e),
    }
}
