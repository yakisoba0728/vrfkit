"""Per-cast utility summaries, ranked from the tail when identities repeat."""
from __future__ import annotations

from collections import Counter, defaultdict
from copy import deepcopy

from ..parquet import Export
from ..parquet.ability_history import EFFECT
from ..parquet.cast_statistics import BAD_POINTS, DISAGREE, UNKNOWN, layout, replay
from ..parquet.player_identity import manifest_subjects
from ..wire import InputError

MISSING = "exports whose build declares no ability statistics component"
DUPLICATES = "casts that share an identity with an older cast"
INCOMPLETE = "elements without an identity"
NO_TARGET = "affected players without a subject"
NO_PLAYER = "player ids not in the manifest"
COUNTS = ("child rows", "array windows", "array windows that did not parse",
          "AffectedTargetsArray windows with a zero trailer", "array windows with no child rows",
          "EffectLocations windows", "EffectLocations windows with a spared empty trailer",
          BAD_POINTS, "EffectLocations element rows", DISAGREE, UNKNOWN, INCOMPLETE, DUPLICATES,
          NO_TARGET, NO_PLAYER, MISSING)


def _observe(item, cast, witness):
    item.setdefault("first_source", witness)
    history = item.setdefault("history", {})
    sources = item["location_sources"] = []
    for index, point in enumerate(cast.locations):
        if point is None:
            sources.append(None)
            continue
        writer = cast.writers.get(index)
        if not writer:
            raise InputError("missing cast location writer")
        data = history.setdefault((index, point), {"first": witness})
        if data.get("writer") != writer:
            data.update(writer=writer, last=witness)
        sources.append(data["last"])


def _history(source, shape, counts, observations):
    entries = {}
    for actor, ms, casts, witness in replay(source, shape, counts, observations=observations):
        same = defaultdict(list)
        for cast in casts:
            head = cast.header
            key = tuple(head.get(k) for k in ("player", "round", "cast_time", "slot"))
            if None in key:
                counts[INCOMPLETE] += 1
            else:
                same[(*key, actor, head.get("cast_location"))].append(cast)
        for identity, group in same.items():
            for rank, cast in enumerate(reversed(group)):
                player, round_id, time, slot, owner, point = identity
                key = (player, round_id, time, slot, owner, rank, point)
                if key not in entries:
                    counts[DUPLICATES] += rank > 0
                    entries[key] = dict(first_seen_ms=ms)
                item = entries[key]
                item.update(last_seen_ms=ms, cast=deepcopy(cast))
                if witness:
                    _observe(item, cast, witness)
    for key in sorted(entries, key=lambda k: k[:6]):
        yield key[4], entries[key]


def _record(actor, entry, subjects, counts):
    cast = entry["cast"]
    head = cast.header
    counts[NO_PLAYER] += head["player"] not in subjects.values()
    point = head.get("cast_location") or (None,) * 3
    result = dict(component_actor_net_guid=actor, player_uuid=head["player"], cast_x=point[0],
                  cast_y=point[1], cast_z=point[2], first_seen_ms=entry["first_seen_ms"],
                  last_seen_ms=entry["last_seen_ms"], effects=[],
                  effect_locations=[dict(zip("xyz", p)) if p else None for p in cast.locations])
    result.update({k: head.get(k) for k in ("slot", "round", "round_phase", "cast_time", "destroyed_count")})
    for effect in cast.effects:
        targets = []
        for target in effect["targets"]:
            guid = target.get("player_state_net_guid")
            subject = subjects.get(guid)
            counts[NO_TARGET] += subject is None
            targets.append(dict(player_state_net_guid=guid, subject=subject, value=target.get("value")))
        result["effects"].append(dict(affected_targets=targets, **{k: effect.get(k) for k in EFFECT.values()}))
    if "history" in entry:
        result.update(first_source=entry["first_source"], location_sources=entry["location_sources"],
                      location_history=[dict(location_index=j, position=dict(zip("xyz", p)), first_source=h["first"])
                                        for (j, p), h in entry["history"].items()])
    return result


def build(source: Export, *, observations=False) -> dict:
    shape = layout(source)
    subjects = manifest_subjects(source.info)
    counts = Counter(dict.fromkeys(COUNTS, 0))
    counts[MISSING] = int(shape is None)
    casts = [_record(actor, item, subjects, counts) for actor, item in _history(source, shape, counts, observations)]
    effects = [e for c in casts for e in c["effects"]]
    labels = Counter(e["localized_stat"] for e in effects)
    summary = dict(casts=len(casts), effects=len(effects), players=len({c["player_uuid"] for c in casts}),
                   affected_targets=sum(len(e["affected_targets"]) for e in effects),
                   effect_locations=sum(len(c["effect_locations"]) for c in casts),
                   effects_by_localized_stat={k: labels[k] for k in sorted(labels, key=str)})
    report = dict(schema_version=1, build=source.info.get("replay_build"), summary=summary, counts=dict(counts), casts=casts)
    if shape and shape.targets is None:
        report["undeclared_arrays"] = (["Effects"] if shape.effects is None else []) + ["AffectedTargetsArray"]
    return report
