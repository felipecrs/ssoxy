//! Whether ssoxy runs inside a packaged Windows app (a Microsoft Store, MSIX app, such as Claude
//! Desktop), which sees a private copy of `%APPDATA%`, `%LOCALAPPDATA%` and `HKCU`
//! ([#229](https://github.com/felipecrs/ssoxy/issues/229), docs/adr/0037-the-command-tree.md).

/// Whether this process itself has a package identity. A process that such an app starts has none
/// unless the app started it inside its package, and that is not detected: it may still see the
/// app's private copy of the folders. Which launch paths do that is not known (#229).
#[cfg(windows)]
pub fn identity() -> bool {
    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    let mut len = 0;
    // SAFETY: with no buffer the call only says how long one would have to be.
    unsafe { GetCurrentPackageFullName(&mut len, None) == ERROR_INSUFFICIENT_BUFFER }
}

#[cfg(not(windows))]
pub fn identity() -> bool {
    false
}

/// The warning for a command that writes `what` for something outside the app to read, when it
/// runs with a package identity; none otherwise.
pub fn warning(what: &str) -> Vec<String> {
    warning_if(identity(), what)
}

fn warning_if(packaged: bool, what: &str) -> Vec<String> {
    match packaged {
        true => vec![format!(
            "ssoxy is running inside a packaged app (a Microsoft Store app, such as Claude \
             Desktop). Windows gives such an app its own copy of %APPDATA%, %LOCALAPPDATA% and \
             the HKCU registry, so {what} written here is not what your terminal or browser \
             reads. Run this command in a normal terminal."
        )],
        false => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_packaged_process_is_warned_and_the_warning_says_what() {
        assert!(warning_if(false, "the shims").is_empty());
        let said = warning_if(true, "the shims");
        assert_eq!(said.len(), 1);
        assert!(said[0].contains("the shims written here"), "{said:?}");
    }

    /// A process that no package started, as under `cargo test`, has no identity.
    #[test]
    fn the_test_process_has_no_identity() {
        assert!(!identity());
        assert!(warning("x").is_empty());
    }
}
