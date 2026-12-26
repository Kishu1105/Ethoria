#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DownloadMode {
    #[default]
    Normal,
    Warp,
}

impl DownloadMode {
    pub const WARP_PREVIEW: &'static str =
        "Warp acceleration is unavailable. Select Normal to download.";
    pub const ALL: [Self; 2] = [Self::Normal, Self::Warp];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Warp => "Warp",
        }
    }
}
