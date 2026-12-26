"""Read character halo RPCs and voice requests in a main export.

The sound is a reference to a Wwise event. A request does not establish
playback or the audience that actually heard it. Preserve omitted flags.
"""
from __future__ import annotations

import continuous_effects as effects
import continuous_values as payload
from inventory_slots import BUILDS, reference
from wire_bits import InputError, WireError, check_typed_column, parse_array, same_coordinates

ALL, TEAM, HALO = "TriggerVOLineToAll", "TriggerVOLineToTeam", "UpdateHalosEvent"
VOICE = "/Game/Audio/VOComponent/"
GROUP = VOICE + "BaseVOComponent.BaseVOComponent_C:"
EVENTS = "/Game/WwiseAudio/Events/VO/"
# One team request lives outside VO. Its same-tick Smonk response references
# the BountyHunter component through WaitOnCharacter in all ten observations.
BOUNTY_CHAT = "Play_VO_BountyHunter_MatchS_Chat_BountyHunterSmonk"
BOUNTY_PACKAGE = "/Game/WwiseAudio/Events/Default_Work_Unit/" + BOUNTY_CHAT
BOUNTY_PC = "/Game/Characters/BountyHunter/BountyHunter_PC.BountyHunter_PC_C"
BOUNTY_GROUP = VOICE + "AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache"
BOUNTY_BUILDS = {effects.PREFIX + n for n in ("13.01", "13.02", "13.04", "13.05", "13.10", "13.11")}
MAGE = "/Game/Characters/Mage/Mage_PC.Mage_PC_C"
PAPRIKA = "/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C"
PROTOTYPE = ("/Game/Characters/_Prototypes/SherryPrototypes/Paprika/"
             "AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache")
CHARACTER = "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:"
ROUTES = {ALL: (1, 1677810941), TEAM: (2, 2373596187), HALO: (0, 30883245)}
ACTION = "CommActionEnum", 2753932650
EARLY = {effects.PREFIX + s for s in ("11.06", "11.07", "11.08", "11.09")}
FIRST = effects.SOURCE_FIRST | {effects.PREFIX + n for n in ("12.05", "12.06", "12.07")}
SWITCH_FIELDS = (("Group_4_2284C73E48C4CFE92376BB9EBCB23D16", 4015796765),
                 ("State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", 90970890))
REQUIRED = {"Event", "Priority", "RandomSeed"}
SEED_CHECKSUM = 421145256
TEAM_RANGE, ALL_RANGE = "MustBeInRangeToStart", "Must Be in Range to Start"
TEAM_SWITCH, ALL_SWITCH = "AKSwitchArray", "AkSwitchArray"
PROJECTIONS = {
    **dict.fromkeys(("Event", "Priority", "WaitOnCharacter", "RandomSeed"), "value_i64"),
    **dict.fromkeys(("ToSelf", "ToAllies", "ToEnemies", "ToSpecificAllies", "WaitsOnAnnouncer"), "value_bool"),
    **dict.fromkeys(("QueueTimeout", "InitialDelay", TEAM_RANGE, ALL_RANGE), "value_f64"),
    **dict.fromkeys((TEAM_SWITCH, ALL_SWITCH, "SpecificAllies")),
}


def grouped(fields):
    return effects.split_calls(fields, {ALL + ".Event", TEAM + ".Event", HALO, HALO + "." + ACTION[0]})


def _layout(build, fn, args, switch, seed):
    """Only admit an array argument when its child declarations agree too."""
    slots = {0: ("Event", 2578340958), 1: ("Priority", 3577416193 if build in FIRST else 2146801015),
             2: ("ToSelf", 733345932), 3: ("ToAllies", 1572189330),
             switch - 2: ("QueueTimeout", 2140361407), seed: ("RandomSeed", SEED_CHECKSUM)}
    if build not in effects.INDEXED_SOURCE:
        slots[12] = ("InitialDelay", 591136853)
    if fn == ALL:
        slots.update({4: ("ToEnemies", 58381699), switch - 1: (ALL_RANGE, 1691631813)})
    else:
        slots.update({switch - 1: (TEAM_RANGE, 1715502639), seed - 1: ("WaitsOnAnnouncer", 277614815),
                      seed + 1: ("WaitOnCharacter", 1088825813)})
        if build not in effects.SOURCE_FIRST:
            slots[5] = ("ToSpecificAllies", 2029735694)
            if args.get(seed + 4) == ("SpecificAllies", 32891797):
                slots[seed + 3] = ("SpecificAllies", 2068114329)
    if all(args.get(switch + j) == entry for j, entry in enumerate(SWITCH_FIELDS, 1)):
        slots[switch] = (TEAM_SWITCH if fn == TEAM else ALL_SWITCH, 529631908)
    return effects.signature(fn, slots, args)


def _array(row, handles):
    try:
        capacity, count, fields = parse_array(row["raw_bits"], row["bit_count"], set(handles), canonical=True)
    except InputError as exc:
        raise WireError("voice_array") from exc
    if (count != capacity or count not in (1, 2)
            or [(i, h) for i, h, _, _ in fields] != [(i, h) for i in range(count) for h in handles]):
        raise WireError("voice_array_members")
    return [(raw, width) for _, _, width, raw in fields]


def _string(raw, width):
    size = int.from_bytes(raw[:4], "little", signed=True)
    if not 0 <= size <= 64 or width != 32 + size * 8:
        raise WireError("voice_string_size")
    if size and (size == 1 or raw[-1] or not all(32 <= v <= 126 for v in raw[4:-1])):
        raise WireError("voice_string")
    return raw[4:-1].decode("ascii")


def _switches(row, slot):
    fields = [_string(*v) for v in _array(row, (slot + 1, slot + 2))]
    if fields == ["", ""]:
        return [fields]
    if (len(fields) != 4 or fields[0] != "VOBubbleDownMatchState" or fields[2] != "VOBubbleDownSide"
            or fields[1] not in ("DoingGreat", "DoingPoorly", "Tied") or fields[3] not in ("Attacker", "Defender")):
        raise WireError("voice_switch")
    return [fields[:2], fields[2:]]


def _guid(row):
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def _random_seed(row):
    # _layout verifies the RandomSeed checksum. The optional Int32
    # projection is signed, but the report preserves the unsigned word.
    return payload.scalar(row, "<i", "value_i64") & 0xFFFFFFFF


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.switch = 7 if build in EARLY else 8
        self.seed = 12 if build in EARLY else 13 if build in FIRST else 14
        self.layouts = {fn: _layout(build, fn, declared.get(GROUP + fn, {}), self.switch, self.seed)
                        for fn in (TEAM, ALL)}

    def _actor(self, actor, row):
        active = self.actors.at(actor, row)
        if not active or actor & 1 or not active["class_path"].endswith("_PC_C"):
            raise WireError("voice_character")
        return active

    def _component(self, obj):
        label, actor = self.registry.get(obj, (None, None))
        if not obj or obj == actor or obj & 1 or not label or not label.endswith("VOComponent") or not actor:
            raise WireError("voice_component")
        return label, actor

    def _event(self, row, fn, character):
        guid = _guid(row)
        name, pkg = self.registry.get(guid, (None, None))
        path, outer = self.registry.get(pkg, (None, None))
        chat = (self.build in BOUNTY_BUILDS and fn == TEAM and character == BOUNTY_PC
                and row["group_path"] == BOUNTY_GROUP and name == BOUNTY_CHAT and path == BOUNTY_PACKAGE)
        if (not guid & 1 or not pkg or not pkg & 1 or outer is not None or not name or not name.startswith("Play_")
                or not path or not (path.startswith(EVENTS) or chat) or path.rsplit("/", 1)[-1] != name):
            raise WireError("voice_event")
        return {"event_net_guid": guid, "event_name": name, "event_package": path}

    def _halo(self, rows, actor):
        _, first = rows[0]
        if (len(rows) != 1 or not same_coordinates(first, first) or first["object_net_guid"] is not None
                or first["group_path"] != actor["class_path"] + effects.SUFFIX):
            raise WireError("halo_actor")
        check_typed_column(first, None if first["field_name"] == HALO else "value_i64", "halo_projection")
        if first["field_name"] == HALO:
            if first["compatible_checksum"] is not None or payload.small(first, 9, "value_i64"):
                raise WireError("halo_empty")
            return None
        if (first["field_name"] != HALO + "." + ACTION[0] or first["compatible_checksum"] != ACTION[1]
                or self.declared.get(CHARACTER + HALO, {}).get(0) != ACTION):
            raise WireError("halo_action")
        return payload.small(first, 7, "value_i64")

    def _voice(self, rows, fn, character):
        _, first = rows[0]
        group, obj = first["group_path"], first["object_net_guid"]
        label, actor = self._component(obj)
        prototype = group == PROTOTYPE and character == PAPRIKA
        if (actor != first["actor_net_guid"] or not (group.startswith(VOICE) or prototype)
                or not group.endswith("." + label + "_C" + effects.SUFFIX)):
            raise WireError("voice_origin")
        need = REQUIRED | {"ToEnemies"} if fn == ALL else REQUIRED
        args = effects.command_parameters(rows, self.layouts[fn], need, PROJECTIONS, reason="effect_scalar_value")

        def flag(key):
            if key not in args:
                return None
            if payload.small(args[key], 1, "value_bool") != 1:
                raise WireError("voice_flag")
            return True

        def number(key):
            return payload.scalar(args[key], "<d", "value_f64") if key in args else None

        wait = other = allies = None
        if "WaitOnCharacter" in args:
            wait = _guid(args["WaitOnCharacter"])
            _, other = self._component(wait)
            self._actor(other, first)
            if other == actor:
                raise WireError("voice_wait")
        if "SpecificAllies" in args:
            allies = [reference(*v) for v in _array(args["SpecificAllies"], (self.seed + 4,))]
            if "ToSpecificAllies" not in args or len(set(allies)) != 2 or actor not in allies:
                raise WireError("voice_allies")
            for who in allies:
                self._actor(who, first)
        switch = TEAM_SWITCH if fn == TEAM else ALL_SWITCH
        return {**self._event(args["Event"], fn, character), "component_net_guid": obj, "component_path": label,
                "priority": payload.small(args["Priority"], 3, "value_i64"),
                "random_seed": _random_seed(args["RandomSeed"]),
                "to_self": flag("ToSelf"), "to_allies": flag("ToAllies"), "to_enemies": flag("ToEnemies"),
                "to_specific_allies": flag("ToSpecificAllies"), "specific_allies": allies,
                "waits_on_announcer": flag("WaitsOnAnnouncer"), "wait_component_net_guid": wait,
                "wait_character_net_guid": other, "initial_delay": number("InitialDelay"),
                "queue_timeout": number("QueueTimeout"),
                "must_be_in_range_to_start": number(TEAM_RANGE if fn == TEAM else ALL_RANGE),
                "switches": _switches(args[switch], self.switch) if switch in args else None}

    def decode(self, rows):
        if not rows or self.build not in BUILDS:
            raise WireError("voice_build_or_rows")
        _, first = rows[0]
        actor = self._actor(first["actor_net_guid"], first)
        fn = (first["field_name"] or "").partition(".")[0]
        h, crc = ROUTES.get(fn, (None, None))
        if fn == HALO and actor["class_path"] == MAGE:
            h = 1
        if (h is None or first["handle"] != h or first["channel_index"] != actor["channel_index"]
                or self.declared.get(first["group_path"], {}).get(h) != (fn, crc)):
            raise WireError("voice_route")
        params = ({"action": self._halo(rows, actor)} if fn == HALO
                  else self._voice(rows, fn, actor["class_path"]))
        return {"function": fn, "character_net_guid": first["actor_net_guid"], "character_class": actor["class_path"],
                "character_open_ordinal": actor["physical_row_ordinal"], **params}
