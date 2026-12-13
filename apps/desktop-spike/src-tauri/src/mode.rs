//! The composition mode, chosen at launch with `--mode a|b|c`.

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// wgpu draws on the main window's surface; the web view is transparent over it.
    A,
    /// A native child view, placed over the pane's rectangle, draws the preview.
    B,
    /// The preview is a separate top-level window; the pane is a placeholder.
    C,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "a" => Some(Self::A),
            "b" => Some(Self::B),
            "c" => Some(Self::C),
            _ => None,
        }
    }

    /// The mode named on the command line, or A.
    pub fn from_args() -> Self {
        let args: Vec<String> = std::env::args().collect();
        args.windows(2)
            .find(|pair| pair[0] == "--mode")
            .and_then(|pair| Self::parse(&pair[1]))
            .unwrap_or(Self::A)
    }
}
