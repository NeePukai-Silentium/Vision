/// How a Markdown text is shown: read, with all the marks, or styled while it is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    Read,
    Source,
    #[default]
    Live,
}
