#![forbid(unsafe_code)]

//! Bind the live, sparse export table. Each descriptor pairs the physical
//! spelling and enclosing Unreal checksum with its typed destination.
use super::CrosshairSettings;
use std::cmp::Reverse;
use vrf_base::Cursor;
use vrf_decode::{FieldType, is_zero_padded};
use vrf_records::{
    FieldRecord, NetFieldExport, NetFieldExportGroup, enum_checksum, property_checksum,
};

/// Order of the flattened properties, determined from the packet's exports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WireLayout {
    /// Offset before vertical scaling, custom sniper flag last.
    Current,
    /// Vertical scaling before offset, custom sniper flag first.
    Legacy,
    /// Legacy order plus five touch-highlight leaves per line profile.
    Touch,
}

impl WireLayout {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "12.11+",
            Self::Legacy => "11.11-12.10",
            Self::Touch => "11.06-11.10",
        }
    }

    const fn stride(self) -> usize {
        match self {
            Self::Touch => 52,
            _ => 47,
        }
    }

    pub const fn leaf_count(self) -> usize {
        3 * self.stride() + SNIPER.len() + FLAGS.len()
    }

    fn leaf(self, position: usize) -> Option<&'static Leaf> {
        let stride = self.stride();
        if let Some(profile) = PROFILES.get(position / stride) {
            // Use the long heading internally. In later builds the five
            // touch fields immediately before bFixMinErrorAcrossWeapons vanish.
            let mut index = position % stride;
            if self != Self::Touch && index >= 22 {
                index += 5;
            }
            if let Some(leaf) = profile.heading.get(index) {
                return Some(leaf);
            }
            let arm = index - profile.heading.len();
            let mut offset = arm % 12;
            if self != Self::Current && matches!(offset, 3 | 4) {
                offset = 7 - offset;
            }
            return Some(&profile.sections[arm / 12][offset]);
        }
        let tail = position - 3 * stride;
        if tail >= SNIPER.len() {
            return FLAGS.get(tail - SNIPER.len());
        }
        let index = match (self, tail) {
            (Self::Current, _) => tail,
            (_, 8) => 11,
            (_, 9..=11) => tail - 1,
            _ => tail,
        };
        Some(&SNIPER[index])
    }

    fn candidate(self, anchor: &NetFieldExport) -> Option<usize> {
        let handle = anchor.handle as usize;
        let offset = match anchor.name.as_str() {
            "AFKDetectionComponent" => return handle.checked_add(1),
            "SpawnedCharacter" => self.leaf_count(),
            name => {
                let index = FLAGS.iter().position(|leaf| leaf.name == name)?;
                self.leaf_count() - FLAGS.len() + index
            }
        };
        handle.checked_sub(offset)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Block {
    pub layout: WireLayout,
    pub unmatched: u32,
    start: usize,
}

impl Block {
    /// Try only anchored starts. A hole says nothing about the ordering.
    /// Prefer more exact names, fewer mismatches, then the earlier start.
    /// Current wins an exact tie with legacy.
    pub fn locate(group: &NetFieldExportGroup) -> Option<Self> {
        let mut best = None;
        for layout in [WireLayout::Current, WireLayout::Legacy, WireLayout::Touch] {
            let mut previous = None;
            for field in group.populated_fields() {
                let Some(start) = layout.candidate(field) else {
                    continue;
                };
                if previous.replace(start) == Some(start) {
                    continue;
                }
                let mut matched = 0;
                let mut unmatched = 0;
                for (position, export) in group
                    .fields
                    .iter()
                    .skip(start)
                    .take(layout.leaf_count())
                    .enumerate()
                {
                    let Some(export) = export else { continue };
                    if layout
                        .leaf(position)
                        .is_some_and(|leaf| leaf.matches(export))
                    {
                        matched += 1;
                    } else {
                        unmatched += 1;
                    }
                }
                let score = (matched, Reverse(unmatched), Reverse(start));
                if matched >= 4 && best.as_ref().is_none_or(|(prior, _)| score > *prior) {
                    best = Some((
                        score,
                        Self {
                            layout,
                            start,
                            unmatched,
                        },
                    ));
                }
            }
        }
        best.map(|(_, block)| block)
    }

    pub fn leaf(self, handle: u32) -> Option<&'static Leaf> {
        self.layout.leaf((handle as usize).checked_sub(self.start)?)
    }
}

pub(super) struct Leaf {
    name: &'static str,
    checksum: u32,
    target: fn(&mut CrosshairSettings) -> Target<'_>,
}

enum Target<'a> {
    Byte(&'a mut u8),
    Bool(&'a mut bool),
    Float(&'a mut f32),
    FString(&'a mut String),
}

impl Leaf {
    fn matches(&self, export: &NetFieldExport) -> bool {
        // Some sparse tables carry only names. A present checksum also
        // distinguishes identically named fields of different sections.
        export.name == self.name
            && (export.compatible_checksum == 0 || export.compatible_checksum == self.checksum)
    }

    pub fn apply(
        &self,
        settings: &mut CrosshairSettings,
        row: &FieldRecord,
        group: &NetFieldExportGroup,
    ) -> Option<()> {
        let export = group.get_field(row.handle)?;
        if !self.matches(export)
            || row.field_name.as_deref() != Some(self.name)
            || row.compatible_checksum != Some(export.compatible_checksum)
        {
            return None;
        }
        // Some channels and flags have no overlay. Always decode the raw
        // window first, and require any existing typed value to agree.
        let raw = row.raw_bits.as_deref()?;
        if !is_zero_padded(raw, row.bit_count) {
            return None;
        }
        let typed = !row.value.is_none();
        match ((self.target)(settings), row.bit_count) {
            (Target::Byte(v), 8) => {
                if typed && row.value_i64() != Some(raw[0].into()) {
                    return None;
                }
                *v = raw[0];
            }
            (Target::Bool(v), 1) => {
                let value = raw[0] != 0;
                if typed && row.value_bool() != Some(value) {
                    return None;
                }
                *v = value;
            }
            (Target::Float(v), 32) => {
                let value = f32::from_le_bytes(raw.try_into().ok()?);
                if !value.is_finite() || typed && row.value_f64() != Some(value.into()) {
                    return None;
                }
                *v = value;
            }
            (Target::FString(v), bits) => {
                let mut cursor = Cursor::with_bit_len(raw, bits.into()).ok()?;
                let value = cursor.read_terminated_fstring(65_536).ok()?;
                if !cursor.at_end()
                    || value.contains('\0')
                    || typed && row.value_str() != Some(&value)
                {
                    return None;
                }
                *v = value;
            }
            _ => return None,
        }
        Some(())
    }
}

const fn property(parent: u32, name: &str, ty: &str) -> u32 {
    property_checksum(name, ty, parent).expect("static property name and type")
}

const fn checksum(parent: u32, name: &str, ty: FieldType) -> u32 {
    match ty {
        FieldType::Byte => enum_checksum(name, "uint8", parent, 8).expect("static color channel"),
        FieldType::Bool => property(parent, name, "bool"),
        FieldType::Float => property(parent, name, "float"),
        FieldType::FString => property(parent, name, "FString"),
        _ => unreachable!(),
    }
}

const ROOT: u32 = property(0, "CrosshairSettings", "FCrosshairSettings");

macro_rules! leaf {
    ($parent:expr, $name:literal, $kind:ident, $($field:ident).+) => {
        Leaf {
            name: $name,
            checksum: checksum($parent, $name, FieldType::$kind),
            target: |s| Target::$kind(&mut s.$($field).+),
        }
    };
}

struct Profile {
    heading: [Leaf; 28],
    sections: [[Leaf; 12]; 2],
}

macro_rules! section {
    ($profile:ident, $parent:expr, $name:literal, $lines:ident) => {{
        let p = property($parent, $name, "FLineCrosshairSectionSettings");
        [
            leaf!(p, "LineThickness", Float, $profile.$lines.line_thickness),
            leaf!(p, "LineLength", Float, $profile.$lines.line_length),
            leaf!(
                p,
                "LineLengthVertical",
                Float,
                $profile.$lines.line_length_vertical
            ),
            leaf!(p, "LineOffset", Float, $profile.$lines.line_offset),
            leaf!(
                p,
                "bAllowVertScaling",
                Bool,
                $profile.$lines.allow_vert_scaling
            ),
            leaf!(
                p,
                "bShowMovementError",
                Bool,
                $profile.$lines.show_movement_error
            ),
            leaf!(
                p,
                "bShowShootingError",
                Bool,
                $profile.$lines.show_shooting_error
            ),
            leaf!(p, "bShowMinError", Bool, $profile.$lines.show_min_error),
            leaf!(p, "Opacity", Float, $profile.$lines.opacity),
            leaf!(p, "bShowLines", Bool, $profile.$lines.show_lines),
            leaf!(
                p,
                "FiringErrorScale",
                Float,
                $profile.$lines.firing_error_scale
            ),
            leaf!(
                p,
                "MovementErrorScale",
                Float,
                $profile.$lines.movement_error_scale
            ),
        ]
    }};
}

macro_rules! profile {
    ($name:literal, $part:ident) => {{
        let p = property(ROOT, $name, "FLineCrosshairSettings");
        let color = property(p, "Color", "FColor");
        let custom = property(p, "ColorCustom", "FColor");
        let outline = property(p, "OutlineColor", "FColor");
        let touch = property(p, "TouchCrosshairHighlightColor", "FColor");
        Profile {
            heading: [
                leaf!(color, "B", Byte, $part.color.b),
                leaf!(color, "G", Byte, $part.color.g),
                leaf!(color, "R", Byte, $part.color.r),
                leaf!(color, "A", Byte, $part.color.a),
                leaf!(custom, "B", Byte, $part.color_custom.b),
                leaf!(custom, "G", Byte, $part.color_custom.g),
                leaf!(custom, "R", Byte, $part.color_custom.r),
                leaf!(custom, "A", Byte, $part.color_custom.a),
                leaf!(p, "bUseCustomColor", Bool, $part.use_custom_color),
                leaf!(p, "bHasOutline", Bool, $part.has_outline),
                leaf!(p, "OutlineThickness", Float, $part.outline_thickness),
                leaf!(outline, "B", Byte, $part.outline_color.b),
                leaf!(outline, "G", Byte, $part.outline_color.g),
                leaf!(outline, "R", Byte, $part.outline_color.r),
                leaf!(outline, "A", Byte, $part.outline_color.a),
                leaf!(p, "OutlineOpacity", Float, $part.outline_opacity),
                leaf!(p, "CenterDotSize", Float, $part.center_dot_size),
                leaf!(p, "CenterDotOpacity", Float, $part.center_dot_opacity),
                leaf!(p, "bDisplayCenterDot", Bool, $part.display_center_dot),
                leaf!(
                    p,
                    "bFadeCrosshairWithFiringError",
                    Bool,
                    $part.fade_crosshair_with_firing_error
                ),
                leaf!(
                    p,
                    "bShowSpectatedPlayerCrosshair",
                    Bool,
                    $part.show_spectated_player_crosshair
                ),
                leaf!(p, "bHideCrosshair", Bool, $part.hide_crosshair),
                leaf!(
                    p,
                    "bTouchCrosshairHighlightEnabled",
                    Bool,
                    $part.touch_crosshair_highlight_enabled
                ),
                leaf!(touch, "B", Byte, $part.touch_crosshair_highlight_color.b),
                leaf!(touch, "G", Byte, $part.touch_crosshair_highlight_color.g),
                leaf!(touch, "R", Byte, $part.touch_crosshair_highlight_color.r),
                leaf!(touch, "A", Byte, $part.touch_crosshair_highlight_color.a),
                leaf!(
                    p,
                    "bFixMinErrorAcrossWeapons",
                    Bool,
                    $part.fix_min_error_across_weapons
                ),
            ],
            sections: [
                section!($part, p, "InnerLines", inner_lines),
                section!($part, p, "OuterLines", outer_lines),
            ],
        }
    }};
}

static PROFILES: [Profile; 3] = [
    profile!("Primary", primary),
    profile!("ADS", ads),
    profile!("FocusMode", focus_mode),
];

static SNIPER: [Leaf; 12] = {
    let p = property(ROOT, "Sniper", "FSniperCrosshairSettings");
    let color = property(p, "CenterDotColor", "FColor");
    let custom = property(p, "CenterDotColorCustom", "FColor");
    [
        leaf!(color, "B", Byte, sniper.center_dot_color.b),
        leaf!(color, "G", Byte, sniper.center_dot_color.g),
        leaf!(color, "R", Byte, sniper.center_dot_color.r),
        leaf!(color, "A", Byte, sniper.center_dot_color.a),
        leaf!(custom, "B", Byte, sniper.center_dot_color_custom.b),
        leaf!(custom, "G", Byte, sniper.center_dot_color_custom.g),
        leaf!(custom, "R", Byte, sniper.center_dot_color_custom.r),
        leaf!(custom, "A", Byte, sniper.center_dot_color_custom.a),
        leaf!(p, "CenterDotSize", Float, sniper.center_dot_size),
        leaf!(p, "CenterDotOpacity", Float, sniper.center_dot_opacity),
        leaf!(p, "bDisplayCenterDot", Bool, sniper.display_center_dot),
        leaf!(
            p,
            "bUseCustomCenterDotColor",
            Bool,
            sniper.use_custom_center_dot_color
        ),
    ]
};

static FLAGS: [Leaf; 6] = [
    leaf!(
        ROOT,
        "bUsePrimaryCrosshairForADS",
        Bool,
        use_primary_crosshair_for_ads
    ),
    leaf!(
        ROOT,
        "bUsePrimaryCrosshairForFocusMode",
        Bool,
        use_primary_crosshair_for_focus_mode
    ),
    leaf!(
        ROOT,
        "bUseCustomCrosshairOnAllPrimary",
        Bool,
        use_custom_crosshair_on_all_primary
    ),
    leaf!(ROOT, "bUseAdvancedOptions", Bool, use_advanced_options),
    leaf!(ROOT, "bScaleToResolution", Bool, scale_to_resolution),
    leaf!(ROOT, "ProfileName", FString, profile_name),
];
