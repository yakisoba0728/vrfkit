"""Direct body, controlled pawn and life evidence at the original blind rows."""
from __future__ import annotations

from effect_participants import _team


def compare(people, entry, source):
    """Keep operator attribution separate from a blind on the operator's body."""
    if entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None:
        return None
    i = entry["first_parent_ordinal"]
    target = people.find(entry["actor_net_guid"], entry, i)
    caster = source and people.find(source["instigator_net_guid"], entry, i)
    if caster and (caster["controlled_pawn"] or caster["body"] != source["body"]):
        caster = None
    own, other = _team(caster), _team(target)
    relation = None
    if (own and other and not target["controlled_pawn"]
            and own["game_state_net_guid"] == other["game_state_net_guid"]):
        if own["team_component_net_guid"] != other["team_component_net_guid"]:
            relation = "enemy"
        elif caster["body"] == target["body"]:
            relation = "self"
        else:
            relation = "ally"
    return {"caster": caster, "target": target, "relation": relation}


def departure(entry, signals):
    """A counter advance and a removal may share a millisecond in separate packets."""
    end = entry["end"]
    a = entry["actor_net_guid"]
    if (entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None
            or not end or a not in signals.bodies):
        return None
    result = signals.at(a, end["time_ms"])
    rows = signals.by_time.get((a, end["time_ms"]), ())
    prior = None
    if len(rows) == 1:
        prior = (rows[0]["physical_row_ordinal"] < end["parent_row_ordinal"]
                 and rows[0]["packet_id"] <= end["packet_id"])
    return dict(result, before_departure=prior)
