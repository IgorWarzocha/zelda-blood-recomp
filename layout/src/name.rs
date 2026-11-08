//! ExeFS module names in Horizon load order. rtld is not a module.

/// ExeFS module in Horizon load order: `main`, `subsdk0`..=`subsdk9`, `sdk`.
///
/// rtld is dropped. The host links these modules. A game's layout is the subset
/// whose ExeFS file is present.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ModuleName {
    Main,
    Subsdk0,
    Subsdk1,
    Subsdk2,
    Subsdk3,
    Subsdk4,
    Subsdk5,
    Subsdk6,
    Subsdk7,
    Subsdk8,
    Subsdk9,
    Sdk,
}

impl ModuleName {
    pub const ORDER: [Self; 12] = [
        Self::Main,
        Self::Subsdk0,
        Self::Subsdk1,
        Self::Subsdk2,
        Self::Subsdk3,
        Self::Subsdk4,
        Self::Subsdk5,
        Self::Subsdk6,
        Self::Subsdk7,
        Self::Subsdk8,
        Self::Subsdk9,
        Self::Sdk,
    ];

    /// ExeFS file name (`main`, `subsdk0`, `sdk`). Not `main.npdm`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subsdk0 => "subsdk0",
            Self::Subsdk1 => "subsdk1",
            Self::Subsdk2 => "subsdk2",
            Self::Subsdk3 => "subsdk3",
            Self::Subsdk4 => "subsdk4",
            Self::Subsdk5 => "subsdk5",
            Self::Subsdk6 => "subsdk6",
            Self::Subsdk7 => "subsdk7",
            Self::Subsdk8 => "subsdk8",
            Self::Subsdk9 => "subsdk9",
            Self::Sdk => "sdk",
        }
    }

    pub fn from_exefs_name(name: &str) -> Option<Self> {
        Self::ORDER
            .into_iter()
            .find(|module| module.as_str() == name)
    }

    /// Position in [`Self::ORDER`]. A match, because derived [`PartialEq`] is not const
    /// on this crate's rust-version.
    pub(crate) const fn order_index(self) -> usize {
        match self {
            Self::Main => 0,
            Self::Subsdk0 => 1,
            Self::Subsdk1 => 2,
            Self::Subsdk2 => 3,
            Self::Subsdk3 => 4,
            Self::Subsdk4 => 5,
            Self::Subsdk5 => 6,
            Self::Subsdk6 => 7,
            Self::Subsdk7 => 8,
            Self::Subsdk8 => 9,
            Self::Subsdk9 => 10,
            Self::Sdk => 11,
        }
    }
}

const _: () = {
    assert!(ModuleName::ORDER.len() == 12);
    let mut index = 0;
    while index < ModuleName::ORDER.len() {
        assert!(ModuleName::ORDER[index].order_index() == index);
        index += 1;
    }
};
