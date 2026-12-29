//! The ClassNetCache RPC payload walker. A ClassNetCache block carries function
//! calls, each payload a sub-archive in the RepLayout `FunctionParameters`
//! grammar; walking it turns one opaque blob into one row per named parameter
//! (their share of all rows: docs/PERFORMANCE_NOTES.md#rpc-parameter-walking).

use std::sync::Arc;

use smallvec::{SmallVec, smallvec};
use vrf_bitio::BitReader;
use vrf_decode::{
    ArrayDecodeStats, ArrayFieldSchema, DecodeErrorKind, DecodedValue, EffectArrayKind,
    EffectBlobError, FieldType, FlattenedField, LIFE_CHANGE_BY_SECTION_SCHEMA,
    LIFE_CHANGE_DAMAGE_SCHEMA, LIFE_CHANGE_DAMAGE_SCHEMA_1310, LIFE_CHANGE_SECTION_SCHEMA,
    LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310, apply_overlay_resolved, decode_effect_blob_json,
    validate_effect_blob_reader,
};
use vrf_schema::{NetFieldExportGroup, NetGuidCache};

use crate::groups::{
    BOMB_STATE_CNC, DOWNED_BASE, DOWNED_POINT, SWIFT_STATE_CNC, TEMPORARY_BASE, TEMPORARY_POINT,
};
use vrf_export::FieldValue;

use super::field_names::ParamInfo;
use super::measured_routes::RouteSource;
use super::{ChannelState, ExportSink, ExportStats, FieldValues, MeasuredArrayRoute};

/// Replay-local memo of successful small effect arrays. The wire bytes repeat
/// for float and object parameters. Vectors are almost always distinct. A
/// short sparse array can still produce a long JSON string, so cap the
/// payload and result independently (68 KiB of key and value bytes total).
/// Store common keys inline. Longer keys still use their complete byte slice.
#[derive(Default, Debug, Clone)]
pub(super) struct EffectMemo(vrf_schema::FxHashMap<SmallVec<[u8; 64]>, CachedEffect>);

#[derive(Debug, Clone)]
struct CachedEffect {
    kind: EffectArrayKind,
    bits: u32,
    // A validation hit has no display text. An export hit can serve both.
    json: Option<String>,
}

impl EffectMemo {
    const MAX_ENTRIES: usize = 256;
    const MAX_PAYLOAD_BYTES: usize = 80;
    const MAX_JSON_BYTES: usize = 192;

    fn lookup(&self, kind: EffectArrayKind, raw: &[u8], bits: u32) -> Option<&CachedEffect> {
        // A byte comparison alone would treat padding as payload.
        self.0
            .get(raw)
            .filter(|hit| hit.kind == kind && hit.bits == bits)
    }

    fn remember(&mut self, raw: &[u8], value: CachedEffect) {
        if self.0.len() >= Self::MAX_ENTRIES {
            self.0.clear();
        }
        self.0.insert(SmallVec::from_slice(raw), value);
    }

    fn decode(
        &mut self,
        payloads: &mut PayloadPool,
        kind: EffectArrayKind,
        raw: &[u8],
        bits: u32,
    ) -> Result<String, EffectBlobError> {
        if kind == EffectArrayKind::Vector || raw.len() > Self::MAX_PAYLOAD_BYTES {
            return decode_effect_blob_json(kind, raw, bits);
        }
        if let Some(json) = self
            .lookup(kind, raw, bits)
            .and_then(|hit| hit.json.as_ref())
        {
            let mut text = payloads.text[json.len() / TEXT_BUCKET_BYTES]
                .pop()
                .unwrap_or_default();
            text.clone_from(json);
            return Ok(text);
        }
        let json = decode_effect_blob_json(kind, raw, bits)?;
        if json.len() <= Self::MAX_JSON_BYTES {
            self.remember(
                raw,
                CachedEffect {
                    kind,
                    bits,
                    json: Some(json.clone()),
                },
            );
        }
        Ok(json)
    }

    fn validate(
        &mut self,
        kind: EffectArrayKind,
        reader: BitReader<'_>,
    ) -> Result<(), EffectBlobError> {
        let remaining = reader.bits_remaining();
        if kind == EffectArrayKind::Vector || remaining > (Self::MAX_PAYLOAD_BYTES * 8) as u64 {
            return validate_effect_blob_reader(kind, reader);
        }
        let bits = remaining as u32;
        let mut key = [0; Self::MAX_PAYLOAD_BYTES];
        let raw = &mut key[..(bits as usize).div_ceil(8)];
        reader.clone().copy_bits_to(raw, remaining)?;
        if self.lookup(kind, raw, bits).is_none() {
            validate_effect_blob_reader(kind, reader)?;
            self.remember(
                raw,
                CachedEffect {
                    kind,
                    bits,
                    json: None,
                },
            );
        }
        Ok(())
    }
}

/// The map-click and projectile-path RPCs whose array parameters are expanded.
const MAP_CLICK_FUNCTION: &str = "MulticastRespondToValidMapClick";
const MAP_CLICK_GROUP: &str =
    "/Script/ShooterGame.MapTargetingStateComponent:MulticastRespondToValidMapClick";
const PROJECTILE_PATH_FUNCTION: &str = "MulticastSetPath";
const PROJECTILE_PATH_BLOCK_GROUP: &str =
    "/Script/ShooterGame.PrecalculatedProjectileMovementComponent_ClassNetCache";
/// The spike-alarm RPC whose `SpottedCharactersOnDeath` struct array is expanded.
const ALARM_FUNCTION: &str = "SoundTheAlarm";

/// Which life-change struct array an RPC parameter is, before the branch picks
/// its member layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum LifeChangeKind {
    TemporaryDeathPoint,
    Damage,
    Section,
    BySection,
}

impl LifeChangeKind {
    /// The schema this array decodes with on a replay whose layout family is
    /// `release_1310_layouts`, if it is admitted there.
    fn schema(self, release_1310_layouts: bool) -> Option<&'static ArrayFieldSchema> {
        match (self, release_1310_layouts) {
            (Self::TemporaryDeathPoint, true) => {
                Some(&LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310)
            }
            // Earlier temporary-death routes remain raw.
            (Self::TemporaryDeathPoint, false) => None,
            (Self::Damage, true) => Some(&LIFE_CHANGE_DAMAGE_SCHEMA_1310),
            (Self::Damage, false) => Some(&LIFE_CHANGE_DAMAGE_SCHEMA),
            (Self::Section, _) => Some(&LIFE_CHANGE_SECTION_SCHEMA),
            (Self::BySection, _) => Some(&LIFE_CHANGE_BY_SECTION_SCHEMA),
        }
    }
}

/// Check the actual RPC declaration group, the parent slot and all four
/// member slots. Damage Base and Point have the same labels at the same
/// offsets, but distinct property checksums.
pub(crate) fn declares_life_change(
    group: &NetFieldExportGroup,
    schema: &ArrayFieldSchema,
    parent: u32,
) -> bool {
    const POINT: [u32; 5] = [314962236, 1435614478, 3234979, 3709621854, 3155865075];
    const BASE: [u32; 5] = [771135212, 1477578271, 1537455328, 4098809706, 3883502598];
    const SECTION: [u32; 5] = [785272984, 1916404200, 2548634715, 1295195562, 68895389];
    const HEAL: [u32; 5] = [163390906, 432306714, 1180204994, 3211876783, 2136162893];
    let checksums = match group.path.as_str() {
        "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Point" => POINT,
        "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base" => BASE,
        "/Script/ShooterGame.DamageableComponent:MulticastSectionLifeChange" => SECTION,
        "/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal"
        | "/Script/ShooterGame.DamageableComponent:MulticastNotifyOverhealDecay" => HEAL,
        TEMPORARY_POINT | DOWNED_POINT => {
            [1586954979, 2985638132, 2384793873, 1890135745, 592661714]
        }
        TEMPORARY_BASE | DOWNED_BASE => {
            [3810534704, 3104845624, 3993067715, 3252486140, 3294617829]
        }
        _ => return false,
    };
    schema.field_names.len() == 4
        && schema.field_names[0].0.checked_sub(1) == Some(parent)
        && group
            .get_field(parent)
            .is_some_and(|field| field.compatible_checksum == checksums[0])
        && schema
            .field_names
            .iter()
            .zip(&checksums[1..])
            .all(|(&(handle, name), &crc)| {
                group
                    .get_field(handle)
                    .is_some_and(|field| field.name == name && field.compatible_checksum == crc)
            })
}

/// Every additive pass's verdict on one RPC parameter, a pure function of the
/// function, the parameter's name, handle and declared checksum and the
/// parameter group, so the memo computes it once per parameter. Checks that read
/// live cache state or the block's group stay at the use site.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ParamRoute {
    life_change: Option<LifeChangeKind>,
    effect: Option<EffectArrayKind>,
    /// The map-click world-location array's declared identity, before the
    /// group's member declaration is read.
    targeting: bool,
    /// The projectile path's declared identity, before the block's group and
    /// the branch are checked.
    projectile_path: bool,
    /// The alarm RPC's spotted-character array's declared identity, before the
    /// group's two member declarations and the branch are checked.
    spotted_characters: bool,
}

impl ParamRoute {
    /// Array routes need a copied window for their child decoders, even
    /// when the caller retains only counters. Effects only fill the parent.
    fn has_children(self) -> bool {
        self.life_change.is_some()
            || self.targeting
            || self.projectile_path
            || self.spotted_characters
    }

    pub(super) fn classify(
        function: &str,
        param_name: Option<&str>,
        param_handle: u32,
        param_checksum: Option<u32>,
        param_group_path: Option<&str>,
    ) -> Self {
        let measured = param_group_path.zip(param_name).and_then(|(group, name)| {
            MeasuredArrayRoute::lookup(RouteSource::Rpc, group, name, param_checksum)
        });
        Self {
            life_change: life_change_kind_for_param(function, param_name),
            effect: param_name.and_then(EffectArrayKind::from_param_name),
            targeting: function == MAP_CLICK_FUNCTION
                && param_handle == 0
                && param_name == Some("WorldLocation")
                && param_checksum == Some(2_052_180_909)
                && param_group_path == Some(MAP_CLICK_GROUP),
            projectile_path: measured == Some(MeasuredArrayRoute::NetworkedProjectilePath)
                && function == PROJECTILE_PATH_FUNCTION
                && param_handle == 0,
            spotted_characters: measured == Some(MeasuredArrayRoute::SpottedCharactersOnDeath)
                && function == ALARM_FUNCTION
                && param_handle == 0,
        }
    }
}

/// What every parameter of one RPC call shares.
struct RpcCall<'a> {
    /// The handle the call's rows carry.
    handle: u32,
    function: &'a Arc<str>,
    /// The declared parameter group, else the block's group: the path the field
    /// names, the overlay and the error report key on.
    group: Arc<str>,
    /// Whether `group` is the parameter group, not the block's stand-in.
    grouped: bool,
}

/// One step of the `FunctionParameters` grammar.
enum ParamStep<'r> {
    Param {
        handle: u32,
        bit_count: u32,
        payload: BitReader<'r>,
    },
    /// The stream's end, the alignment bit or the zero handle, with the bits
    /// left after that terminator.
    End { suffix_bits: u64 },
    /// An unreadable header, or a payload declared longer than what remains.
    Truncated,
}

fn next_param<'r>(reader: &mut BitReader<'r>) -> ParamStep<'r> {
    if reader.at_end() {
        return ParamStep::End { suffix_bits: 0 };
    }
    if reader.bits_remaining() == 1 {
        let _ = reader.read_bit();
        return ParamStep::End { suffix_bits: 0 };
    }
    let Ok(header) = reader.read_packed_field_header() else {
        return ParamStep::Truncated;
    };
    let Some((handle, bit_count)) = header else {
        let suffix_bits = reader.bits_remaining();
        return ParamStep::End { suffix_bits };
    };
    // Fails when more bits are declared than remain.
    match reader.sub_reader(u64::from(bit_count)) {
        Ok(payload) => ParamStep::Param {
            handle,
            bit_count,
            payload,
        },
        Err(_) => ParamStep::Truncated,
    }
}

/// A raw row only invalidates earlier parameter rows if this invocation
/// could have emitted one. Missing bytes in a caller-supplied nonempty
/// payload leave that possible, so keep the conservative refusal.
pub(crate) fn may_follow_rpc_params(field: &vrf_export::FieldRecord) -> bool {
    let Some(raw) = field.raw_bits.as_deref() else {
        return field.bit_count != 0;
    };
    let Ok(mut reader) = BitReader::with_bit_len(raw, field.bit_count.into()) else {
        return true;
    };
    reader.read_bit().is_ok() && matches!(next_param(&mut reader), ParamStep::Param { .. })
}

/// One parameter's identity, from one schema walk.
struct ResolvedParam {
    info: ParamInfo,
    /// The declared `compatible_checksum`, the overlay's last resort.
    checksum: Option<u32>,
    /// Whether the replay declares the name, rather than `_h{N}` standing in.
    named: bool,
}

impl ResolvedParam {
    /// The declared name, not the qualified text, keys the overlay: the
    /// synthesized `{func}._h{N}` is no wire-declared name, and passed as one it
    /// would trip `resolve_in_group`'s conflict guard against its own
    /// placeholder, refusing the handle fallback that guard exists to allow.
    fn name(&self, function: &str) -> Option<&str> {
        self.named
            .then(|| &self.info.qualified[function.len() + 1..])
    }
}

impl ExportStats {
    /// Effect arrays use the overlay's error channel, including when the
    /// original field had no type. Diagnostics and export count them alike.
    fn record_effect<T>(
        &mut self,
        result: Result<T, EffectBlobError>,
        group: &str,
        field: &str,
        bits: u32,
    ) -> Option<T> {
        match result {
            Ok(value) => {
                self.effect_blobs_decoded += 1;
                Some(value)
            }
            Err(err) => {
                self.overlay.decoded_err += 1;
                self.overlay.error_report.record(
                    group,
                    field,
                    FieldType::Raw,
                    bits,
                    effect_error_kind(&err),
                );
                None
            }
        }
    }
}

impl ExportSink<'_> {
    /// Walk an RPC as a RepLayout parameter stream. Name parameters from the
    /// group [`Self::compute_rpc_param_group_path`] finds, using `{func}._h{N}`
    /// for parameters without a declared name.
    ///
    /// The `FunctionParameters` grammar allows one trailing alignment bit.
    /// ```text
    ///   propertyChecksum : 1 bit (ignored)
    ///   loop:
    ///     encodedHandle  : IntPacked
    ///     [if 0 -> break]
    ///     handle = encodedHandle - 1
    ///     payloadBits    : IntPacked
    ///     fieldPayload   : sub-reader of payloadBits bits
    /// ```
    ///
    /// An unreadable header or payload length overrun increments `truncated_rpcs`.
    /// With no complete parameter, return the untouched reader for the raw
    /// fallback. Otherwise keep the parameters and return `Ok`. More than one
    /// bit after a terminator adds the full suffix to `rpc_suffix_bits_dropped`.
    /// In row capture mode, both this suffix and a truncated walk cause the
    /// reader to preserve the entire RPC alongside any complete parameters.
    pub(super) fn try_parse_rpc_params_retaining<'r>(
        &mut self,
        rpc_handle: u32,
        reader: BitReader<'r>,
        function_name: Option<&Arc<str>>,
    ) -> Result<(), BitReader<'r>> {
        let Some(func_name) = function_name else {
            return Err(reader);
        };
        let whole_reader = reader;
        let Ok(whole_bit_count) = u32::try_from(whole_reader.bits_remaining()) else {
            return Err(whole_reader);
        };

        let param_group = self.find_rpc_param_group_path(rpc_handle, func_name);
        let mut rpc_reader = whole_reader.clone();

        if rpc_reader.read_bit().is_err() {
            return Err(whole_reader);
        }
        self.stats.rpc_param_walks += 1;

        let call = RpcCall {
            handle: rpc_handle,
            function: func_name,
            grouped: param_group.is_some(),
            group: param_group.unwrap_or_else(|| Arc::clone(&self.current_group_path)),
        };
        let mut emitted_any = false;
        // Set only on a malformed header or payload, never on the normal exits
        // (end of stream, alignment bit, zero-handle terminator).
        let mut truncated = false;
        let mut unexplained_suffix = false;

        loop {
            match next_param(&mut rpc_reader) {
                ParamStep::Param {
                    handle,
                    bit_count,
                    payload,
                } => {
                    self.emit_rpc_param(&call, handle, bit_count, payload);
                    emitted_any = true;
                }
                ParamStep::End { suffix_bits } => {
                    // "No more parameters": one trailing alignment bit is
                    // grammar, anything more is a suffix this walk cannot
                    // explain, counted (not rejected; see
                    // `ExportStats::rpc_suffix_bits_dropped`).
                    if suffix_bits > 1 {
                        self.stats.rpc_suffix_bits_dropped = self
                            .stats
                            .rpc_suffix_bits_dropped
                            .saturating_add(suffix_bits);
                        unexplained_suffix = true;
                    }
                    break;
                }
                ParamStep::Truncated => {
                    truncated = true;
                    break;
                }
            }
        }

        if truncated {
            self.stats.truncated_rpcs = self.stats.truncated_rpcs.saturating_add(1);
        }

        if !emitted_any {
            return Err(whole_reader);
        }

        // Emitted parameter rows cannot stand in for bits the walk did not
        // explain, and they suppress the caller's raw fallback, so add the
        // whole payload as one more row; the typed rows stay.
        if truncated || unexplained_suffix {
            self.push_field(|_| FieldValues {
                handle: rpc_handle,
                field_name: Some(Arc::clone(func_name)),
                bit_count: whole_bit_count,
                raw_bits: copy_raw_bits(whole_reader, whole_bit_count),
                ..FieldValues::default()
            });
        }

        Ok(())
    }

    /// One parameter: its array's child rows first, then its own row. A
    /// stats-only walk with nothing to expand counts the same and pushes no row.
    fn emit_rpc_param(
        &mut self,
        call: &RpcCall<'_>,
        handle: u32,
        bit_count: u32,
        payload: BitReader<'_>,
    ) {
        let param = self.resolve_rpc_param(call, handle);
        let route = param.info.route;
        // No child rows need these bits. A typed overlay takes priority over
        // the effect pass, so keep that case on the full path.
        if !self.mode.retain_rows()
            && !route.has_children()
            && (route.effect.is_none() || !param.info.overlay.is_typed())
        {
            self.check_rpc_param(call, &param, bit_count, payload);
            return;
        }
        let raw_bits = self.records.payloads.copy(payload, bit_count);
        let value = self.decode_rpc_param(call, &param, raw_bits.as_deref(), bit_count);
        if let Some(raw) = raw_bits.as_deref() {
            self.emit_rpc_param_children(
                call,
                handle,
                route,
                &param.info.qualified,
                raw,
                bit_count,
            );
        }
        let ResolvedParam { info, checksum, .. } = param;
        self.push_field(|_| FieldValues {
            handle: call.handle,
            field_name: Some(info.qualified),
            compatible_checksum: checksum,
            bit_count,
            raw_bits,
            value,
        });
        if let Some(wire) = &mut self.records.wire {
            if self.schema_error.is_none() {
                wire.rpc(self.cache, &self.records.fields, &call.group, handle);
            }
        }
    }

    /// The parameter at `handle` of `call`, named "Function.Param", or
    /// "Function._h{N}" unnamed: a dot, because group paths already use ':' and
    /// downstream splits on the first '.'.
    fn resolve_rpc_param(&mut self, call: &RpcCall<'_>, handle: u32) -> ResolvedParam {
        let ChannelState {
            field_names, names, ..
        } = &mut *self.channel_state;
        let entry = field_names.group(self.cache, &call.group);
        let export = call
            .grouped
            .then(|| {
                entry
                    .group_index()
                    .and_then(|i| self.cache.groups().get(i))
                    .and_then(|g| g.get_field(handle))
            })
            .flatten();
        let name = export.map(|f| f.name.as_str());
        let checksum = export.map(|f| f.compatible_checksum);
        let info = entry.param(names, handle, call.function, name, checksum, call.grouped);
        ResolvedParam {
            info,
            checksum,
            named: name.is_some(),
        }
    }

    /// The stats-only walk of a parameter nothing else consumes: the same
    /// counters, with no copy and no row.
    fn check_rpc_param(
        &mut self,
        call: &RpcCall<'_>,
        param: &ResolvedParam,
        bit_count: u32,
        payload: BitReader<'_>,
    ) {
        self.stats.check_plain_field(
            param.info.overlay,
            &call.group,
            param.name(call.function),
            payload.clone(),
            bit_count,
        );
        // copy_raw_bits supplies no payload for a zero-bit field.
        if let Some(kind) = param.info.route.effect.filter(|_| bit_count != 0) {
            self.stats.record_effect(
                self.channel_state.effects.validate(kind, payload),
                &call.group,
                &param.info.qualified,
                bit_count,
            );
        }
    }

    /// The parameter row's typed value: the overlay's, else the JSON of an
    /// `EffectContainer` array.
    fn decode_rpc_param(
        &mut self,
        call: &RpcCall<'_>,
        param: &ResolvedParam,
        raw_bits: Option<&[u8]>,
        bit_count: u32,
    ) -> FieldValue {
        let (value_i64, value_f64, value_bool, mut value_str) = apply_overlay_resolved(
            param.info.overlay,
            &call.group,
            param.name(call.function),
            raw_bits,
            bit_count,
            &mut self.stats.overlay,
        )
        .map(|result| result.into_columns())
        .unwrap_or_default();

        // Additive pass: an EffectContainer array the overlay left untyped
        // becomes a JSON `value_str`, `raw_bits` kept. A declared type that
        // decoded outranks this name-driven decode. The match is on the
        // parameter name: a `_h{N}` handle does not identify the element type.
        if value_i64.is_none() && value_f64.is_none() && value_bool.is_none() && value_str.is_none()
        {
            if let (Some(kind), Some(raw)) = (param.info.route.effect, raw_bits) {
                // `bit_count`, not `raw.len() * 8`: the padding is not data.
                value_str = self.stats.record_effect(
                    self.channel_state.effects.decode(
                        &mut self.records.payloads,
                        kind,
                        raw,
                        bit_count,
                    ),
                    &call.group,
                    &param.info.qualified,
                    bit_count,
                );
            }
        }
        FieldValue::from_columns((value_i64, value_f64, value_bool, value_str))
    }

    /// The rows a routed array parameter adds ahead of its own. Each needs its
    /// measured identity (`route`) plus the live declarations and block group
    /// read here; anything else stays a raw parent.
    fn emit_rpc_param_children(
        &mut self,
        call: &RpcCall<'_>,
        param_handle: u32,
        route: ParamRoute,
        prefix: &str,
        raw: &[u8],
        bit_count: u32,
    ) {
        // The life-change arrays, outside the value gate on purpose. That gate
        // ranks decodes of the same bits; this pass only adds rows, so typing
        // the parent one day must not stop the children.
        let release_1310 = self.release_1310_layouts();
        if let Some(schema) = route.life_change.and_then(|kind| kind.schema(release_1310)) {
            if self
                .declared_group(call)
                .is_some_and(|group| declares_life_change(group, schema, param_handle))
            {
                self.emit_life_change_array(schema, prefix, call.handle, raw, bit_count);
            } else {
                self.stats.array_leaf_refusals += 1;
                self.stats.array_leaf_decode_errors += 1;
            }
        }

        // The multi-click RPC's flat array of 192-bit world locations. Every
        // identity is the replay's declaration, so a lookalike stays raw.
        if route.targeting && self.declares_map_click_member(call) {
            self.stats.targeting_world_locations_decoded += self.emit_exact_array_leaves(
                prefix,
                call.handle,
                (raw, bit_count),
                MAP_CLICK_MEMBERS,
            );
        }

        // The projectile path's element handles come from the PathPoint
        // descriptor (the replay's handles 1-3 are unrelated siblings), so
        // the route is scoped to the observed parent identity.
        let projectile_path_array = route.projectile_path
            && self.admits(MeasuredArrayRoute::NetworkedProjectilePath)
            && self.current_group_path.as_ref() == PROJECTILE_PATH_BLOCK_GROUP;
        if projectile_path_array {
            let emitted = self.emit_strict_array_leaves(
                prefix,
                call.handle,
                (raw, bit_count),
                PROJECTILE_PATH_MEMBERS,
            );
            *self
                .stats
                .route_children(MeasuredArrayRoute::NetworkedProjectilePath) += emitted;
        }

        // The function is declared on BombGameState and inherited by
        // Swiftplay's game state under the same parameter group.
        let spotted_characters_array = route.spotted_characters
            && self.admits(MeasuredArrayRoute::SpottedCharactersOnDeath)
            && (self.current_group_path.as_ref() == BOMB_STATE_CNC
                || self.current_group_path.as_ref() == SWIFT_STATE_CNC)
            && self.declares_spotted_members(call);
        if spotted_characters_array {
            let emitted = self.emit_strict_array_leaves(
                prefix,
                call.handle,
                (raw, bit_count),
                SPOTTED_CHARACTER_MEMBERS,
            );
            *self
                .stats
                .route_children(MeasuredArrayRoute::SpottedCharactersOnDeath) += emitted;
        }
    }

    /// The live declaration of `call`'s parameter group.
    fn declared_group(&self, call: &RpcCall<'_>) -> Option<&NetFieldExportGroup> {
        call.grouped
            .then(|| self.cache.get_group_by_path(&call.group))
            .flatten()
    }

    /// Whether the group declares the map click's one member as measured.
    fn declares_map_click_member(&self, call: &RpcCall<'_>) -> bool {
        self.declared_group(call)
            .and_then(|group| group.get_field(1))
            .is_some_and(|field| {
                field.name == "WorldLocation" && field.compatible_checksum == 3965480401
            })
    }

    /// Whether the group declares the alarm array's two members as measured:
    /// the character reference (handle 1) and its position (handle 2).
    fn declares_spotted_members(&self, call: &RpcCall<'_>) -> bool {
        self.declared_group(call).is_some_and(|group| {
            let declared = |handle, prefix: &str, checksum| {
                group.get_field(handle).is_some_and(|field| {
                    field.name.starts_with(prefix) && field.compatible_checksum == checksum
                })
            };
            declared(1, "SpottedCharacter_", 2_283_422_916)
                && declared(2, "CharacterPosition_", 18_986_202)
        })
    }

    /// Emit one row per member of a life-change array element; additive, the
    /// caller pushes the parent row either way. The rows carry `rpc_handle`, not
    /// the member's own handle: `tools/to_valplay_bundle.py` groups a call's
    /// parameters by `(packet, actor, group, handle)`, so member handles would
    /// split one call into several events.
    fn emit_life_change_array(
        &mut self,
        schema: &'static ArrayFieldSchema,
        prefix: &str,
        rpc_handle: u32,
        raw: &[u8],
        bit_count: u32,
    ) {
        self.with_array_decoders(|sink, arrays| {
            let mut walk = ArrayDecodeStats::default();
            let flattened = arrays.outer.decode_checked(
                raw,
                bit_count,
                Some(schema),
                &[],
                &mut walk,
                |member| {
                    let known = member.schema_name.is_some();
                    sink.stats.array_leaf_refusals += u64::from(!known);
                    known
                },
            );
            let Some(flattened) = sink.stats.accept_array(&walk, flattened) else {
                return;
            };
            for field in flattened {
                let value = match life_change_member_type(&field.path) {
                    Some(ft) => super::blobs::decode_leaf_with_stats(
                        ft,
                        field,
                        &mut sink.stats.array_leaf_decode_errors,
                        sink.mode.retain_rows(),
                    ),
                    None => FieldValue::None,
                };
                sink.push_child(rpc_handle, &[prefix, &field.path], field, value);
            }
        })
    }

    /// [`Self::emit_exact_array_leaves`] behind a strict preflight on the
    /// members' handles: a refused window counts one `array.errors` and pushes
    /// nothing.
    fn emit_strict_array_leaves(
        &mut self,
        prefix: &str,
        rpc_handle: u32,
        (raw, bit_count): (&[u8], u32),
        members: &[ExactMember<'_>],
    ) -> u64 {
        let handles: SmallVec<[u32; 4]> = members.iter().map(|member| member.0).collect();
        if !super::blobs::strict_nested_array_preflight(raw, bit_count, &handles) {
            self.stats.array.errors += 1;
            return 0;
        }
        self.emit_exact_array_leaves(prefix, rpc_handle, (raw, bit_count), members)
    }

    /// Emit an RPC struct array's leaves when every element holds exactly
    /// `members` (handle, widths, path suffix, type), else none: a walker
    /// diagnostic, a short element (the walker calls a missing member clean), an
    /// unexpected leaf, a duplicate path or a non-finite number keeps only the
    /// raw parent. A refused clean walk counts once in
    /// `array_leaf_decode_errors`. Returns the children pushed.
    fn emit_exact_array_leaves(
        &mut self,
        prefix: &str,
        rpc_handle: u32,
        (raw, bit_count): (&[u8], u32),
        members: &[ExactMember<'_>],
    ) -> u64 {
        // The walker's labels, indexed by handle.
        let mut declared: SmallVec<[Option<&str>; 4]> = SmallVec::new();
        for &(handle, _, suffix, _) in members {
            let index = handle as usize;
            declared.resize(declared.len().max(index + 1), None);
            declared[index] = suffix.strip_prefix('.');
        }
        self.with_array_decoders(|sink, arrays| {
            let mut isolated = ArrayDecodeStats::default();
            let flattened =
                arrays
                    .outer
                    .decode_checked(raw, bit_count, None, &declared, &mut isolated, |_| true);
            let Some(flattened) = sink.stats.accept_array(&isolated, flattened) else {
                return 0;
            };
            let Some(values) =
                exact_array_values(flattened, &isolated, members, sink.mode.retain_rows())
            else {
                let errors = &mut sink.stats.array_leaf_decode_errors;
                *errors = errors.saturating_add(1);
                return 0;
            };
            if sink.mode.retain_rows() {
                for (field, value) in flattened.iter().zip(values) {
                    sink.push_child(rpc_handle, &[prefix, &field.path], field, value);
                }
            } else {
                sink.stats.fields_emitted += isolated.fields_emitted;
            }
            isolated.fields_emitted
        })
    }

    /// [`Self::compute_rpc_param_group_path`], memoised on the block group's
    /// [`FieldNameMemo`](super::field_names::FieldNameMemo) entry under the RPC's
    /// handle and checked against its function name, so a hit hashes nothing.
    pub(super) fn find_rpc_param_group_path(
        &mut self,
        rpc_handle: u32,
        function_name: &Arc<str>,
    ) -> Option<Arc<str>> {
        let Self {
            cache,
            channel_state,
            current_group_path,
            ..
        } = self;
        let cache: &NetGuidCache = cache;
        let entry = channel_state.field_names.group(cache, current_group_path);
        entry.param_group(rpc_handle, function_name, || {
            Self::compute_rpc_param_group_path(
                cache,
                current_group_path,
                function_name,
                &mut channel_state.path_scratch,
                &mut channel_state.names,
            )
        })
    }

    /// The RPC's parameter group: `<class>:<function>` from the block's
    /// `_ClassNetCache` group when the class itself declares it (e.g.
    /// `DamageableComponent`), else the one declared group ending in
    /// `:<function>`, which covers inheritance (`Wushu_PC_C_ClassNetCache`'s
    /// `MulticastNotifyKilledEnemy` is declared as
    /// `ShooterCharacter:MulticastNotifyKilledEnemy`). Most of the 84 RPC
    /// parameter groups have a unique function name; an ambiguous one is `None`,
    /// and its parameters are named `{func}._h{N}`.
    fn compute_rpc_param_group_path(
        cache: &NetGuidCache,
        current_group_path: &str,
        function_name: &str,
        scratch: &mut String,
        names: &mut super::intern::NameInterner,
    ) -> Option<Arc<str>> {
        rpc_parameter_group(
            cache,
            current_group_path,
            function_name,
            scratch,
            |name, _| names.intern(name),
        )
    }
}

/// Keep the queried spelling for the row path, and the actual group for
/// packet-local lookups, even when the cache resolves a direct alias.
pub(crate) fn rpc_parameter_group<'a, T>(
    cache: &'a NetGuidCache,
    current_group_path: &str,
    function_name: &str,
    scratch: &mut String,
    select: impl FnOnce(&str, &'a NetFieldExportGroup) -> T,
) -> Option<T> {
    if let Some(base) = current_group_path.strip_suffix(vrf_schema::CLASS_NET_CACHE_SUFFIX) {
        let candidate = super::paths::joined_path(scratch, [base, ":", function_name]);
        if let Some(group) = cache.get_group_by_path(&candidate) {
            return Some(select(&candidate, group));
        }
    }

    // Most groups have no colon here. Test that byte before comparing
    // the whole function name, even when the name itself contains ':'.
    let width = function_name.len() + 1;
    let mut matches = cache.groups().iter().filter(|group| {
        let path = group.path.as_bytes();
        path.len() >= width
            && path[path.len() - width] == b':'
            && path.ends_with(function_name.as_bytes())
    });
    let only = matches.next()?;
    matches.next().is_none().then(|| select(&only.path, only))
}

/// Handle, admitted bit widths, path suffix and type for one RPC array member.
/// The suffix is `.` plus the name the walker labels the handle with.
type ExactMember<'a> = (u32, &'a [u32], &'a str, FieldType);

/// The multi-click RPC's one member: a 192-bit world location.
const MAP_CLICK_MEMBERS: &[ExactMember<'static>] =
    &[(1, &[192], ".WorldLocation", FieldType::VectorDouble)];
/// One projectile path point.
const PROJECTILE_PATH_MEMBERS: &[ExactMember<'static>] = &[
    (1, &[32], ".ElapsedSeconds", FieldType::Float),
    (2, &[192], ".Location", FieldType::VectorDouble),
    (3, &[192], ".Velocity", FieldType::VectorDouble),
];
/// One spotted character: an object reference (8, 16 or 24 bits as IntPacked)
/// and its position (3 x f64).
const SPOTTED_CHARACTER_MEMBERS: &[ExactMember<'static>] = &[
    (
        1,
        &[8, 16, 24],
        ".SpottedCharacter",
        FieldType::ObjectNetGuid,
    ),
    (2, &[192], ".CharacterPosition", FieldType::VectorDouble),
];

/// Validate the entire array before emitting any children. A stats-only
/// walk needs the same decisions but can discard all values as it goes.
fn exact_array_values(
    fields: &[FlattenedField],
    walk: &ArrayDecodeStats,
    members: &[ExactMember<'_>],
    retain: bool,
) -> Option<SmallVec<[FieldValue; 8]>> {
    let len = fields.len() as u64;
    if walk.fields_emitted != len
        || walk.elements_decoded.saturating_mul(members.len() as u64) != len
    {
        return None;
    }
    let mut values = SmallVec::new();
    if retain {
        values.reserve(fields.len());
    }
    // The walker already checked uniqueness at the element and handle
    // boundaries. Each admitted handle has a distinct, fixed suffix.
    for field in fields {
        let &(.., kind) = members.iter().find(|&&(handle, widths, suffix, _)| {
            field.handle == handle
                && widths.contains(&field.bit_count)
                && field.path.ends_with(suffix)
        })?;
        let value = match kind {
            FieldType::VectorDouble => super::blobs::finite_vector(field, retain)?,
            FieldType::ObjectNetGuid => {
                let guid =
                    vrf_decode::replicated::net_guid(&field.raw_bits, field.bit_count).ok()?;
                FieldValue::I64(i64::from(guid))
            }
            FieldType::Float => {
                match vrf_decode::decode_field(kind, &field.raw_bits, field.bit_count).ok()? {
                    DecodedValue::F64(v) if v.is_finite() => FieldValue::F64(v),
                    _ => return None,
                }
            }
            _ => return None,
        };
        if retain {
            values.push(value);
        }
    }
    Some(values)
}

type RawBits = SmallVec<[u8; 16]>;
const TEXT_BUCKET_BYTES: usize = 32;

/// Reuse short out-of-line payloads after a reader callback returns. Table
/// writers move rows out of the packet, leaving nothing to recycle. Keep at
/// most eight exact-size buffers at each length from 17 to 48 bytes.
#[derive(Debug, Default)]
pub(super) struct PayloadPool {
    sizes: [Vec<RawBits>; 32],
    // Cache hits still need owned JSON. Group spare strings by capacity so
    // long effects don't repeatedly grow buffers from much shorter fields.
    text: [Vec<String>; EffectMemo::MAX_JSON_BYTES / TEXT_BUCKET_BYTES + 1],
}

impl PayloadPool {
    fn bucket(&mut self, len: usize) -> Option<&mut Vec<RawBits>> {
        self.sizes.get_mut(len.checked_sub(17)?)
    }

    pub(super) fn recycle(&mut self, fields: &mut Vec<vrf_export::FieldRecord>) {
        // Pop in reverse so a repeated packet shape gets its buffers back
        // in wire order. Writers have already taken their rows.
        while let Some(row) = fields.pop() {
            if let FieldValue::Str(mut text) = row.value {
                if text.capacity() <= EffectMemo::MAX_JSON_BYTES {
                    let bucket = &mut self.text[text.capacity() / TEXT_BUCKET_BYTES];
                    if bucket.len() < 4 {
                        text.clear();
                        bucket.push(text);
                    }
                }
            }
            let Some(raw) = row.raw_bits else { continue };
            let Some(bucket) = self.bucket(raw.len()) else {
                continue;
            };
            if bucket.len() < 8 && raw.capacity() == raw.len() {
                bucket.push(raw);
            }
        }
    }

    pub(super) fn copy(&mut self, mut reader: BitReader<'_>, bits: u32) -> Option<RawBits> {
        let len = (bits as usize).div_ceil(8);
        if let Some(mut raw) = self.bucket(len).and_then(Vec::pop) {
            // A successful copy overwrites every byte and clears high padding.
            reader.copy_bits_to(&mut raw, u64::from(bits)).ok()?;
            return Some(raw);
        }
        copy_raw_bits(reader, bits)
    }
}

/// Copy `bit_count` bits out of `reader` into a fresh byte buffer. `None` for a
/// zero-bit field -- an empty blob is not "no payload" to the valplay adapter,
/// whose capture predicate keys on `raw_bits` -- and for a short reader.
pub(super) fn copy_raw_bits(mut reader: BitReader<'_>, bit_count: u32) -> Option<RawBits> {
    if bit_count == 0 {
        return None;
    }
    // One exact read also clears the final byte's unused high bits.
    if bit_count <= 64 {
        let word = u128::from(reader.read_bits(bit_count).ok()?);
        return Some(SmallVec::from_buf_and_len(
            word.to_le_bytes(),
            (bit_count as usize).div_ceil(8),
        ));
    }
    // Before the buffer is sized: a declared width the reader cannot supply
    // would allocate up to 512 MiB only to fail the copy.
    if u64::from(bit_count) > reader.bits_remaining() {
        return None;
    }
    let mut buf = smallvec![0u8; (bit_count as usize).div_ceil(8)];
    reader.copy_bits_to(&mut buf, u64::from(bit_count)).ok()?;
    Some(buf)
}

/// Which life-change array an RPC parameter is, if any. Keyed on the
/// function too: each struct array has its own handle space, so the same four
/// members sit at 10-13, 1-4 or 2-5. The damage RPCs on 13.10 shift their
/// four members to 11-14 ([`LifeChangeKind::schema`]). `MulticastNotifyHeal`
/// and `MulticastNotifyOverhealDecay` name theirs `LifeChangeBySection`.
/// Only late temporary-death Point calls gain exported children. The
/// opt-in wire decoder reads the other layouts from the original parent.
fn life_change_kind_for_param(
    function_name: &str,
    param_name: Option<&str>,
) -> Option<LifeChangeKind> {
    match (function_name, param_name?) {
        ("MulticastReceivePlayerTemporaryDeathEvent_Point", "LifeChangeEvents") => {
            Some(LifeChangeKind::TemporaryDeathPoint)
        }
        ("MulticastNotifyDamage_Point" | "MulticastNotifyDamage_Base", "LifeChangeEvents") => {
            Some(LifeChangeKind::Damage)
        }
        ("MulticastSectionLifeChange", "LifeChangeEvents") => Some(LifeChangeKind::Section),
        ("MulticastNotifyHeal" | "MulticastNotifyOverhealDecay", "LifeChangeBySection") => {
            Some(LifeChangeKind::BySection)
        }
        _ => None,
    }
}

/// The four section names are stable across RPC-specific handle shifts.
fn life_change_member_type(path: &str) -> Option<FieldType> {
    if path.ends_with("ChangedComponent") {
        Some(FieldType::ObjectNetGuid)
    } else if path.ends_with("LifeResult") || path.ends_with("DeltaLife") {
        Some(FieldType::Float)
    } else if path.ends_with("bAliveAfterChange") {
        Some(FieldType::Bool)
    } else {
        None
    }
}

/// Map an effect-blob failure onto the overlay report's error kinds, which must
/// mean the same here as for overlay failures: the kind is the report's only
/// "why" column. No wildcard, so a new `EffectBlobError` does not compile until
/// it is classified.
fn effect_error_kind(err: &EffectBlobError) -> DecodeErrorKind {
    match err {
        EffectBlobError::BitIo(bit) => DecodeErrorKind::from_bit_error(bit),
        // The bits ran out before the structure did: the window ended before
        // the terminator, or a member's type read past the end of its own
        // field.
        EffectBlobError::MissingTerminator { .. } | EffectBlobError::PayloadOverread { .. } => {
            DecodeErrorKind::Eof
        }
        // Bits the structure did not account for, after the terminator or
        // inside a field whose type read short of it.
        EffectBlobError::ResidualBits { .. } | EffectBlobError::PayloadUnderread { .. } => {
            DecodeErrorKind::Residual
        }
        // Decoded values refused: a count over the configured maximum, a
        // float JSON cannot carry.
        EffectBlobError::ArrayCountTooLarge { .. } | EffectBlobError::NonFiniteFloat { .. } => {
            DecodeErrorKind::Rejected
        }
        // The bits break a rule of this framing. `PayloadTooLarge` is a field
        // width past the window or the decoder's 65,536-bit cap, refused before
        // the payload is read: an overlong length prefix, `Malformed` for an
        // overlay string or byte array too, not a reader running out.
        EffectBlobError::PayloadTooLarge { .. }
        | EffectBlobError::IndexOutOfBounds { .. }
        | EffectBlobError::NonAscendingIndex { .. }
        | EffectBlobError::TooManyFields { .. }
        | EffectBlobError::BitLengthExceedsBuffer { .. }
        | EffectBlobError::UnexpectedPayloadWidth { .. }
        | EffectBlobError::ElementFieldCount { .. }
        | EffectBlobError::NonAdjacentHandles { .. }
        | EffectBlobError::InconsistentHandleBase { .. }
        | EffectBlobError::NonZeroTerminator { .. } => DecodeErrorKind::Malformed,
    }
}

#[cfg(test)]
mod tests {
    use crate::sink::{ExportStats, RecordBuffers, test_fixtures::Rig};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use vrf_bitio::BitError;
    use vrf_testkit::{BitWrite, BitWriter};

    use super::{
        EffectArrayKind, EffectBlobError, EffectMemo, LifeChangeKind, ParamRoute, copy_raw_bits,
        effect_error_kind, life_change_kind_for_param,
    };
    use vrf_decode::{
        LIFE_CHANGE_BY_SECTION_SCHEMA, LIFE_CHANGE_DAMAGE_SCHEMA, LIFE_CHANGE_DAMAGE_SCHEMA_1310,
        LIFE_CHANGE_SECTION_SCHEMA, LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310,
    };

    impl ParamRoute {
        /// Whether the map-click identity matched, for the memo's tests.
        pub(in crate::sink) fn targeting_for_test(self) -> bool {
            self.targeting
        }
    }

    #[test]
    fn rpc_parameter_groups_prefer_the_class_then_a_unique_suffix() {
        use vrf_schema::{NetFieldExportGroup, NetGuidCache};

        let mut cache = NetGuidCache::new();
        let block: Arc<str> = Arc::from("PC_ClassNetCache");
        let mut memo = crate::sink::FieldNameMemo::default();
        let mut names = Default::default();
        for (index, (path, expected)) in [
            ("Fire", None),
            ("Other:MyFire", None),
            ("Base:Fire", Some("Base:Fire")),
            ("Rival:Fire", None),
            ("PC:Fire", Some("PC:Fire")),
        ]
        .into_iter()
        .enumerate()
        {
            cache
                .add_export_group(NetFieldExportGroup::new(path.into(), index as u32, 1))
                .unwrap();
            let entry = memo.group(&cache, &block);
            let found = entry.param_group(1, &Arc::from("Fire"), || {
                super::ExportSink::compute_rpc_param_group_path(
                    &cache,
                    &block,
                    "Fire",
                    &mut String::new(),
                    &mut names,
                )
            });
            assert_eq!(found.as_deref(), expected);
            let hit = entry.param_group(1, &Arc::from("Fire"), || panic!("expected a memo hit"));
            assert_eq!(hit, found);
        }
    }

    #[test]
    fn rpc_group_suffix_can_include_colons_and_unicode() {
        use vrf_schema::{NetFieldExportGroup, NetGuidCache};

        let mut cache = NetGuidCache::new();
        for (index, (path, expected)) in [
            // The prospective separator falls inside a UTF-8 code point.
            ("X\u{e9}F\u{f6}:Bar", None),
            ("Base:F\u{f6}:Bar", Some("Base:F\u{f6}:Bar")),
            ("Rival:F\u{f6}:Bar", None),
        ]
        .into_iter()
        .enumerate()
        {
            cache
                .add_export_group(NetFieldExportGroup::new(path.into(), index as u32, 1))
                .unwrap();
            let found = super::ExportSink::compute_rpc_param_group_path(
                &cache,
                "PC_ClassNetCache",
                "F\u{f6}:Bar",
                &mut String::new(),
                &mut Default::default(),
            );
            assert_eq!(found.as_deref(), expected);
        }
    }

    /// A direct alias keeps its spelling even with an ambiguous suffix.
    #[test]
    fn rpc_group_alias_keeps_the_queried_path() {
        use vrf_schema::{NetFieldExportGroup, NetGuidCache};
        let core = "/Game/Characters/_Core/Example\u{e9}_C";
        let class = format!("{core}_ClassNetCache");
        for length in 255..=257 {
            let function = format!("{}\u{e9}", "f".repeat(length - core.len() - 3));
            let direct = format!("{core}:{function}");
            let mut cache = NetGuidCache::new();
            for (i, path) in [direct.replace("/_Core/", "/"), format!("Rival:{function}")]
                .into_iter()
                .enumerate()
            {
                cache
                    .add_export_group(NetFieldExportGroup::new(path, i as u32, 1))
                    .unwrap();
            }
            let hit = super::ExportSink::compute_rpc_param_group_path(
                &cache,
                &class,
                &function,
                &mut String::new(),
                &mut Default::default(),
            );
            assert_eq!(hit.as_deref(), Some(direct.as_str()));
        }
    }

    /// The cached kind plus the layout family picks the schema for each
    /// (function, parameter) pair.
    #[test]
    fn life_change_kinds_pick_the_schema_each_pair_always_took() {
        let cases: [(&str, &str, [Option<&vrf_decode::ArrayFieldSchema>; 2]); 8] = [
            // (function, parameter, [legacy layout, release 13.10 layout])
            (
                "MulticastReceivePlayerTemporaryDeathEvent_Point",
                "LifeChangeEvents",
                [None, Some(&LIFE_CHANGE_TEMPORARY_DEATH_POINT_SCHEMA_1310)],
            ),
            (
                "MulticastNotifyDamage_Point",
                "LifeChangeEvents",
                [
                    Some(&LIFE_CHANGE_DAMAGE_SCHEMA),
                    Some(&LIFE_CHANGE_DAMAGE_SCHEMA_1310),
                ],
            ),
            (
                "MulticastNotifyDamage_Base",
                "LifeChangeEvents",
                [
                    Some(&LIFE_CHANGE_DAMAGE_SCHEMA),
                    Some(&LIFE_CHANGE_DAMAGE_SCHEMA_1310),
                ],
            ),
            (
                "MulticastSectionLifeChange",
                "LifeChangeEvents",
                [Some(&LIFE_CHANGE_SECTION_SCHEMA); 2],
            ),
            (
                "MulticastNotifyHeal",
                "LifeChangeBySection",
                [Some(&LIFE_CHANGE_BY_SECTION_SCHEMA); 2],
            ),
            (
                "MulticastNotifyOverhealDecay",
                "LifeChangeBySection",
                [Some(&LIFE_CHANGE_BY_SECTION_SCHEMA); 2],
            ),
            ("MulticastNotifyHeal", "LifeChangeEvents", [None, None]),
            (
                "MulticastNotifyDamage_Point",
                "LifeChangeBySection",
                [None, None],
            ),
        ];
        for (function, param, expected) in cases {
            let kind = life_change_kind_for_param(function, Some(param));
            for (layout, want) in [false, true].into_iter().zip(expected) {
                let got = kind.and_then(|kind| kind.schema(layout));
                match (got, want) {
                    (None, None) => {}
                    (Some(got), Some(want)) => {
                        assert!(std::ptr::eq(got, want), "{function}.{param} {layout}")
                    }
                    other => panic!("{function}.{param} {layout}: {other:?}"),
                }
            }
        }
        assert_eq!(
            life_change_kind_for_param("MulticastNotifyHeal", None),
            None
        );
        assert_eq!(
            life_change_kind_for_param("MulticastSectionLifeChange", Some("LifeChangeEvents")),
            Some(LifeChangeKind::Section)
        );
    }

    #[test]
    fn copy_raw_bits_refuses_a_width_the_reader_cannot_supply() {
        let data = [0xA5u8, 0x5A];
        let reader = || vrf_bitio::BitReader::new(&data);
        assert_eq!(copy_raw_bits(reader(), 0), None);
        assert_eq!(
            copy_raw_bits(reader(), 12).as_deref(),
            Some(&[0xA5, 0x0A][..])
        );
        assert_eq!(copy_raw_bits(reader(), 17), None);
        assert_eq!(copy_raw_bits(reader(), u32::MAX), None);
    }

    #[test]
    fn raw_copies_match_individual_bits_at_every_alignment() {
        let mut pool = super::PayloadPool::default();
        let mut data = [0u8; 50];
        for (i, byte) in data.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(157).wrapping_add(73);
        }
        for offset in 0..8usize {
            for width in 1..=data.len() * 8 - offset {
                let end = offset + width;
                let mut source =
                    vrf_bitio::BitReader::with_bit_len(&data[..end.div_ceil(8)], end as u64)
                        .unwrap();
                source.skip_bits(offset as u64).unwrap();
                let mut expected = vec![0; width.div_ceil(8)];
                for i in 0..width {
                    let at = offset + i;
                    expected[i / 8] |= ((data[at / 8] >> (at % 8)) & 1) << (i % 8);
                }
                let raw = copy_raw_bits(source.clone(), width as u32).unwrap();
                assert_eq!(raw.as_slice(), expected, "offset {offset}, width {width}");
                assert_eq!(raw.spilled(), width > 128);
                if let Some(bucket) = pool.bucket(raw.len()) {
                    let mut stale = raw;
                    stale.fill(0xff);
                    bucket.push(stale);
                    let reused = pool.copy(source.clone(), width as u32).unwrap();
                    assert_eq!(reused.as_slice(), expected);
                    pool.bucket(reused.len()).unwrap().push(reused);
                    assert!(pool.copy(source.clone(), width as u32 + 1).is_none());
                    pool.bucket(width.div_ceil(8)).unwrap().clear();
                }
                assert!(copy_raw_bits(source, width as u32 + 1).is_none());
            }
        }
    }

    #[test]
    fn life_change_cannot_relabel_a_shifted_or_retyped_declaration() {
        let function = "MulticastNotifyDamage_Point";
        let mut array = BitWriter::new();
        array.int_packed(1).int_packed(1);
        array.int_packed(12).int_packed(16).int_packed(4628);
        array.int_packed(13).int_packed(32).f32(0.0);
        array.int_packed(14).int_packed(32).f32(-1.0);
        array.int_packed(15).int_packed(1).bit(false);
        array.int_packed(0).int_packed(0);
        for (branch, crc, count) in [
            ("13.09", 3_709_621_854, 1),
            ("13.10", 42, 1),
            ("13.10", 3_709_621_854, 5),
        ] {
            for retain in [true, false] {
                let mut rig = Rig::default();
                rig.declare_group(
                    7,
                    format!("/Script/ShooterGame.DamageableComponent:{function}"),
                    15,
                    [
                        (10, "LifeChangeEvents", 314_962_236),
                        (11, "ChangedComponent", 1_435_614_478),
                        (12, "LifeResult", 3_234_979),
                        (13, "DeltaLife", crc),
                        (14, "bAliveAfterChange", 3_155_865_075),
                    ],
                );
                let mut sink = rig.sink();
                sink.set_retain_rows(retain);
                sink.enable_measured_array_routes(&format!("++Ares-Core+release-{branch}"));
                sink.set_current_group_path(Arc::from(
                    "/Script/ShooterGame.DamageableComponent_ClassNetCache",
                ));
                sink.test_parameter(8, function, 10, &array);
                let refused = u64::from(count == 1);
                assert_eq!(sink.stats.fields_emitted, count);
                assert_eq!(sink.stats.array_leaf_refusals, refused);
                assert_eq!(sink.stats.array_leaf_decode_errors, refused);
                if retain {
                    assert_eq!(
                        rig.records.fields.last().unwrap().raw_bits.as_deref(),
                        Some(array.finish().0.as_slice())
                    );
                    if count == 5 {
                        assert_eq!(rig.records.fields[2].value_f64(), Some(-1.0));
                    }
                } else {
                    assert!(rig.records.fields.is_empty());
                }
            }
        }
    }

    fn temporary_death_array(float_width: u32) -> BitWriter {
        let mut bits = BitWriter::new();
        bits.int_packed(1).int_packed(1);
        bits.int_packed(14).int_packed(16).int_packed(4628);
        bits.int_packed(15)
            .int_packed(float_width)
            .bits(u64::from(75f32.to_bits()), float_width);
        bits.int_packed(16).int_packed(32).f32(-25.0);
        bits.int_packed(17).int_packed(1).bit(true);
        bits.int_packed(0).int_packed(0);
        bits
    }

    const POINT: &str = "MulticastReceivePlayerTemporaryDeathEvent_Point";
    const CHANGES: &str = "LifeChangeEvents";
    const LATE: [&str; 3] = [
        "++Ares-Core+release-13.10",
        "++Ares-Core+release-13.11",
        "++Ares-Core+release-china-13.11",
    ];

    fn parse_array_parameter(
        branch: &str,
        function: &str,
        param: &str,
        array: &BitWriter,
        retain: bool,
    ) -> (RecordBuffers, ExportStats) {
        let mut rig = Rig::default();
        rig.declare_group(
            7,
            format!("/Script/ShooterGame.ShooterGameState:{function}"),
            17,
            [
                (12, param, 1_586_954_979),
                (13, "ChangedComponent", 2_985_638_132),
                (14, "LifeResult", 2_384_793_873),
                (15, "DeltaLife", 1_890_135_745),
                (16, "bAliveAfterChange", 592_661_714),
            ],
        );
        let mut sink = rig.sink();
        sink.set_retain_rows(retain);
        sink.enable_measured_array_routes(branch);
        sink.set_current_group_path(
            "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache".into(),
        );
        sink.test_parameter(8, function, 12, array);
        (rig.records, rig.stats)
    }

    fn parse_both(
        function: &str,
        param: &str,
        array: &BitWriter,
    ) -> (RecordBuffers, ExportStats, ExportStats) {
        let run = |retain| parse_array_parameter(LATE[0], function, param, array, retain);
        let (rows, retained) = run(true);
        let (empty, checked) = run(false);
        assert!(empty.fields.is_empty());
        assert_eq!(checked.counters(), retained.counters());
        let parent = rows.fields.last().unwrap();
        assert_eq!(
            parent.raw_bits.as_deref(),
            Some(array.finish().0.as_slice())
        );
        assert_eq!(parent.bit_count, array.bit_len());
        (rows, retained, checked)
    }

    #[test]
    fn temporary_death_measured_point_adds_typed_children_and_keeps_raw_parent() {
        for branch in LATE {
            let array = temporary_death_array(32);
            let (records, stats) = parse_array_parameter(branch, POINT, CHANGES, &array, true);
            assert_eq!(records.fields.len(), 5);
            let children = &records.fields[..4];
            let parent = &records.fields[4];
            assert_eq!(
                parent.raw_bits.as_deref(),
                Some(array.finish().0.as_slice())
            );
            assert_eq!(parent.bit_count, array.bit_len());
            assert!(
                parent
                    .field_name
                    .as_deref()
                    .unwrap()
                    .ends_with(".LifeChangeEvents")
            );
            assert_eq!(children[0].value_i64(), Some(4628));
            assert_eq!(children[1].value_f64(), Some(75.0));
            assert_eq!(children[2].value_f64(), Some(-25.0));
            assert_eq!(children[3].value_bool(), Some(true));
            for (child, member) in children.iter().zip([
                "ChangedComponent",
                "LifeResult",
                "DeltaLife",
                "bAliveAfterChange",
            ]) {
                assert!(
                    child
                        .field_name
                        .as_deref()
                        .unwrap()
                        .ends_with(&format!("[0].{member}"))
                );
                assert_eq!(child.handle, parent.handle);
                assert!(child.raw_bits.is_some());
            }
            assert!(stats.array.is_clean(), "{:?}", stats.array);
            assert_eq!(stats.array_leaf_decode_errors, 0);
        }
    }

    #[test]
    fn temporary_death_array_expansion_requires_the_measured_branch_rpc_and_param() {
        let array = temporary_death_array(32);
        for (branch, function, param) in [
            ("++Ares-Core+release-13.08", POINT, CHANGES),
            ("++Ares-Core+release-13.09", POINT, CHANGES),
            ("++Ares-Core+release-13.12", POINT, CHANGES),
            (
                LATE[0],
                "MulticastReceivePlayerTemporaryDeathEvent_Base",
                CHANGES,
            ),
            (LATE[0], "MulticastReceivePlayerDownedEvent_Point", CHANGES),
            (LATE[0], POINT, "LifeChangeBySection"),
        ] {
            let (records, stats) = parse_array_parameter(branch, function, param, &array, true);
            assert_eq!(records.fields.len(), 1, "{branch} {function} {param}");
            assert_eq!(
                records.fields[0].raw_bits.as_deref(),
                Some(array.finish().0.as_slice())
            );
            assert!(stats.array.is_clean());
        }
    }

    #[test]
    fn temporary_death_children_follow_the_pinned_layout_of_every_supported_branch() {
        let array = temporary_death_array(32);
        let mut expanded = Vec::new();
        for version in vrf_transform::ALL_VERSIONS {
            let branch = version.branch();
            let (records, stats) = parse_array_parameter(branch, POINT, CHANGES, &array, true);
            let release_1310 = LATE.contains(&branch);
            assert_eq!(
                records.fields.len(),
                if release_1310 { 5 } else { 1 },
                "{branch}"
            );
            assert!(stats.array.is_clean(), "{branch}");
            if release_1310 {
                expanded.push(branch);
            }
        }
        assert_eq!(expanded.len(), 3, "{expanded:?}");
    }

    #[test]
    fn temporary_death_array_malformed_windows_keep_raw_and_count_failures() {
        let mut truncated = temporary_death_array(32);
        truncated.truncate(truncated.len() - 20);
        let (rows, retained, _) = parse_both(POINT, CHANGES, &truncated);
        assert_eq!(rows.fields.len(), 1, "only the raw parent");
        assert!(!retained.array.is_clean());
        assert_eq!(retained.array.errors, 1);
        assert_eq!(retained.array.fields_emitted, 3, "attempted leaves");
        assert_eq!(retained.array_leaf_decode_errors, 0);

        let (rows, retained, _) = parse_both(POINT, CHANGES, &temporary_death_array(31));
        assert_eq!(rows.fields.len(), 5, "four framed children and parent");
        assert!(retained.array.is_clean());
        assert_eq!(retained.array.fields_emitted, 4);
        assert_eq!(retained.array_leaf_decode_errors, 1);
        let failed = &rows.fields[1];
        assert!(failed.value_f64().is_none());
        assert_eq!(failed.bit_count, 31);
        assert!(failed.raw_bits.is_some());
    }

    #[test]
    fn temporary_death_repeated_index_zero_withholds_children() {
        let one = temporary_death_array(32);
        let body = &one[8..one.len() - 8];
        let mut array = BitWriter::new();
        array
            .int_packed(2)
            .extend_bits(body)
            .extend_bits(body)
            .int_packed(0);
        let (rows, retained, _) = parse_both(POINT, CHANGES, &array);
        assert_eq!(rows.fields.len(), 1, "only the raw parent");
        assert!(retained.array.is_clean());
        assert_eq!(retained.array.fields_emitted, 8, "attempted leaves");
        assert_eq!(retained.array_leaf_decode_errors, 1);
    }

    fn float_effect(value: f32) -> (Vec<u8>, u32) {
        BitWriter::new()
            .int_packed(1)
            .int_packed(1)
            .int_packed(8)
            .int_packed(8)
            .int_packed(1)
            .int_packed(9)
            .int_packed(32)
            .f32(value)
            .int_packed(0)
            .int_packed(0)
            .finish()
    }

    #[test]
    fn stats_only_effect_params_match_retained_rows_and_errors() {
        for (value, expected) in [
            (1.5, None),
            (f32::NAN, Some(vrf_decode::DecodeErrorKind::Rejected)),
        ] {
            let (blob, width) = float_effect(value);
            let mut bits = vrf_testkit::unpack(&blob);
            bits.truncate(width as usize);
            let (rows, retained, checked) = parse_both("PlayEffect", "FloatValues", &bits);
            assert_eq!(rows.fields.len(), 1);
            assert_eq!(rows.fields[0].raw_bits.as_deref(), Some(blob.as_slice()));
            assert_eq!(rows.fields[0].value_str().is_some(), expected.is_none());
            for stats in [checked, retained] {
                assert_eq!(stats.effect_blobs_decoded, u64::from(expected.is_none()));
                assert_eq!(stats.overlay.decoded_err, u64::from(expected.is_some()));
                let errors = stats.overlay.error_report.top_n(1);
                assert_eq!(errors.first().map(|r| r.error_kind), expected);
            }
        }
    }

    #[test]
    fn packet_pool_caps_each_size_and_reuses_text_only_for_a_cache_hit() {
        let (raw, bits) = float_effect(1.5);
        let mut body = vrf_testkit::unpack(&raw);
        body.truncate(bits as usize);
        let (mut rows, _, _) = parse_both("PlayEffect", "FloatValues", &body);
        let mut field = rows.fields.pop().unwrap();
        field.value = vrf_export::FieldValue::Str("old".repeat(9));
        let pool = &mut rows.payloads;
        let mut fields = vec![field.clone(); 24];
        for row in &mut fields {
            row.raw_bits = Some(smallvec::smallvec![0; 24]);
        }
        pool.recycle(&mut fields);
        assert!(fields.is_empty());
        assert_eq!(pool.bucket(24).unwrap().len(), 8);
        assert_eq!(pool.text[0].len(), 4);
        let spare = pool.text[0].last().unwrap().as_ptr();
        for len in [super::TEXT_BUCKET_BYTES, EffectMemo::MAX_JSON_BYTES] {
            field.value = vrf_export::FieldValue::Str("x".repeat(len));
            pool.recycle(&mut vec![field.clone()]);
            assert_eq!(pool.text[len / super::TEXT_BUCKET_BYTES].len(), 1);
        }

        let mut memo = EffectMemo::default();
        let fresh = memo
            .decode(pool, EffectArrayKind::Float, &raw, bits)
            .unwrap();
        assert_eq!(pool.text[0].len(), 4);
        let hit = memo
            .decode(pool, EffectArrayKind::Float, &raw, bits)
            .unwrap();
        assert_eq!(hit.as_ptr(), spare);
        assert_eq!(hit, fresh);
        assert_eq!(pool.text[0].len(), 3);

        field.raw_bits = Some(smallvec::smallvec![0; 49]);
        field.value = vrf_export::FieldValue::Str("x".repeat(EffectMemo::MAX_JSON_BYTES + 1));
        pool.recycle(&mut vec![field]);
        assert!(pool.bucket(49).is_none());
        assert_eq!(pool.text.iter().map(Vec::len).sum::<usize>(), 5);
    }

    #[test]
    fn an_effect_hit_requires_the_same_kind_bits_and_bytes() {
        use EffectArrayKind::{Float, Object};
        let (raw, bits) = float_effect(1.5);
        let mut memo = EffectMemo::default();
        let mut payloads = super::PayloadPool::default();
        let expected = r#"[{"tag":1,"value":1.5}]"#;
        let window = || vrf_bitio::BitReader::new(&raw);
        memo.validate(Float, window()).unwrap();
        assert!(memo.validate(Object, window()).is_err());
        assert!(
            memo.validate(Float, window().sub_reader(u64::from(bits - 1)).unwrap())
                .is_err()
        );
        assert_eq!(
            memo.decode(&mut payloads, Float, &raw, bits).unwrap(),
            expected
        );
        assert_eq!(memo.0.len(), 1);
        // The same four bytes under the object grammar leave payload bits.
        assert!(matches!(
            memo.decode(&mut payloads, Object, &raw, bits),
            Err(EffectBlobError::PayloadUnderread { .. })
        ));
        assert!(memo.decode(&mut payloads, Float, &raw, bits - 1).is_err());
        let (nan, _) = float_effect(f32::NAN);
        assert!(matches!(
            memo.decode(&mut payloads, Float, &nan, bits),
            Err(EffectBlobError::NonFiniteFloat { .. })
        ));
        assert_eq!(memo.0.len(), 1);
        assert_eq!(
            memo.decode(&mut payloads, Float, &raw, bits).unwrap(),
            expected
        );
    }

    #[test]
    fn inline_and_spilled_effect_keys_compare_the_whole_slice() {
        use EffectArrayKind::Float;
        let (mut raw, bits) = float_effect(2.0);
        let mut memo = EffectMemo::default();
        let mut payloads = super::PayloadPool::default();
        for size in [64, 65, EffectMemo::MAX_PAYLOAD_BYTES] {
            raw.resize(size, 0);
            assert!(memo.lookup(Float, &raw, bits).is_none());
            let json = memo.decode(&mut payloads, Float, &raw, bits).unwrap();
            let cloned = memo.clone();
            let entry = cloned.lookup(Float, &raw, bits).unwrap();
            assert_eq!(entry.json.as_ref(), Some(&json));
            raw[size - 1] = 1;
            assert!(cloned.lookup(Float, &raw, bits).is_none());
            raw[size - 1] = 0;
        }
    }

    #[test]
    fn the_effect_memo_bounds_payload_result_and_entry_count() {
        use EffectArrayKind::{Float, Object, Vector};
        let mut memo = EffectMemo::default();
        let mut payloads = super::PayloadPool::default();
        let (mut raw, bits) = float_effect(2.0);
        raw.resize(EffectMemo::MAX_PAYLOAD_BYTES + 1, 0);
        assert_eq!(
            memo.decode(&mut payloads, Float, &raw, bits).unwrap(),
            r#"[{"tag":1,"value":2}]"#
        );
        let (sparse, bits) = BitWriter::new().int_packed(8).int_packed(0).finish();
        assert!(
            memo.decode(&mut payloads, Object, &sparse, bits)
                .unwrap()
                .len()
                > EffectMemo::MAX_JSON_BYTES
        );
        let (empty, bits) = BitWriter::new().int_packed(0).int_packed(0).finish();
        assert_eq!(
            memo.decode(&mut payloads, Vector, &empty, bits).unwrap(),
            "[]"
        );
        assert!(memo.0.is_empty());
        for n in 0..=EffectMemo::MAX_ENTRIES {
            let (raw, bits) = float_effect(n as f32);
            let json = memo.decode(&mut payloads, Float, &raw, bits).unwrap();
            assert_eq!(json, format!(r#"[{{"tag":1,"value":{n}}}]"#));
            assert!(memo.0.len() <= EffectMemo::MAX_ENTRIES);
        }
        assert_eq!(
            memo.decode(&mut payloads, Object, &empty, bits).unwrap(),
            "[]"
        );
        assert!(memo.0.contains_key(empty.as_slice()));
    }

    #[test]
    fn effect_failures_print_the_label_of_their_cause() {
        // The exhaustive match makes new error variants a compile-time failure.
        macro_rules! variants {
            ($($variant:ident),+ $(,)?) => {
                (
                    [$(stringify!($variant)),+],
                    |err: &EffectBlobError| -> &'static str {
                        match err {
                            $(EffectBlobError::$variant { .. } => stringify!($variant),)+
                        }
                    },
                )
            };
        }
        let (every_variant, variant_of) = variants!(
            BitIo,
            ArrayCountTooLarge,
            IndexOutOfBounds,
            NonAscendingIndex,
            PayloadTooLarge,
            TooManyFields,
            BitLengthExceedsBuffer,
            ResidualBits,
            NonFiniteFloat,
            UnexpectedPayloadWidth,
            ElementFieldCount,
            NonAdjacentHandles,
            InconsistentHandleBase,
            PayloadOverread,
            PayloadUnderread,
            MissingTerminator,
            NonZeroTerminator,
        );
        use EffectBlobError::*;
        let cases = [
            (
                BitIo(BitError::Eof {
                    position: 0,
                    length: 8,
                    requested: 8,
                }),
                "EOF",
            ),
            (
                BitIo(BitError::MalformedIntPacked { position: 0 }),
                "Malformed",
            ),
            (BitIo(BitError::InvalidString { position: 0 }), "Malformed"),
            (MissingTerminator { context: "array" }, "EOF"),
            (
                PayloadOverread {
                    declared: 16,
                    consumed: 32,
                },
                "EOF",
            ),
            (ResidualBits { remaining: 16 }, "Residual"),
            (
                PayloadUnderread {
                    declared: 32,
                    consumed: 16,
                },
                "Residual",
            ),
            (NonFiniteFloat { index: 0 }, "Rejected"),
            (
                ArrayCountTooLarge {
                    count: 300,
                    max: 256,
                },
                "Rejected",
            ),
            (NonZeroTerminator { value: 1 }, "Malformed"),
            (ElementFieldCount { found: 3 }, "Malformed"),
            // An excessive declared width invalidates the length prefix.
            (
                PayloadTooLarge {
                    bits: 64,
                    remaining: 32,
                },
                "Malformed",
            ),
            (IndexOutOfBounds { index: 2, count: 2 }, "Malformed"),
            (
                NonAscendingIndex {
                    index: 0,
                    previous: 0,
                },
                "Malformed",
            ),
            (TooManyFields { context: "element" }, "Malformed"),
            (
                BitLengthExceedsBuffer {
                    bits: 64,
                    available: 32,
                },
                "Malformed",
            ),
            (
                UnexpectedPayloadWidth {
                    context: "float value",
                    expected: 32,
                    found: 16,
                },
                "Malformed",
            ),
            (
                NonAdjacentHandles {
                    first: 1,
                    second: 3,
                },
                "Malformed",
            ),
            (
                InconsistentHandleBase {
                    expected: 1,
                    found: 3,
                },
                "Malformed",
            ),
        ];
        for (err, label) in &cases {
            assert_eq!(effect_error_kind(err).to_string(), *label, "{err:?}");
        }
        let reached: BTreeSet<&str> = cases.iter().map(|(err, _)| variant_of(err)).collect();
        assert_eq!(
            reached,
            every_variant.into_iter().collect::<BTreeSet<_>>(),
            "every EffectBlobError needs a case"
        );
    }
}
