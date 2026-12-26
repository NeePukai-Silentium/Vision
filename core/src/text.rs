//! Texts for the windows.

/// A path for `PathText` (core/ui/components/path-text.slint): an invisible break hint (zero-width space) after
/// every "\" and "/", so a long path breaks onto the next line only after a separator.
pub fn path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 16);
    for c in path.chars() {
        out.push(c);
        if c == '\\' || c == '/' {
            out.push('\u{200B}');
        }
    }
    out
}

/// The longest piece of a path between separators (what can't be broken), with its separator.
pub fn longest_piece(path: &str) -> String {
    path.split_inclusive(['\\', '/', ':']).max_by_key(|piece| piece.chars().count()).unwrap_or("").to_string()
}
