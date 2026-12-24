"""A synthetic main-stream Guide source, target, effect and checkpoint."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.parquet as pq

import blind_cue_fixtures as cues
import blind_effect_fixtures as effects
import blind_fixtures as f
import blind_source_fixtures as src
import test_ability_bindings as inv
import test_combat_actors as actors
import test_extract_ability_outcomes as exports
from test_extract_effect_states import merge
from test_health_sources import HERO
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, packed


def active(t=1000, p=122, *, saved=False):
    item = f.item(number=3, source=0 if saved else 130, effect=9, duration=.75, seconds=1.)
    item[10] = f.member(packed(141), "value_i64", 141)
    return [dict(r, actor_net_guid=20, object_net_guid=28, channel_index=3)
            for _, r in f.delta(1, [(0, item)], t=t, packet=p)]


def fixture(root, *, bad=None):
    body = f.actor(160, inv.AGENT, 9, 3, 2)
    item = f.actor(104, src.GUIDE_ITEM, 13, 60, 6)
    flight = f.actor(120, src.HAWK, 5, 210, 18)
    source = f.actor(130, src.FLASH, 4, 695, 80)
    extra = [body, item, flight, f.actor(120, src.HAWK, 5, 687, 79, "close"), source]
    references = {x["class_path"]: src.REF for x in (body, item, flight, source)}
    references[inv.AGENT] = references[inv.AGENT] | {14: ("PlayerState", 3964024390)}
    declared = merge(effects.fx.declarations(), f.declarations(), cues.roster().declared, references)
    fields = exports.game_rows() + [*actors.records()[:2], actors.row(30, "SpawnedCharacter", 20),
                                    dict(actors.row(20, "PlayerState", 30), group_path=HERO),
                                    actors.row(90, "SpawnedCharacter", 160),
                                    dict(actors.row(80, "PlayerState", 90), group_path=inv.AGENT,
                                         actor_net_guid=160, channel_index=9)]
    for opening, owner in ((item, 160), (flight, 104), (source, 104)):
        fields.extend([src.ref(opening, 11, owner), src.ref(opening, 13, 160)])
    fields.extend(dict(r, actor_net_guid=160, channel_index=9, time_ms=90, packet_id=6)
                  for r in (inv.row(obj=164, h=6, value=166), inv.single(v=104, obj=166)))
    fields.extend(dict(r, actor_net_guid=10, object_net_guid=402) for _, r in cues.command())
    for fn, t, p in ((effects.PLAY, 1000, 121), (effects.STOP, 1750, 150)):
        fields.extend(dict(r, time_ms=t, packet_id=p) for _, r in effects.command(fn))
    fields.extend(active())
    fields.append(f.longest(.75, t=1000, packet=122, actor_net_guid=20, channel_index=3, object_net_guid=28))
    fields.extend(dict(r, actor_net_guid=20, channel_index=3, object_net_guid=28)
                  for _, r in f.delta(0, [], t=1750, packet=151))
    fields.append(f.longest(0., t=1750, packet=151, actor_net_guid=20, channel_index=3, object_net_guid=28))
    fields.extend(exports.cast())
    fields.sort(key=lambda r: (r["time_ms"], r["packet_id"]))
    registry = {**effects.REG, **{a: pair for a, pair in cues.REG.items() if a > 300},
                402: ("ReplayEffect", 10), 164: ("InventoryComponent", 160)}
    if bad == "asset":
        registry[143] = ("/Game/Other", None)
    elif bad:
        wanted = {"cue": cues.AT+".248", "play": effects.PLAY+".249", "manager": "ActiveBlinds",
                  "source": "Instigator", "identity": "UniqueId", "cast": "AbilityCastsThisRound"}
        row = next(r for r in fields if r["field_name"] == wanted[bad])
        row.update(raw_bits=b"private", bit_count=56)
    out = exports.fixture(root, fields, extra=extra, declared=declared, registry=registry)
    moves = [dict(character_net_guid=20, packet_id=119 + i, time_ms=1000 + i*8,
                  timestamp=127+i, pos_x=-1800., pos_y=5., pos_z=3., yaw=180. if i > 2 else 0., pitch=0.)
             for i in (0, 1, 16, 17)]
    pq.write_table(pa.Table.from_pylist(moves), out / "movement.parquet", row_group_size=2)
    return out


def checkpoint(out, *, bad=None):
    cp = dict(checkpoint_index=0, checkpoint_id="test")
    declared = f.declarations()[f.GROUP]
    registry = {i: effects.REG[i] for i in (28, 141, 143)}
    if bad == "asset":
        registry[143] = ("/Game/Other", None)
    rows = active(1250, 1, saved=True)
    if bad == "bits":
        rows[-1]["bit_count"] -= 1
    tables = {
        "fields": rows,
        "net_guids": [dict(net_guid=i, path=name, outer_net_guid=parent) for i, (name, parent) in registry.items()],
        "actors": [f.actor(20, HERO, 3, 1250, 1)],
        "export_groups": [dict(ordinal=0, group_path=f.GROUP, path_name_index=8, declared_slots=15)],
        "export_fields": [dict(group_ordinal=0, path_name_index=8, handle=h, rendered_name=name,
                               compatible_checksum=crc) for h, (name, crc) in declared.items()],
    }
    for key, data in tables.items():
        table = pa.Table.from_pylist([dict(r, **cp) for r in data], schema=CHECKPOINT_FIELD_SCHEMA if key == "fields" else None)
        pq.write_table(table, out / ("checkpoint_" + key + ".parquet"))
