use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, Signature, SnapshotScope, Value,
    declares, require, source_component,
};
use vrf_decode::replicated::{RevealLayout, net_guid};

const GROUP: &str = "/Script/ShooterGame.TeamReconInfoComponent";
const CHARACTERS: &[Signature] = &[
    ("DebuffRevealedCharacters", 1_116_004_336),
    ("DebuffRevealedCharacters", 3_321_705_276),
];
const ACTORS: &[Signature] = &[
    ("DebuffRevealedActors", 2_379_429_788),
    ("102", 2_286_676_846),
    ("ExpectedEndTime", 2_625_935_103),
    ("bIsInfiniteDuration", 577_402_843),
    ("RevealInstigatorTeam", 3_708_232_683),
];
const SOURCE: Signature = ("LastRevealSource", 1_149_564_893);

pub(super) fn decode(
    layout: RevealLayout,
    cache: &NetGuidCache,
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    scope: SnapshotScope,
    raw: &[u8],
) -> Result<Value, Error> {
    let signatures = match layout {
        RevealLayout::Characters => CHARACTERS,
        RevealLayout::Actors => &ACTORS[..4],
        RevealLayout::ActorsWithTeam => ACTORS,
        _ => return Err(Error::Unmeasured),
    };
    let slot = layout.source_slot();
    let actor = row.actor_net_guid;
    require(
        actor & 1 == 0
            && row.value.is_none()
            && group.path == GROUP
            && source_component(cache, row, GROUP, |s| s == "TeamReconInfoComponent")
            && declares(group, 2, signatures)
            && declares(group, slot, &[SOURCE])
            && (layout == RevealLayout::Characters || group.get_field(slot - 1).is_none()),
    )?;
    let unregistered_actor = |id: u32| id != actor && cache.get_path_by_guid(id).is_none();
    let matches = |sig: Signature| {
        row.field_name.as_deref() == Some(sig.0) && row.compatible_checksum == Some(sig.1)
    };
    if row.handle == slot {
        require(matches(SOURCE))?;
        let id = net_guid(raw, row.bit_count)?;
        require(
            (id == 0 && row.bit_count == 8)
                || (scope == SnapshotScope::Main
                    && matches!(row.bit_count, 16 | 24)
                    && id & 1 == 0
                    && unregistered_actor(id)),
        )?;
        return Ok(Value::LastRevealSource(id));
    }
    require(row.handle == 2 && matches(signatures[0]))?;
    let update = layout.decode(raw, row.bit_count)?;
    if scope == SnapshotScope::Checkpoint && update.capacity() != 0 {
        return Err(Error::Unmeasured);
    }
    for w in update.writes() {
        require(unregistered_actor(w.actor_net_guid))?;
        if let Some(team) = w.instigator_team_net_guid {
            require(
                cache.get_path_by_guid(team) == Some("BombTeam")
                    && cache.get_outer_guid(team).is_some_and(|outer| {
                        let id = outer.0;
                        id != 0
                            && id & 1 == 0
                            && id != actor
                            && id != team
                            && id != w.actor_net_guid
                    }),
            )?;
        }
    }
    Ok(Value::Revealed(update))
}

#[cfg(test)]
mod tests;
