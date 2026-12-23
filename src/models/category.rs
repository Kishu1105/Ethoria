#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Category {
    #[default]
    All,
    Active,
    Queued,
    Paused,
    Completed,
    Software,
    Archives,
    Zip,
    Videos,
    Documents,
}

impl Category {
    pub const LIBRARY: [Self; 5] = [
        Self::All,
        Self::Active,
        Self::Queued,
        Self::Paused,
        Self::Completed,
    ];
    pub const FILE_TYPES: [Self; 5] = [
        Self::Software,
        Self::Archives,
        Self::Zip,
        Self::Videos,
        Self::Documents,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All Downloads",
            Self::Active => "Active",
            Self::Queued => "Queued",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Software => "Software",
            Self::Archives => "Archives",
            Self::Zip => "ZIP",
            Self::Videos => "Videos",
            Self::Documents => "Documents",
        }
    }

    /// A filename hint only. It does not validate a URL or inspect a remote file.
    pub fn from_filename(name: &str) -> Option<Self> {
        let (stem, extension) = name.rsplit_once('.')?;
        if stem.is_empty() {
            return None;
        }
        const TYPES: &[(Category, &[&str])] = &[
            (Category::Zip, &["zip"]),
            (
                Category::Archives,
                &["rar", "7z", "tar", "gz", "tgz", "bz2", "xz"],
            ),
            (Category::Software, &["exe", "msi", "msix"]),
            (Category::Videos, &["mp4", "mkv", "avi", "webm", "mov"]),
            (
                Category::Documents,
                &["pdf", "doc", "docx", "txt", "xlsx", "pptx"],
            ),
        ];
        TYPES.iter().find_map(|&(category, extensions)| {
            extensions
                .iter()
                .any(|ext| extension.eq_ignore_ascii_case(ext))
                .then_some(category)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Category;

    #[test]
    fn zip_is_separate_from_archives() {
        assert_eq!(Category::from_filename("release.zip"), Some(Category::Zip));
        for name in ["a.rar", "b.7z", "c.tar", "d.gz", "e.tar.gz"] {
            assert_eq!(Category::from_filename(name), Some(Category::Archives));
        }
    }

    #[test]
    fn only_the_last_extension_matters_regardless_of_case() {
        for (name, category) in [
            ("archive.rar.ZiP", Category::Zip),
            ("folder.TAR.GZ", Category::Archives),
            ("setup.ExE", Category::Software),
            ("movie.Mp4", Category::Videos),
            ("report.PDF", Category::Documents),
        ] {
            assert_eq!(Category::from_filename(name), Some(category));
        }
    }

    #[test]
    fn unknown_or_missing_extensions_have_no_category() {
        for name in ["", "README", ".zip", "a.zip.", "data.unknown"] {
            assert_eq!(Category::from_filename(name), None);
        }
    }
}
