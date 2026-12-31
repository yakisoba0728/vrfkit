"""Validate raw reward and viewer slots against projections at the same packet."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from functools import lru_cache

from ..core.economy_projection import check_array as check_rewards, check_word
from ..wire import (PROPERTY_SUFFIX, InputError, array_window, check_typed_column, indexed_member, is_u32,
                    optional_scalar, owner_reference, remember_component, require_field_keys, require_u32_keys)
from ..wire.decode import Bits, fname
from .economy_fields import BEFORE, INFO, MONEY
from .field_projection import check_array
from .player_identity import PLAYER_STATE_GROUPS
from .replication_schema import declaration_groups
from .subjects import account

ARRAY = "TrackedRewards"
VIEWERS = "AllPlayersObfuscatedPlayerInformation"
VIEWER_FIELDS = ((VIEWERS, 1349268968), ("SubjectUniqueId", 436080552),
                 ("bIsAfk", 2128726062), ("ConnectionStatus", 2394924769))
STATUS = ("ConnectionStatus", "bIsAfk")
RECORD = {"RewardName": "reward_name", "InstancesOfReward": "instances", "Source": "source",
          "RewardGrantStrategy": "grant_strategy"}
WIDTHS = {"Rewards": 32, "InstancesOfReward": 32, "RewardGrantStrategy": 2, "Source": 3,
          "ConnectionStatus": 3, "bIsAfk": 1}
COLUMNS = {"RewardName": "value_str", "bIsAfk": "value_bool"}
NEEDED = ("time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "handle",
          "bit_count", "raw_bits", "value_i64", "value_bool")
OPTIONAL = ("channel_index", "object_net_guid", "value_f64", "value_str")
COUNTS = ("TrackedRewards windows", "windows with a zero trailer", "Rewards leaves", "child Rewards rows",
          "child Rewards rows equal to their leaf", "parent leaves without a child row", "unobserved slots truncated",
          "SubjectUniqueId leaves not read", "child status rows equal to their leaf", "Money rows without a value")


def declarations(manifest, problems):
    found = None
    if "net_field_export_groups" in manifest:
        for path, fields in declaration_groups(manifest):
            if path != INFO:
                continue
            if found is not None:
                raise InputError("duplicate player info declaration")
            found = {}
            for item in fields:
                h, label = item.get("handle"), item.get("name")
                if not is_u32(h) or not isinstance(label, str) or not label:
                    raise InputError("invalid player info declaration")
                if h in found:
                    problems.append(f"repeated OwnerExclusivePlayerInfo handle {h}")
                found[h] = PROPERTY_SUFFIX.sub("", label)
    found = found or {}
    rewards = sorted(k for k, name in found.items() if name == "Rewards")
    if rewards and rewards != list(range(rewards[0], rewards[0] + 9)):
        problems.insert(0, f"Rewards is declared at handles {rewards}, not 9 consecutive ones")
    return found


@lru_cache(maxsize=2048)
def _member(raw):
    name = PROPERTY_SUFFIX.sub("", raw)
    if "[" in name:
        root = name.partition("[")[0]
        return root, *indexed_member(name, root)
    return name, None, name


def _number(name, leaf):
    if WIDTHS.get(name) != leaf.width:
        raise InputError("unknown reward or viewer slot or width")
    value = int.from_bytes(leaf.payload, "little", signed=leaf.width == 32)
    if name == "RewardGrantStrategy" and value not in (0, 1):
        raise InputError("invalid reward grant strategy")
    if name == "ConnectionStatus" and value not in range(1, 5):
        raise InputError("unknown connection status")
    return bool(value) if name == "bIsAfk" else value


def _select(batch):
    import pyarrow.compute as pc
    from .reader import match_labels, text_mask

    path = match_labels("group_path", (INFO, MONEY, *PLAYER_STATE_GROUPS))(batch)
    pattern = r"^(?:(Owner|Money|EndOfRoundBeforeRewardsMoney)(?:_\d+_[0-9A-F]{32})?$|(?:"
    pattern += ARRAY + "|" + VIEWERS + r")(?:$|\[|_\d+_[0-9A-F]{32}$))"
    return pc.and_kleene(path, text_mask(batch, "field_name", pc.match_substring_regex, pattern))


def _selected(source):
    accepted = {INFO: ("Owner", BEFORE, VIEWERS, ARRAY), MONEY: ("Money",),
                **dict.fromkeys(PLAYER_STATE_GROUPS, ("Owner",))}
    defaults = dict.fromkeys(OPTIONAL)
    for i, item in source.fields(columns=(*NEEDED, *OPTIONAL, "compatible_checksum"), required=NEEDED, mask=_select):
        group = item["group_path"]
        if PROPERTY_SUFFIX.sub("", item["field_name"]).partition("[")[0] not in accepted[group]:
            continue
        row = defaults | item
        require_field_keys(i, row)
        require_u32_keys(i, row, "fields", "handle")
        if row["channel_index"] is not None:
            require_u32_keys(i, row, "fields", "channel_index")
        if group != MONEY and row["object_net_guid"] is not None:
            raise InputError("non-actor reward property")
        yield (row["time_ms"], row["packet_id"], i), row


@dataclass(frozen=True, slots=True)
class Reward:
    slot: int
    first_ms: int
    first_packet: int
    last_ms: int
    reward_name: str | None = None
    instances: int | None = None
    grant_strategy: int | None = None
    source: int | None = None
    rewards: tuple[int | None, ...] = (None,) * 9

    @property
    def credits(self):
        return self.rewards[1]


def _key(row):
    return row["actor_net_guid"], row["packet_id"], row["time_ms"], row["channel_index"]


class Evidence:
    def __init__(self, source, declared, counts, problems):
        self.declared, self.counts, self.problems = declared, counts, problems
        self.base = min((k for k, name in declared.items() if name == "Rewards"), default=None)
        self.windows, self.ends, self.money = defaultdict(list), defaultdict(list), defaultdict(list)
        self.viewers, self.children = [], {}
        controllers, owners, components = defaultdict(set), defaultdict(set), {}
        for position, row in _selected(source):
            actor, path, h = row["actor_net_guid"], row["group_path"], row["handle"]
            root, index, name = _member(row["field_name"])
            if path == INFO and declared and declared.get(h) != name:
                raise InputError("player info handle and name disagree")
            if root == "Owner":
                value = owner_reference(row)
                if path == INFO and value != 0:
                    owners[actor].add(value)
                elif path != INFO and value:
                    controllers[value].add(actor)
            elif root in (BEFORE, "Money"):
                optional_scalar(row, "int")
                if root == BEFORE:
                    self.ends[actor].append((position, row["value_i64"]))
                else:
                    remember_component(components, row)
                    counts["Money rows without a value"] += row["value_i64"] is None
                    self.money[actor].append((*position, row["value_i64"]))
            elif index is not None:
                self._add_child(row, root, index, name)
            elif root == ARRAY:
                check_rewards(row, "unexpected array projection")
                self.windows[actor].append((position, row))
            else:
                if root == VIEWERS and path == INFO:
                    check_array(row, dict(enumerate(VIEWER_FIELDS, h)), "unexpected array projection", root=h)
                else:
                    check_typed_column(row, None, "unexpected array projection")
                self.viewers.append((position, row))
        self.players = self._join(owners, controllers)
        for actor in self.ends:
            self.windows.setdefault(actor, [])

    @staticmethod
    def _join(owners, controllers):
        # A disconnected controller with no witness also blocks the join.
        candidates = {actor: {p for owner in labels for p in controllers.get(owner, (None,))}
                      for actor, labels in owners.items()}
        claims = Counter(state for possible in candidates.values() for state in possible)
        return {actor: p for actor, players in candidates.items() if len(players) == 1
                for p in players if p and claims[p] == 1}

    def _add_child(self, row, root, index, name):
        if name in STATUS:
            if root != VIEWERS or row[COLUMNS.get(name, "value_i64")] is None:
                raise InputError("missing or misplaced viewer status")
        elif name in RECORD or name == "Rewards":
            if root != ARRAY:
                raise InputError("misplaced reward")
            if name == "Rewards":
                check_word(row)
            self.counts["child Rewards rows"] += name == "Rewards"
        else:
            return
        key = (*_key(row), index, row["handle"])
        if key in self.children:
            raise InputError("duplicate child observation")
        self.children[key] = row

    def _claim(self, key, leaf, name, value):
        child = self.children.pop(key, None)
        if child is None:
            self.counts["parent leaves without a child row"] += name == "Rewards"
            return
        expected = int.from_bytes(leaf.payload, "little") if name == "Rewards" else value
        check_typed_column(child, COLUMNS.get(name, "value_i64"), "invalid reward child", expected=expected)
        if (name == "Rewards" or child["raw_bits"] is not None) and (
                child["bit_count"] != leaf.width or child["raw_bits"] != leaf.payload):
            self.problems.append(f"child {name} row at {key[2]} ms differs from its parent leaf")
        elif name == "Rewards":
            self.counts["child Rewards rows equal to their leaf"] += 1
        elif name in STATUS:
            self.counts["child status rows equal to their leaf"] += 1

    def connections(self):
        history, occupants = defaultdict(list), defaultdict(dict)
        seen = set()
        for point, row in sorted(self.viewers, key=lambda pair: pair[0]):
            actor = row["actor_net_guid"]
            entries = occupants[actor]
            delta, _ = array_window(row["raw_bits"], row["bit_count"], canonical=True)
            changes = defaultdict(dict)
            for leaf in delta.leaves:
                key = (*_key(row), leaf.index, leaf.handle)
                if key in seen:
                    raise InputError("duplicate viewer entry")
                seen.add(key)
                name = self.declared.get(leaf.handle)
                if name == "SubjectUniqueId":
                    try:
                        value = account(dict(raw_bits=leaf.payload, bit_count=leaf.width), unique=True)
                    except InputError:
                        value = None
                        self.counts["SubjectUniqueId leaves not read"] += 1
                elif name in STATUS:
                    value = _number(name, leaf)
                    self._claim(key, leaf, name, value)
                else:
                    raise InputError("unexpected viewer handle")
                changes[leaf.index][name] = value
            for j in list(entries):
                if j >= delta.capacity:
                    history[entries.pop(j)].append((point, (actor, j), {}))
            for j, data in changes.items():
                prior = entries.get(j)
                subject = data.pop("SubjectUniqueId", prior)
                if prior and subject != prior:
                    history[entries.pop(j)].append((point, (actor, j), {}))
                if subject:
                    entries[j] = subject
                    if data:
                        history[subject].append((point, (actor, j), data))
        return history

    def edits(self, row, leaves):
        changes = defaultdict(dict)
        for leaf in leaves:
            name = self.declared.get(leaf.handle)
            if name == "LocalizedRewardName":
                continue
            if name == "RewardName":
                cursor = Bits(leaf.payload, leaf.width)
                value = fname(cursor)
                if cursor.remaining():
                    raise InputError("residual reward name payload")
            elif name in RECORD or name == "Rewards":
                value = _number(name, leaf)
            else:
                raise InputError("unexpected reward handle")
            self._claim((*_key(row), leaf.index, leaf.handle), leaf, name, value)
            if name == "Rewards":
                self.counts["Rewards leaves"] += 1
                key = leaf.handle - self.base
            else:
                key = RECORD[name]
            edit = changes[leaf.index]
            if key in edit:
                raise InputError("duplicate reward member")
            edit[key] = value
        return changes

    def replay(self, windows):
        slots, closed, snapshots = {}, [], []
        capacity = 0
        for point, row in sorted(windows, key=lambda pair: pair[0]):
            self.counts["TrackedRewards windows"] += 1
            delta, extra = array_window(row["raw_bits"], row["bit_count"], canonical=True)
            self.counts["windows with a zero trailer"] += extra
            if delta.capacity and self.base is None:
                self.problems.append("TrackedRewards window observed without declared Rewards handles")
                return None
            for index in range(capacity - 1, delta.capacity - 1, -1):
                if index in slots:
                    closed.append((slots.pop(index), "ended by truncation"))
                else:
                    self.counts["unobserved slots truncated"] += 1
            capacity = delta.capacity
            for j, changes in sorted(self.edits(row, delta.leaves).items()):
                current = slots.get(j)
                if current is None:
                    current = Reward(j, point[0], point[1], point[0])
                elif changes.get("reward_name", current.reward_name) != current.reward_name:
                    closed.append((current, "ended by rename"))
                    current = replace(current, first_ms=point[0], first_packet=point[1])
                values = tuple(changes.get(k, v) for k, v in enumerate(current.rewards))
                attrs = {k: v for k, v in changes.items() if isinstance(k, str)}
                slots[j] = replace(current, rewards=values, last_ms=point[0], **attrs)
            snapshots.append((point, tuple(slots.values()), len(slots) < capacity))
        closed.extend((slots[j], "open") for j in sorted(slots))
        return closed, snapshots

    def verify_children(self):
        if any(self.declared.get(key[-1]) == "Rewards" and child.get("value_i64") is not None
               for key, child in self.children.items()):
            raise InputError("projected reward child without parent evidence")
        remaining = Counter(self.declared.get(key[-1]) for key in self.children)
        for name, n in remaining.items():
            self.problems.append(f"{n} child {name} row(s) have no leaf in their parent window")
