"""Resource windows require matching declarations, component paths and live item owners."""
from __future__ import annotations

import math
from collections import defaultdict

from ..wire import InputError, WireError, field_scope, same_coordinates
from ._io import CHECKPOINTS
from .export_scan import character_asset, release_builds
from .gameplay_effects import TRAP_BUILDS
from .inventory_slots import BUILDS
from .movement_evidence import checkpoint_registries
from .parameters import scalar, small, witness
from .reader import match_labels
from .replication_schema import read_declarations, snapshot_index
from .respawns import typed
from .roster import COUNTERS as STATS, SCORES, Roster

CHARGE = "/Script/ShooterGame.EquipmentChargeComponent"
SIGNATURE = "/Script/ShooterGame.SignatureAbilityResourceComponent"
COOL = character_asset("Components/Comp_Ability_CooldownComponent")
GUN = character_asset("Components/Comp_Ability_GunAmmoResourceComponent")
AIM = character_asset("Global/ChargedProjectileTargeting/Comp_Equippable_Charged")
BARE = "EquipmentChargeComp"
WALL = character_asset("Nox/S0/Ability_Q/Ability_Nox_Wall")
WRAITH = character_asset("Wraith/S0/Ability_4/Ability_Wraith_4_Smoke")
MAGE = character_asset("Mage/S0/Ability_E/Ability_Mage_E_WorldSmoke")
COMPONENTS = {CHARGE: {"EquipmentCharge", BARE}, SIGNATURE: {"SignatureAbilityResource"},
              COOL: {"Comp_Ability_CooldownComponent", "Comp_Ability_CooldownComponent1"},
              AIM: {"Comp_Equippable_Charged"}, GUN: {"Comp_Ability_GunAmmoResourceComponent"}, BARE: {BARE}}
NAMES = set().union(*COMPONENTS.values())
AMOUNT, SIGNAL = "AuthResourceAmount", "AuthSignatureChargeAmount"
START, ACTIVE = "StartTimeStamp", "CooldownActive"
KILLS = "AggregateKills"
COUNTERS = {1: ("bIsActive", 2967469237), 2: (AMOUNT, 4065072363), 3: ("MaxCharges", 1692235569),
            5: ("ChargesBoughtThisRound", 3155560253), 6: ("CurrentTemporaryCharges", 3985094246),
            7: ("TotalChargesAllowedToPurchaseThisRound", 3388344896), 9: (SIGNAL, 1533792624)}
ROUTES = {section: {h: COUNTERS[h] for h in handles} for section, handles in
          ((CHARGE, (1, 2, 3, 5, 6, 7)), (SIGNATURE, (2, 5, 6, 7, 9)), (GUN, (2, 5, 7)))}
ROUTES[COOL] = {2: ("CooldownSeconds", 2835612280), 3: (START, 1629969259), 4: (ACTIVE, 1670815227),
                5: ("CooldownPausedDuringPreRound", 774256419), 7: ("DEPRECATED_CooldownSeconds", 948235221)}
ROUTES[AIM] = {2: ("CurrentCharge", 1908355023)}
BUILDS_BY_SLOT = {(COOL, 7): release_builds("11.06 11.07 11.08 11.09 11.10 11.11"),
                  (COOL, 5): release_builds("12.01 13.01 13.05"),
                  (AIM, 2): release_builds("11.09 11.10 11.11 12.00 12.01 12.02 12.04 12.05 12.07 13.01 "
                                           "13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11")}
WALL_TEMPORARY = release_builds("13.01 13.05")


def _number(row):
    path, h = row["group_path"], row["handle"]
    flag = (path == COOL and h in (4, 5)) or (path == CHARGE and h == 1)
    real = path in (AIM, COOL) and not flag
    column = "value_bool" if flag else "value_f64" if real else "value_i64"
    typed(row, None if path == COOL and h in (5, 7) and row[column] is None else column)
    if flag:
        return small(row, 1, boolean=True)
    try:
        value = scalar(row, "d" if real else "i")
    except WireError as exc:
        if (real and row[column] == 0 and row["bit_count"] == 64 and row["raw_bits"] in
                (bytes(8), bytes(7) + b"\x80")):
            raise WireError("resource_double") from exc
        raise
    if path == AIM and not 0 < value <= 1:
        raise WireError("resource_charge")
    return value


class Decoder:
    def __init__(self, roster, scope=None):
        self.roster, self.scope = roster, scope

    def _value(self, row, opening, component):
        group, h = row["group_path"], row["handle"]
        guid, obj = row["actor_net_guid"], row["object_net_guid"]
        build = self.roster.build
        if obj and obj == guid:
            raise WireError("resource_component")
        if (group not in COMPONENTS or build not in BUILDS_BY_SLOT.get((group, h), BUILDS)
                or group == AIM and build not in BUILDS_BY_SLOT[AIM, 2]
                or not field_scope(row, self.scope) or not same_coordinates(row, row)):
            raise WireError("resource_scope")
        path = opening and opening["class_path"]
        if (not path or guid & 1 or opening["channel_index"] != row["channel_index"]
                or not path.startswith("/Game/Characters/") or not path.rpartition(".")[-1].startswith("Ability_")
                or group == AIM and path not in (WRAITH, MAGE) or group == BARE and path != WALL):
            raise WireError("resource_actor")
        if not obj or obj & 1 or component[1] != guid or component[0] not in COMPONENTS[group]:
            raise WireError("resource_component")
        key = row["field_name"], row["compatible_checksum"]
        anonymous = group == BARE
        remapped = group == CHARGE and component[0] == BARE
        if remapped:
            if path != WALL:
                raise WireError("resource_actor")
            if build not in TRAP_BUILDS or h == 6 and build not in WALL_TEMPORARY:
                raise WireError("resource_scope")
        if (anonymous or remapped) and h not in (2, 5, 6, 7):
            raise WireError("resource_declaration")
        if anonymous:
            if key != (None, None) or group in self.roster.declared:
                raise WireError("resource_declaration")
            typed(row, None)
            value = scalar(row, "I")
        else:
            if ROUTES[group].get(h) != key or self.roster.declared.get(group, {}).get(h) != key:
                raise WireError("resource_declaration")
            value = _number(row)
        if (anonymous or remapped) and value not in (0, 1):
            raise WireError("resource_word")
        return (None, value) if anonymous else (value, None)

    def observe(self, i, row):
        opening = self.roster.actors.at(row["actor_net_guid"], row)
        obj = self.roster.registry.get(row["object_net_guid"], (None, None))
        try:
            value, word = self._value(row, opening, obj)
            status = "decoded"
        except WireError as exc:
            status, value, word = str(exc), None, None
        return dict(witness(i, row, value), status=status, anonymous_word=word, component_path=obj[0],
                    class_path=opening and opening["class_path"], checkpoint_index=row.get("checkpoint_index"),
                    checkpoint_id=row.get("checkpoint_id"))


def _objects(registry):
    return {obj: owner for obj, (label, owner) in registry.items() if label in NAMES}


def _probe(objects, owners=None):
    import pyarrow as pa
    import pyarrow.compute as pc

    guids = pa.array(sorted(objects), type=pa.uint32())
    if owners is not None:
        items = pa.array(sorted(owners), type=pa.uint32())
        named = match_labels("field_name", ["Owner"])

    def select(batch):
        obj = pc.is_in(batch["object_net_guid"], guids)
        if owners is None:
            return obj
        owned = pc.and_kleene(pc.is_in(batch["actor_net_guid"], items),
                               pc.or_kleene(named(batch), pc.equal(batch["handle"], 11)))
        return pc.or_kleene(obj, owned)

    return select


def resources(scan, context, ledger):
    """Plan the independent field selection before the cast timeline is read."""
    from .reader import group_slots, union

    roster = context.stream.roster
    objects = _objects(roster.registry)
    items = set(filter(None, objects.values()))
    select = union(_probe(objects, items), group_slots([SCORES], [STATS[KILLS][0]]))
    rows = scan.defer([KILLS], groups=COMPONENTS, mask=select)
    return _resources(rows, objects, items, context, ledger)


def _resources(rows, objects, items, context, ledger):
    roster = context.stream.roster
    decoder = Decoder(roster)
    for i, row in rows:
        actor, path = row["actor_net_guid"], row["group_path"]
        if path in COMPONENTS or row["object_net_guid"] in objects:
            yield decoder.observe(i, row)
        elif path == SCORES or row["field_name"] == KILLS:
            ledger.emit("scores", context.score(i, row))
        elif actor in items and (row["field_name"] == "Owner" or path == roster.actors.opens.get(actor, {}).get("class_path")):
            ledger.emit("owners", context.owner(i, row))


def snapshots(source, history):
    labels = {}
    try:
        for filename in CHECKPOINTS[:5]:
            for _, row in source.records(filename.removesuffix(".parquet"), ("checkpoint_index", "checkpoint_id")):
                snapshot_index(row, labels)
    except InputError as error:
        raise WireError("resource_checkpoint_identity") from error
    schema = read_declarations(source.root, source.info, COMPONENTS)
    registries, actors = checkpoint_registries(source.root, set(labels))
    objects = {key: _objects(registries[key]) for key in labels}
    selected = defaultdict(list)
    probe = _probe({obj for mapping in objects.values() for obj in mapping})
    for i, row in source.fields(groups=COMPONENTS, checkpoint=True, mask=probe):
        key = row["checkpoint_index"]
        if row["group_path"] in COMPONENTS or row["object_net_guid"] in objects[key]:
            selected[key].append((i, row))
    for key in sorted(labels):
        declared = schema[key].members if key in schema else {}
        decoder = Decoder(Roster(source.build, declared, registries[key], actors[key]), key)
        yield history.compare(key, actors[key], [decoder.observe(i, row) for i, row in selected[key]])
