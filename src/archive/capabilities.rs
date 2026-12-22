//! All recognised formats support listing, testing, preview and extraction.
//! These additional capabilities still require per-entry codec validation.
use super::{Format, Path};

pub(super) struct Capabilities {
    pub(super) create: bool,
    pub(super) rewrite: bool,
    pub(super) unlock: bool,
}

impl Format {
    pub(super) fn capabilities(self) -> Capabilities {
        match self {
            Self::Zip => Capabilities {
                create: true,
                rewrite: true,
                unlock: true,
            },
            Self::Tar | Self::TarGz | Self::TarXz => Capabilities {
                create: true,
                rewrite: true,
                unlock: false,
            },
            Self::Seven => Capabilities {
                create: true,
                rewrite: false,
                unlock: true,
            },
            Self::TarZst | Self::Rar => Capabilities {
                create: false,
                rewrite: false,
                unlock: false,
            },
        }
    }

    pub(super) fn can_create(self, output: &Path) -> bool {
        self.capabilities().create
            && !(self == Self::Seven && output.extension().is_some_and(|ext| ext == "001"))
    }
}

#[cfg(test)]
#[test]
fn format_matrix_separates_creation_and_replacement() {
    for (name, create, rewrite, unlock) in [
        ("a.ZIP", true, true, true),
        ("a.tar", true, true, false),
        ("a.TGZ", true, true, false),
        ("a.TxZ", true, true, false),
        ("a.tar.zst", false, false, false),
        ("a.7z", true, false, true),
        ("a.7z.001", false, false, true),
        ("a.RAR", false, false, false),
    ] {
        let path = Path::new(name);
        let caps = Format::of(path).unwrap().capabilities();
        assert_eq!(super::archive_name(path.into()).is_ok(), create, "{name}");
        assert_eq!((caps.rewrite, caps.unlock), (rewrite, unlock), "{name}");
    }
}
