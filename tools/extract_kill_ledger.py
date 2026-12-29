"""Join declared character-death events to component-local KillData evidence.

word0 identifies the instigator pawn. Compare the legacy two-player join
with a separate victim, round and time join before inferring agreement with
the KillData owner. Each join requires mutual uniqueness.
"""
from __future__ import annotations

from collections import Counter, defaultdict
import math
from pathlib import Path
import struct

import pyarrow.compute as pc
import pyarrow.parquet as pq

import extract_kill_observations as observation_extractor, kill_state
from atomic_io import count_lines, run_json_cli, sha256_file as file_sha, source_hashes
from domain_lifetimes import LIFETIME_COLUMNS, Dormancy
from domain_report import source_files
from export_scan import is_u32, read_events
from wire_bits import (InputError, column_records, exact_ref, iter_selected, raw_hex, require_projection,
                       require_u32_keys, text_mask, valid_window)

MAX_REPLICATION_LAG_MS = 50
#: This file and the modules it runs, hashed as provenance and refused as --out.
SOURCE_NAMES = source_files(__file__)
DEATH_NAME = 'EReplayEventGroup::CharacterDeath'
ROUND_NAME = 'EReplayEventGroup::RoundStart'
# Payload words, tag and exact public enum spelling (adapter_contract.rs).
EVENT_LAYOUTS = {
    "roundStarted": (1, 2, ROUND_NAME),
    "switchTeams": (1, 3, "EReplayEventGroup::SwitchTeams"),
    "spikePlanted": (0, 4, "EReplayEventGroup::SpikePlanted"),
    "spikeDefused": (0, 5, "EReplayEventGroup::SpikeDefused"),
    "spikeExploded": (0, 6, "EReplayEventGroup::SpikeExploded"),
    "characterDeath": (2, 8, DEATH_NAME),
    "characterUltimateUsed": (1, 11, "EReplayEventGroup::CharacterUltimateUsed"),
}
_BY_NAME = {name: group for group, (_, _, name) in EVENT_LAYOUTS.items()}
_BY_TAG = {tag: group for group, (_, tag, _) in EVENT_LAYOUTS.items()}
IDENTITY_STATUSES = (
    'resolved', 'absent_reference', 'null_reference', 'lifecycle_time_regression',
    'event_time_lifecycle_boundary', 'no_prior_actor_open', 'ambiguous_actor_lifecycle',
    'actor_closed', 'non_character_actor', 'event_time_mapping_boundary',
    'no_prior_player_state', 'ambiguous_player_state', 'untyped_player_state',
    'null_player_state', 'unvalidated_payload',
)


class ActorIdentityIndex:
    """Resolve top-level PlayerState within the active actor lifetime."""

    def __init__(self, actors, player_states):
        self.lifecycle = defaultdict(list)
        self.properties = defaultdict(list)
        self.invalid_order = set()
        self.wakes = 0
        dormancy, last = Dormancy(), {}
        for ordinal, row in enumerate(actors):
            guid = row['actor_net_guid']
            if guid is None:
                continue
            require_u32_keys(ordinal, row, "actors", "actor_net_guid")
            if "channel_index" in row:
                require_u32_keys(ordinal, row, "actors", "channel_index")
            if row['event'] not in ('open', 'close', 'dormant'):
                raise InputError('unknown actor lifecycle event')
            coordinate = (row['time_ms'], row['packet_id'])
            if not all(map(is_u32, coordinate)):
                self.invalid_order.add(guid)
                continue
            if guid in last and (coordinate[0] < last[guid][0] or coordinate[1] < last[guid][1]):
                self.invalid_order.add(guid)
            last[guid] = coordinate
            event = row["event"]
            woke = dormancy.continues(guid, event)
            if event == "dormant":
                continue
            previous = self.lifecycle[guid]
            channel = (*coordinate, row.get("channel_index"))
            if woke:
                if previous[-1]["event"] == "open" and previous[-1]["class_path"] == row["class_path"]:
                    previous[-1]["channels"].append(channel)
                    self.wakes += 1
                    continue
                event = "conflict"
            previous.append({'coordinate': coordinate,
                             'event': event, 'class_path': row['class_path'],
                             'source_row': ordinal, 'channels': [channel]})
        self._mappings_from(player_states)

    @classmethod
    def read(cls, export):
        fields = export / "fields.parquet"
        with pq.ParquetFile(export / "actors.parquet", pre_buffer=False) as source:
            # Read every column as before, converting only lifecycle values.
            # A missing channel remains different from a present null.
            require_projection(source, None)
            names = [k for k in LIFETIME_COLUMNS if k in source.schema_arrow.names]
            batches = source.iter_batches(batch_size=8192, use_threads=False)
            rows = (row for batch in batches for row in column_records(batch.select(names)))
            try:
                index = cls(rows, ())
            except (KeyError, InputError, TypeError):
                # Both source scans used to finish before actor validation.
                for _ in batches:
                    pass
                player_state_rows(fields)
                raise
        index._mappings_from(player_state_rows(fields))
        return index

    def _mappings_from(self, player_states):
        for ordinal, row in player_states:
            if row['field_name'] != 'PlayerState' or row['object_net_guid'] is not None:
                continue
            require_u32_keys(ordinal, row, "fields", "actor_net_guid")
            for key in ("time_ms", "packet_id", "channel_index"):
                if row.get(key) is not None:
                    require_u32_keys(ordinal, row, "fields", key)
            value = row['value_i64']
            if value is not None and not is_u32(value):
                raise InputError('PlayerState column is not a u32 reference')
            self.properties[row['actor_net_guid']].append(dict(row, source_row=ordinal))

    def resolve(self, guid, timestamp):
        result = {'pawn_ref': guid, 'player_state_ref': None}

        def unresolved(reason):
            return dict(result, status=reason)

        if guid is None:
            return unresolved('absent_reference')
        if not is_u32(guid) or not is_u32(timestamp):
            raise InputError('invalid event identity coordinates')
        if guid == 0:
            return unresolved('null_reference')
        if guid in self.invalid_order:
            return unresolved('lifecycle_time_regression')
        lifetime = self.lifecycle.get(guid, [])
        if any(x['coordinate'][0] == timestamp for x in lifetime):
            return unresolved('event_time_lifecycle_boundary')
        prior = [x for x in lifetime if x['coordinate'][0] < timestamp]
        if not prior:
            return unresolved('no_prior_actor_open')
        last = max(x['coordinate'] for x in prior)
        boundaries = [x for x in prior if x['coordinate'] == last]
        if len(boundaries) != 1:
            return unresolved('ambiguous_actor_lifecycle')
        opened = boundaries[0]
        if opened['event'] != 'open':
            return unresolved('actor_closed' if opened['event'] == 'close' else 'ambiguous_actor_lifecycle')
        result.update(actor_class=opened['class_path'], actor_open_row=opened['source_row'])
        if not (opened['class_path'] or '').startswith('/Game/Characters/'):
            return unresolved('non_character_actor')
        samples, uncertain = self._mappings(guid, opened, timestamp)
        if any(x['time_ms'] == timestamp for x in samples):
            return unresolved('event_time_mapping_boundary')
        if not samples:
            return unresolved('no_prior_player_state')
        if uncertain:
            return unresolved('ambiguous_player_state')
        latest = max((x['time_ms'], x['packet_id']) for x in samples)
        latest_rows = [x for x in samples if (x['time_ms'], x['packet_id']) == latest]
        values = {x['value_i64'] for x in latest_rows}
        if len(values) != 1:
            return unresolved('ambiguous_player_state')
        value = next(iter(values))
        result.update(mapping_field_rows=[x['source_row'] for x in latest_rows],
                      mapping_time_ms=latest[0], mapping_packet_id=latest[1])
        if value is None:
            return unresolved('untyped_player_state')
        for row in latest_rows:
            if any(row[k] is not None for k in ('value_f64', 'value_bool', 'value_str')):
                raise InputError('PlayerState has conflicting typed columns')
            raw, bits = row.get('raw_bits'), row.get('bit_count')
            if not valid_window(raw, bits) or exact_ref(raw, bits) != value:
                raise InputError('PlayerState typed value disagrees with raw reference')
        if value == 0:
            return unresolved('null_player_state')
        return dict(result, player_state_ref=value, status='resolved')

    def _mappings(self, guid, opened, timestamp):
        """Do not resolve through a malformed mapping or a wake on a different channel."""
        start, first = opened["coordinate"]
        rows, uncertain = [], False
        for row in self.properties.get(guid, ()):
            time, packet = row["time_ms"], row["packet_id"]
            if row["group_path"] != opened["class_path"] or time is not None and time > timestamp:
                continue
            if time is None or packet is None:
                uncertain = True
                continue
            if time < start or packet < first:
                uncertain |= time > start or packet > first
                continue
            channel = next(c for t, p, c in reversed(opened["channels"]) if t <= time and p <= packet)
            if (channel is not None and row.get("channel_index") != channel
                    or rows and (time < rows[-1]["time_ms"] or packet < rows[-1]["packet_id"])):
                uncertain = True
            rows.append(row)
        return rows, uncertain


def event_candidate(row, *groups):
    """Retain a damaged label for diagnostics. A candidate still needs full validation."""
    group, name, tag = row.get("group"), row.get("payload_name"), row.get("payload_tag")
    if isinstance(group, str) and group in groups:
        return group
    if isinstance(name, str) and (expected := _BY_NAME.get(name)) in groups:
        return expected
    if type(tag) is int and (expected := _BY_TAG.get(tag)) in groups:
        return expected
    return None


def read_candidates(export, *groups, all_columns=False, consume=list):
    return read_events(export / "events.parquet", groups, layouts=EVENT_LAYOUTS, all_columns=all_columns,
                       consume=consume)


def event_items(events):
    """Walk either the full stream or selected rows keyed by their original ordinals."""
    return events.items() if isinstance(events, dict) else enumerate(events)


def event_issue(row, group, mismatch="payload_group"):
    if row.get("group") != group:
        return mismatch
    return validate_event_payload(row, *EVENT_LAYOUTS[group])


def validate_event_payload(row, word_count, expected_tag, expected_name):
    """Check the whole measured event payload, independently of its columns."""
    raw = row['raw_payload']
    if raw is not None and not isinstance(raw, (bytes, bytearray)):
        raise InputError('expected a binary event payload')
    string_offset = 8 + 4*word_count
    if (raw is None or type(row['payload_size']) is not int
            or len(raw) != row['payload_size'] or len(raw) < string_offset+4):
        return 'payload_size'
    tag = struct.unpack_from('<I', raw)[0]
    length = struct.unpack_from('<i', raw, string_offset-4)[0]
    if tag != expected_tag or type(row['payload_tag']) is not int or row['payload_tag'] != tag:
        return 'payload_tag'
    for index in range(2):
        value = row['word'+str(index)]
        if index < word_count:
            if type(value) is not int or value != struct.unpack_from('<I', raw, 4+4*index)[0]:
                return 'payload_words'
        elif value is not None:
            return 'payload_words'
    width = length if length > 0 else -2*length
    if not 0 < width <= 65536 or len(raw) != string_offset+width+4:
        return 'payload_string_length'
    text = raw[string_offset:string_offset+width]
    terminator = b'\x00' if length > 0 else b'\x00\x00'
    if not text.endswith(terminator):
        return 'payload_string_terminator'
    try:
        name = text[:-len(terminator)].decode('utf-8' if length > 0 else 'utf-16-le')
    except UnicodeDecodeError:
        return 'payload_string_encoding'
    if name != expected_name or row['payload_name'] != name:
        return 'payload_name'
    seconds = struct.unpack('<f', raw[-4:])[0]
    if not math.isfinite(seconds) or row['payload_seconds'] is None:
        return 'payload_seconds'
    if (type(row['payload_seconds']) is not float
        or struct.pack('<d', row['payload_seconds']) != struct.pack('<d', float(seconds))):
        return 'payload_seconds_column'
    time_ms = row['time1']
    end = row.get('time2', time_ms)
    if (type(time_ms) is not int or not 0 <= time_ms <= 0xFFFFFFFF or abs(seconds*1000-time_ms) > 1.001
            or type(end) is not int or end != time_ms):
        return 'payload_time'
    return None


def validate_death_payload(row):
    return validate_event_payload(row, *EVENT_LAYOUTS["characterDeath"])


def resolve_round(rounds, timestamp):
    """Use one strictly prior validated round start; never infer event order."""
    if not is_u32(timestamp):
        return {'status':'invalid_event_time', 'round_number':None}
    if any(not is_u32(row['time1']) for row in rounds):
        return {'status':'unorderable_round', 'round_number':None}
    if any(row['time1'] == timestamp for row in rounds):
        return {'status':'event_time_round_boundary', 'round_number':None}
    prior = [row for row in rounds if row['time1'] < timestamp]
    if not prior:
        return {'status':'no_prior_round', 'round_number':None}
    latest_time = max(row['time1'] for row in prior)
    latest = [row for row in prior if row['time1'] == latest_time]
    if len(latest) != 1:
        return {'status':'ambiguous_round', 'round_number':None}
    row = latest[0]
    return {'status':'resolved' if row['payload_issue'] is None else 'unvalidated_round',
            'round_number':row['word0'] if row['payload_issue'] is None else None,
            'round_event_row_ordinal':row['event_row_ordinal']}


def joinable(death, *, require_instigator=True):
    return (death["payload_issue"] is None
            and (not require_instigator or death["killer_identity"]["status"] == "resolved")
            and death["victim_identity"]["status"] == death["round_identity"]["status"] == "resolved")


def match_deaths(deaths, complete_main, *, require_instigator=True):
    """Require exactly one candidate on each side, without consuming greedily."""
    by_pair = defaultdict(list)
    for index, death in enumerate(deaths):
        if joinable(death, require_instigator=require_instigator):
            state = death["killer_identity"]["player_state_ref"] if require_instigator else None
            by_pair[state, death["victim_identity"]["player_state_ref"],
                    death["round_identity"]["round_number"]].append(index)
    candidates, reverse = [], defaultdict(list)
    for index, observation in enumerate(complete_main):
        pair = (observation["actor_net_guid"] if require_instigator else None,
                observation["members"]["victim_ref"], observation["members"]["round_number"])
        observation_time = observation.get('time_ms')
        matches = []
        if type(observation_time) is int:
            matches = [i for i in by_pair.get(pair, [])
                       if 0 <= observation_time-deaths[i]['time1'] <= MAX_REPLICATION_LAG_MS]
        candidates.append(matches)
        for i in matches:
            reverse[i].append(index)
    return [(index, options[0]) for index, options in enumerate(candidates)
            if len(options) == 1 and len(reverse[options[0]]) == 1], candidates, dict(reverse)


def _joins(deaths, complete, source_indices, entities, *, require_instigator):
    pairs, candidates, reverse = match_deaths(deaths, complete, require_instigator=require_instigator)
    by_event = {event: observation for observation, event in pairs}
    field = "killdata_join" if require_instigator else "victim_time_join"
    for index, death in enumerate(deaths):
        options = reverse.get(index, ())
        entry = {"status": "ambiguous" if options else "no_candidate",
                 "candidate_observation_indices": [source_indices[i] for i in options]}
        if index in by_event:
            i = by_event[index]
            observation = complete[i]
            entry.update(status="matched", observation_source_index=source_indices[i],
                         entity_index=entities[observation["object_net_guid"], observation["element_index"]],
                         replication_lag_ms=observation["time_ms"] - death["time1"])
            if not require_instigator:
                identity = death["killer_identity"]
                entry["instigator_matches_owner"] = (
                    identity["player_state_ref"] == observation["actor_net_guid"]
                    if identity["status"] == "resolved" else None)
        death[field] = entry
    return dict(pairs), candidates


def player_state_rows(path):
    """Preserve physical field ordinals while selecting top-level properties."""
    columns = ['actor_net_guid','object_net_guid','group_path','field_name','time_ms','packet_id','channel_index',
               'value_i64','value_f64','value_bool','value_str','raw_bits','bit_count']
    return list(iter_selected(path, columns, lambda b: pc.and_(
        text_mask(b, 'field_name', pc.equal, 'PlayerState'), pc.is_null(b['object_net_guid']))))


def _event(row, **metadata):
    record = dict(row, **metadata)
    record["raw_payload_hex"] = raw_hex(record.pop("raw_payload"))
    if type(record.get("payload_seconds")) is float and not math.isfinite(record["payload_seconds"]):
        record["payload_seconds"] = None
    return record


def _read_events(export, identity, counts):
    events = read_candidates(export, "roundStarted", "characterDeath", all_columns=True)
    rounds, deaths = [], []
    for i, row in events:
        if event_candidate(row, "roundStarted"):
            issue = event_issue(row, "roundStarted")
            rounds.append(_event(row, event_row_ordinal=i, payload_issue=issue))
    for i, row in events:
        if not event_candidate(row, "characterDeath"):
            continue
        issue = event_issue(row, "characterDeath")
        sides = []
        for side, guid in (("killer", row["word0"]), ("victim", row["word1"])):
            result = (identity.resolve(guid, row["time1"]) if issue is None else
                      {"status": "unvalidated_payload", "pawn_ref": guid, "player_state_ref": None})
            counts[side + ":" + result["status"]] += 1
            sides.append(result)
        killer, victim = sides
        relation = "unresolved"
        if killer["status"] == victim["status"] == "resolved":
            same = killer["player_state_ref"] == victim["player_state_ref"]
            relation = "same_player_state" if same else "distinct_player_states"
        record = _event(row)
        record.update(event_row_ordinal=i, payload_issue=issue, killer_identity=killer, victim_identity=victim,
                      identity_relation=relation, round_identity=resolve_round(rounds, row["time1"]))
        deaths.append(record)
    return rounds, deaths


def extract(export):
    """Return all death events, validated state, and explicit unmatched records."""
    export = Path(export)
    sources = source_hashes(SOURCE_NAMES)
    inputs, manifest_hash = observation_extractor.input_hashes(export, file_sha, 'events')
    observations = observation_extractor.extract(export, hashes=(inputs, manifest_hash))
    projection = kill_state.project_kill_state(observations)
    identity = ActorIdentityIndex.read(export)
    identity_counts = Counter({side+':'+status: 0 for side in ('killer', 'victim')
                               for status in IDENTITY_STATUSES})
    rounds, deaths = _read_events(export, identity, identity_counts)
    complete_indices = [i for i,x in enumerate(observations['observations'])
                        if x['source_table']=='fields' and x['members_complete']]
    complete = [observations['observations'][i] for i in complete_indices]
    entity_indices = {(x['key']['object_net_guid'],x['key']['element_index']):i
                      for i,x in enumerate(projection['entities'])}
    args = deaths, complete, complete_indices, entity_indices
    pairs, candidates = _joins(*args, require_instigator=True)
    victim_pairs, by_victim = _joins(*args, require_instigator=False)
    agreements = Counter(deaths[j]["victim_time_join"]["instigator_matches_owner"]
                         for j in victim_pairs.values())
    unmatched = []
    for i, observation in enumerate(complete):
        if i in pairs:
            continue
        context = []
        for j in by_victim[i]:
            death = deaths[j]
            state = death["killer_identity"].get("player_state_ref")
            if joinable(death) and state != observation["actor_net_guid"]:
                context.append({"event_row_ordinal": death["event_row_ordinal"],
                                "event_killer_player_state_ref": state,
                                "replication_lag_ms": observation["time_ms"] - death["time1"]})
        unmatched.append(dict(observation_source_index=complete_indices[i],
                              entity_index=entity_indices[observation["object_net_guid"], observation["element_index"]],
                              status="no_candidate" if not candidates[i] else "ambiguous",
                              candidate_event_row_ordinals=[deaths[j]["event_row_ordinal"] for j in candidates[i]],
                              different_killer_same_victim_context=context))
    if (inputs, manifest_hash) != observation_extractor.input_hashes(export, file_sha, 'events'):
        raise InputError('source export changed during ledger extraction')
    return {
        'schema_version':1,'kind':'vrfkit_character_death_ledger',
        'provenance':{'export_id':export.name,'replay_build':observations['provenance']['replay_build'],
                      'input_sha256':inputs,'manifest_sha256':manifest_hash,'source_sha256':sources},
        'join_contract':{'identity':'active character PlayerState at prior time',
                         'word0':'instigator pawn', 'word1':'victim pawn',
                         'victim_time_join':'independent of instigator identity and KillData owner',
                         'round':'matching KillData round_number and strictly prior validated roundStarted word0',
                         'lag_ms_min':0,'lag_ms_max':MAX_REPLICATION_LAG_MS,'mutual_unique_required':True},
        'counts':{'character_death_events':len(deaths),'validated_payloads':sum(x['payload_issue'] is None for x in deaths),
                  'matched_pairs':len(pairs),'unmatched_events':len(deaths)-len(pairs),
                  'victim_time_pairs': len(victim_pairs),
                  'victim_time_instigator_disagreements': agreements[False],
                  'victim_time_unknown_instigators': agreements[None],
                  'complete_main_observations':len(complete),'unmatched_main_observations':len(unmatched),
                  'ambiguous_events':sum(x['killdata_join']['status']=='ambiguous' for x in deaths),
                  'ambiguous_main_observations':sum(x['status']=='ambiguous' for x in unmatched),
                  'unmatched_with_different_killer_context':sum(bool(x['different_killer_same_victim_context']) for x in unmatched),
                  'actor_wakes':identity.wakes, 'round_start_events':len(rounds),
                  'validated_round_payloads':sum(x['payload_issue'] is None for x in rounds),
                  'unresolved_death_rounds':sum(x['round_identity']['status']!='resolved' for x in deaths),
                  'identity_status':dict(identity_counts),'state':projection['counts']},
        'death_events':deaths,'round_start_events':rounds,'unmatched_main_observations':unmatched,
        'state_projection':projection,'source_observations':observations,
    }


def summarize(document, out):
    counts = document['counts']
    yield (f"wrote {out}: {counts['character_death_events']} character-death events, "
           f"{counts['matched_pairs']} matched observations")
    yield from count_lines(counts, nested=True)


def main(argv=None):
    return run_json_cli(__doc__, extract, summarize,
        argv, sources=[Path(__file__).with_name(name) for name in SOURCE_NAMES],
        separators=(',', ':'))


if __name__=='__main__':
    raise SystemExit(main())
