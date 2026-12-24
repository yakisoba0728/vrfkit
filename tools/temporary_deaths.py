"""Whole game-state temporary-death calls and the damage response they carry."""
from __future__ import annotations

from combat_reports import _typed
from continuous_effects import COORDINATES, PREFIX
from continuous_values import small
from damage_arrays import LIFE
from damage_calls import read_value
from inventory_slots import reference
import life_calls
import temporary_sections as sections
from temporary_signatures import DIRECT, OLD, POINT, ROUTES, fields
from wire_bits import ExactBits, WireError

# No attacker. This shape has no damage array, the negative maximum f32
# timestamp and an origin with only Y possibly nonzero. Treat the bits as
# framing only. They can represent values far outside any plausible map.
EMPTY = dict(DamageTaken=0., DamageDealt=0., bDamageKilledTarget=False, bAliveAfterDamage=True,
             EventInstigator=0, DamageCauser=0, DamageOrigin=None, EquippableUsed=0, DamageType=0,
             EventInstigatorPawn=0, DamagerPlayerState=0, RegionalDamage=5, Character=0,
             NetTimestamp=-3.4028234663852886e38, RespawnNumber=-1, LifeChangeEventIndex=0,
             VictimRespawnNumber=0, bEquippableUsedZoomed=False, bEquippableUsedInFocusMode=False)
WIDTHS = {1, 8, 15, 18, 21, 23, 24, *range(27, 47)}


def _placeholder(row):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    n = bits.read(6)
    if n not in WIDTHS or not bits.read(1) or bits.read(n):
        raise WireError("down_origin")
    sign = 1 << (n-1)
    y = (bits.read(n) ^ sign) - sign
    if bits.read(n) or 1 + (y if y >= 0 else ~y).bit_length() != n or (n == 1 and y):
        raise WireError("down_origin")
    bits.finish()
    if bits.end % 8 and bits.raw[-1] >> (bits.end % 8):
        raise WireError("down_padding")
    return n


def _parameters(rows, version, fn, declared):
    valid, needed = fields(version, fn, declared)
    start, first = rows[0]
    result, children = {}, []
    last = -1
    for offset, (i, r) in enumerate(rows):
        if i != start + offset or any(r[k] != first[k] for k in COORDINATES):
            raise WireError("down_coordinates")
        name = r["field_name"] or ""
        if name.startswith(fn + ".LifeChangeEvents["):
            children.append(r)
            continue
        slot, key = valid.get((name, r["compatible_checksum"]), (-1, None))
        if slot <= last or (children and key != LIFE):
            raise WireError("down_parameter")
        if key == LIFE:
            _typed(r, None)
            result[key] = sections.read(r, fn, slot, version, children, point=fn == POINT)
            children = []
        else:
            result[key] = r
        last = slot
    if children or not needed <= result.keys():
        raise WireError("down_missing")
    return result


def _outer(args):
    gun = args.pop("outer_equippable", None)
    equip = None
    if gun:
        _typed(gun, "value_i64")
        equip = reference(gun["raw_bits"], gun["bit_count"], gun["value_i64"])
        if not equip or equip & 1 or gun["bit_count"] not in (16, 24):
            raise WireError("down_equippable")
    recover = args.pop("bRecoversInstantly", None)
    if recover:
        _typed(recover, "value_bool")
        if not small(recover, 1, "value_bool"):
            raise WireError("down_instant")
    return equip, True if recover else None


def _damage(roster, first, event, args):
    dealer = event["dealer"]
    damage = {}
    for key, row in args.items():
        if key == LIFE:
            damage[key] = row
            continue
        _typed(row, "value_i64" if key == "EquippableUsed" else None)
        if key == "DamageOrigin" and not dealer:
            event["unlocated_origin_bits_per_axis"] = _placeholder(row)
            damage[key] = None
        else:
            damage[key] = read_value(row, key)
    event["damage"] = damage
    if not dealer:
        expected = EMPTY | {k: 0 for k in ("DamageIconOverride", "KillCreditPlayerState") if k in damage}
        if (event["function"] != DIRECT or event["equippable_net_guid"] is not None
                or not event["recovers_instantly"] or damage != expected):
            raise WireError("down_placeholder")
        return
    target = event["target"]["character_net_guid"]
    if (damage["Character"] != target or damage["EventInstigatorPawn"] != dealer["character_net_guid"]
            or damage["DamagerPlayerState"] != dealer["player_state_net_guid"]):
        raise WireError("down_participants")
    if (damage.get("KillCreditPlayerState") or damage["EquippableUsed"] != (event["equippable_net_guid"] or 0)
            or damage["bDamageKilledTarget"] or not damage["bAliveAfterDamage"]
            or damage["RespawnNumber"] != damage["VictimRespawnNumber"] or damage["RespawnNumber"] < 0
            or damage["LifeChangeEventIndex"] <= 0 or damage["NetTimestamp"] <= 0
            or damage["DamageTaken"] <= 0 or damage["DamageDealt"] <= 0 or LIFE not in damage):
        raise WireError("down_damage")
    if event["function"] == POINT and not -1 <= min(damage["DamageDirection"]) < 1:
        raise WireError("down_direction")
    changes = damage[LIFE]
    residual = damage["DamageTaken"] + sum(item["DeltaLife"] for item in changes)
    if abs(residual) > 1e-5 or bool(event["recovers_instantly"]) != (changes[-1]["LifeResult"] == 100.):
        raise WireError("down_life")
    event.update(life_residual=residual, sections=sections.identify(roster, first, target, changes))


def decode(roster, rows):
    if not rows or not roster.build.startswith(PREFIX):
        raise WireError("down_call")
    i, first = rows[0]
    fn = (first["field_name"] or "").partition(".")[0]
    if fn not in ROUTES:
        raise WireError("down_route")
    opening = life_calls.route(roster, first, fn, *ROUTES[fn])
    args = _parameters(rows, roster.build.removeprefix(PREFIX), fn, roster.declared)
    target = life_calls.player(roster, first, i, args.pop("DownedPlayer"))
    source = args.pop("DamagerPlayer", None)
    dealer = life_calls.player(roster, first, i, source) if source else None
    equip, instant = _outer(args)
    event = dict(function=fn, game_open_ordinal=opening, target=target, dealer=dealer, equippable_net_guid=equip,
                 recovers_instantly=instant, damage=None, legacy_response_byte=None,
                 life_residual=None, sections=None, unlocated_origin_bits_per_axis=None)
    if fn == OLD:
        response = args.get("DamageResponse")
        if not instant or bool(dealer) != bool(response) or bool(response) != bool(equip):
            raise WireError("down_legacy")
        if response:
            _typed(response, None)
            if response["bit_count"] != 8 or response["raw_bits"] != b"\0":
                raise WireError("down_response")
            event["legacy_response_byte"] = 0
    else:
        _damage(roster, first, event, args)
    return event
