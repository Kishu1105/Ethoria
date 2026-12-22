#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DownloadMode {
    #[default]
    Normal,
    Prism,
}

impl DownloadMode {
    pub const ALL: [Self; 2] = [Self::Normal, Self::Prism];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Prism => "Prism",
        }
    }
}
