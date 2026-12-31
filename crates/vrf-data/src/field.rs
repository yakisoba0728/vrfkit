//! Physical field representations, independent of any decoder implementation.

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RotatorQuantization {
    ByteComponents,
    ShortComponents,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum VectorQuantization {
    RoundWholeNumber,
    RoundOneDecimal,
    RoundTwoDecimals,
}

impl VectorQuantization {
    pub const fn scale(self) -> u32 {
        match self {
            Self::RoundWholeNumber => 1,
            Self::RoundOneDecimal => 10,
            Self::RoundTwoDecimals => 100,
        }
    }
}

/// The overlay retains explicit raw and skip decisions. Quantization belongs to
/// the declaration, since the payload does not supply all its parameters.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FieldType {
    Bool,
    Byte,
    EnumByte,
    Int32,
    UInt32,
    Int64,
    UInt64,
    Float,
    Double,
    FString,
    FText,
    FTextTree,
    FName,
    UniqueNetIdRepl,
    ObjectNetGuid,
    Guid,
    SerializedInt {
        max: u32,
    },
    EnumRemainingBits,
    GameplayTag,
    ByteArray {
        max_bytes: u32,
    },
    VectorFloat,
    VectorDouble,
    VectorNetQuantize {
        scale: u32,
    },
    VectorNetQuantizeNormal,
    RotationShort,
    RotationByte,
    Transform,
    RepMovement {
        rotation: RotatorQuantization,
        location: VectorQuantization,
    },
    StationaryRepMovement {
        location: VectorQuantization,
    },
    Raw,
    Skip,
}

impl FieldType {
    pub const fn is_typed(self) -> bool {
        !matches!(self, Self::Raw | Self::Skip)
    }
}

/// Concrete descriptors used in the overlay, scoped and checksum tables.
pub const FIELD_TYPES: &[FieldType] = {
    use FieldType::*;
    use RotatorQuantization::*;
    use VectorQuantization::*;
    &[
        Bool,
        Byte,
        EnumByte,
        Int32,
        UInt32,
        Int64,
        Float,
        Double,
        FString,
        FText,
        FTextTree,
        FName,
        UniqueNetIdRepl,
        ObjectNetGuid,
        SerializedInt { max: 4 },
        SerializedInt { max: 8 },
        SerializedInt { max: 16 },
        SerializedInt { max: 128 },
        SerializedInt { max: 256 },
        SerializedInt { max: 65536 },
        EnumRemainingBits,
        VectorDouble,
        VectorNetQuantize { scale: 1 },
        VectorNetQuantize { scale: 100 },
        VectorNetQuantizeNormal,
        RotationShort,
        RepMovement {
            rotation: ByteComponents,
            location: RoundWholeNumber,
        },
        RepMovement {
            rotation: ShortComponents,
            location: RoundWholeNumber,
        },
        RepMovement {
            rotation: ShortComponents,
            location: RoundTwoDecimals,
        },
        StationaryRepMovement {
            location: RoundWholeNumber,
        },
        Raw,
        Skip,
    ]
};
