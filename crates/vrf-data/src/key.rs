//! Complete identities for live declarations. A checksum alone is not a key.

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeclarationKind {
    Property,
    Function,
    Parameter,
    Member,
}

/// An exact declaration, borrowed from either a packet or the static catalog.
/// Handles are zero based. Unknown field names and the unresolved handle sentinel
/// cannot be used as evidence for a named declaration.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DeclarationKey<'a> {
    group: &'a str,
    name: &'a str,
    handle: u32,
    crc: u32,
    kind: DeclarationKind,
}

impl<'a> DeclarationKey<'a> {
    pub const fn new(
        group: &'a str,
        name: &'a str,
        handle: u32,
        crc: u32,
        kind: DeclarationKind,
    ) -> Option<Self> {
        if handle == u32::MAX || crc == 0 || !valid(group) || !valid(name) {
            return None;
        }
        Some(Self {
            group,
            name,
            handle,
            crc,
            kind,
        })
    }

    pub const fn group(self) -> &'a str {
        self.group
    }

    pub const fn name(self) -> &'a str {
        self.name
    }

    pub const fn handle(self) -> u32 {
        self.handle
    }

    pub const fn crc(self) -> u32 {
        self.crc
    }

    pub const fn kind(self) -> DeclarationKind {
        self.kind
    }
}

const fn valid(text: &str) -> bool {
    let mut i = 0;
    let mut visible = false;
    while i < text.len() {
        let b = text.as_bytes()[i];
        if b < b' ' || b > b'~' {
            return false;
        }
        visible |= b != b' ';
        i += 1;
    }
    visible
}
