"""Type hypotheses for Unreal's compatible property identifiers.

A reproduced alternative is a mismatch. Failure to reproduce any candidate
is inconclusive. Flattened members can also establish a common parent if
two distinct spellings agree without an equally plausible substitution.
"""
from __future__ import annotations

import re
from collections import Counter, defaultdict
from dataclasses import dataclass
from functools import lru_cache
from itertools import combinations, repeat
from typing import NamedTuple
from zlib import crc32

from ..wire import InputError
from .property_ids import chain_checksum, compatible_enum_checksum, implied_parent

CLASS_NET_CACHE = "_ClassNetCache"
HARDCODED_FNAMES = dict(zip("58 59 100 102 215 216 241 248 249 253".split(),
                            "Name Vector Object Actor Role RemoteRole Team Location Rotation ID".split(), strict=True))
MAX_STATIC_INDEX = 15
VERDICTS = ("match", "mismatch", "untestable")
UNTYPED_VARIANTS = ("Raw", "Skip")


class EnumSignature(NamedTuple):
    name: str
    cpp_type: str
    width: int
    parent: int
    checksum: int
    generated: bool = False

    def classify(self, rendered, checksum, *, expected_slot=False):
        name = HARDCODED_FNAMES.get(rendered, rendered) if isinstance(rendered, str) else ""
        candidate = name == self.name or self.generated and name.startswith(self.name + "_")
        if type(checksum) is not int or checksum != self.checksum:
            return "unmatched" if candidate or expected_slot else "unrelated"
        if not candidate or self.generated and not re.fullmatch("_[a-fA-F0-9]{32}", name[len(self.name):]):
            return "refused"
        actual = compatible_enum_checksum(name, self.cpp_type, self.width, self.parent)
        return "accepted" if actual == self.checksum else "refused"


class Chain(NamedTuple):
    links: tuple
    source: str = "measured declaration"


_TOP = (
    ("Transform", "FTransform"), ("SpawnTransform", "FTransform"), ("ValveSetTransform", "FTransform"),
    ("AttachmentReplication", "FRepAttachment"),
    ("Handle", "FForceModuleHandle"), ("TimeStamp", "FNetworkedMovementTimestamp"),
    ("AuthServerCorrectRepVariables", "FInventoryServerCorrectRepVariables"), ("EffectID", "FEffectID"),
    ("CurrentEffectID", "FEffectID"),
)
_EFFECT = (("ServerActiveEffects", "TArray"), ("ServerActiveEffects", "FActiveEffectInfo"))
PARENT_CHAINS = (*(Chain((pair,)) for pair in _TOP), Chain(_EFFECT), Chain((*_EFFECT, ("EffectID", "FEffectID"))),
                 Chain((("AuthBlindManagerState", "FBlindManagerState"),)))
ENGINE_CLASSES = ("Object Class Actor Pawn Character Controller PlayerController AIController PlayerState GameStateBase "
                  "GameState Info HUD PlayerCameraManager WorldSettings ActorComponent SceneComponent PrimitiveComponent "
                  "MeshComponent StaticMeshComponent SkeletalMeshComponent MovementComponent CharacterMovementComponent "
                  "DamageType DataAsset PrimaryDataAsset StaticMesh SkeletalMesh Texture2D MaterialInterface SoundBase "
                  "AnimMontage CurveFloat").split()

NOT_REPRODUCED = "not reproduced under any known seed (nested member, static array element or spelling outside the candidates)"
ENUM_CAPABLE = "enum-capable type not reproduced as uint8 (specific enum spelling and bit width unknown)"
OBJECT_UNREPRODUCED = "object class not among the candidates, or a nested member"


@dataclass(frozen=True, slots=True)
class FieldTypeSpec:
    expected: tuple[str, ...] = ()
    unreproduced: str = NOT_REPRODUCED
    objects: bool = False
    alternatives: bool = True


QUANTIZE_SPELLINGS = {i: "FVector_NetQuantize" + (str(i) if i != 1 else "") for i in (1, 10, 100)}
SERIALIZED_INT_SPELLINGS = {1 << width: f"uint{width}" for width in (8, 16, 32)}
ALTERNATIVE_TYPES = tuple((
    "bool int8 uint8 int16 uint16 int32 uint32 int64 uint64 float double FString FText FName FVector FVector3f "
    "FVector2D FRotator FQuat FTransform FGuid FGameplayTag FRepMovement FVector_NetQuantize FVector_NetQuantize10 "
    "FVector_NetQuantize100 FVector_NetQuantizeNormal FIntPoint FLinearColor FColor TArray UClass*").split())
_SIMPLE = {
    "FString": "FString", "UniqueNetIdRepl": "FUniqueNetIdRepl", "FText": "FText", "FTextTree": "FText",
    "FName": "FName", "Guid": "FGuid", "GameplayTag": "FGameplayTag", "VectorFloat": "FVector3f",
    "VectorDouble": "FVector", "VectorNetQuantizeNormal": "FVector_NetQuantizeNormal", "RotationShort": "FRotator",
    "RotationByte": "FRotator", "Transform": "FTransform", "RepMovement": "FRepMovement",
    "StationaryRepMovement": "FRepMovement",
}
CPP_TYPES = {
    "Bool": FieldTypeSpec(("bool", "uint8")),
    **{key: FieldTypeSpec(("uint8",), ENUM_CAPABLE) for key in ("Byte", "EnumByte", "EnumRemainingBits")},
    **{key: FieldTypeSpec((key.lower(),)) for key in ("Int32", "UInt32", "Int64", "UInt64", "Float", "Double")},
    **{key: FieldTypeSpec((name,)) for key, name in _SIMPLE.items()},
    "ObjectNetGuid": FieldTypeSpec(("UClass*",), OBJECT_UNREPRODUCED, objects=True),
    "SerializedInt": FieldTypeSpec((), ENUM_CAPABLE),
    "VectorNetQuantize": FieldTypeSpec(),
    "ByteArray": FieldTypeSpec((), "no single C++ spelling", alternatives=False),
}


def spelling_universe(objects=()):
    variants = [name for spec in CPP_TYPES.values() for name in spec.expected]
    return tuple(dict.fromkeys((*ALTERNATIVE_TYPES, *variants, *QUANTIZE_SPELLINGS.values(),
                               *SERIALIZED_INT_SPELLINGS.values(), *objects)))


def parse_field_type(text):
    """Read a type label from the versioned JSON overlay."""
    token = text.strip().removeprefix("FieldType::")
    head, opening, body = token.partition("{")
    label = head.strip()
    if not label.isascii() or not label.isidentifier():
        raise InputError("invalid overlay field type")
    args = {}
    if opening:
        if not body.endswith("}"):
            raise InputError("incomplete overlay type")
        for pair in body[:-1].strip().removesuffix(",").split(","):
            name, sep, value = pair.partition(":")
            key, expr = name.strip(), value.strip()
            if (not sep or not key.isidentifier() or key in args or not re.fullmatch(r"\w+(?:::\w+)*", expr)):
                raise InputError("invalid overlay type parameter")
            word = expr.split("::")[-1]
            args[key] = int(word) if word.isdecimal() else word
    return label, args


def canonical_type(text):
    label, args = parse_field_type(text)
    suffix = ", ".join(f"{k}: {v}" for k, v in args.items())
    return label + (" { " + suffix + " }" if suffix else "")


@lru_cache(maxsize=256)
def spec_for(field_type):
    key, args = parse_field_type(field_type)
    if key == "SerializedInt":
        token = SERIALIZED_INT_SPELLINGS.get(args.get("max"))
        return FieldTypeSpec((token,) if token else (), ENUM_CAPABLE)
    if key == "VectorNetQuantize":
        token = QUANTIZE_SPELLINGS.get(args.get("scale"))
        return FieldTypeSpec((token,)) if token else FieldTypeSpec((), "quantization scale with no C++ spelling")
    return CPP_TYPES[key]


def class_candidates(groups):
    labels = set(ENGINE_CLASSES)
    for group in groups:
        path = group.partition(":")[0].removesuffix(CLASS_NET_CACHE)
        _, sep, token = path.rpartition(".")
        if path.startswith("/") and sep and token and token.isascii():
            labels.add(token)
    return sorted(labels)


def object_spellings(classes):
    return tuple(prefix + label + "*" for label in classes for prefix in ("A", "U"))


class Hit(NamedTuple):
    cpp_type: str
    seed: str
    static_index: int


@dataclass(frozen=True, slots=True)
class Verdict:
    verdict: str
    detail: str
    hit: Hit | None = None


def hashable_name(name, checksum):
    if name and name.isascii() and name.isdigit():
        if name not in HARDCODED_FNAMES:
            return None, Verdict("untestable", f"bare FName index {name} not in HARDCODED_FNAMES")
        name = HARDCODED_FNAMES[name]
    if not name.isascii():
        return None, Verdict("untestable", "non-ASCII name")
    if not checksum:
        return None, Verdict("untestable", "declared checksum is 0")
    return name, None


class Seeds:
    def __init__(self, chains=PARENT_CHAINS):
        self.named = [("top level", 0)]
        for chain in chains:
            label = " > ".join(":".join(link) for link in chain.links)
            self.named.append((label, chain_checksum(chain.links)))


class Checker:
    """Try declared spellings in priority order and count all candidate comparisons."""

    def __init__(self, seeds: Seeds, objects: tuple):
        self.seeds = seeds
        self.objects = tuple(objects)
        self.trials = 0
        self._results = {}
        self._layouts = {}

    def _search(self, states, checksum, names, count):
        key = names, count
        if key not in self._layouts:
            layout = tuple((name, i) for name in names for i in range(count))
            tails = tuple(name.lower().encode("utf-32-le") + i.to_bytes(4, "little") for name, i in layout)
            self._layouts[key] = layout, tails
        layout, tails = self._layouts[key]
        self.trials += len(states) * len(tails)
        first = None
        for label, state in states:
            for i, value in enumerate(map(crc32, tails, repeat(state))):
                if value == checksum and first is None:
                    name, index = layout[i]
                    first = Hit(name, label, index)
        return first

    def _judge(self, field_type, name, checksum, seeds, *, top_only):
        spec = spec_for(field_type)
        text, error = hashable_name(name, checksum)
        if error:
            return error
        raw = text.lower().encode("utf-32-le")
        states = [(label, crc32(raw, parent)) for label, parent in seeds]
        match = self._search(states, checksum, spec.expected, MAX_STATIC_INDEX + 1)
        if spec.objects:
            obj = self._search(states, checksum, self.objects, 1)
            match = match or obj
        if match:
            return Verdict("match", match.cpp_type, match)
        if spec.alternatives:
            others = tuple(name for name in ALTERNATIVE_TYPES if name not in spec.expected)
            mismatch = self._search(states, checksum, others, 1)
            if not spec.objects:
                obj = self._search(states[:1] if top_only else states, checksum, self.objects, 1)
                mismatch = mismatch or obj
            if mismatch:
                return Verdict("mismatch", mismatch.cpp_type, mismatch)
        return Verdict("untestable", spec.unreproduced)

    def classify(self, field_type, name, checksum):
        key = (field_type, name, checksum)
        if key not in self._results:
            self._results[key] = self._judge(*key, self.seeds.named, top_only=True)
        return self._results[key]

    def reclassify(self, field_type, name, checksum, seeds):
        return self._judge(field_type, name, checksum, seeds, top_only=False)


def deviation(name_length, hypothesis, truth):
    """Record only the aligned offsets that distinguish equal-length spellings."""
    if len(hypothesis) != len(truth):
        return None
    offsets = tuple(ord(a) ^ ord(b) for a, b in zip(hypothesis.lower(), truth.lower(), strict=True))
    changed = [index for index, value in enumerate(offsets) if value]
    if changed:
        return name_length + changed[0], offsets[changed[0]:changed[-1] + 1]
    return None


class Agreements(NamedTuple):
    established: dict[int, tuple]
    refused: dict[int, list]
    implied_by: dict[int, set]


class SiblingSeeds:
    """Accept a shared parent only if independent names support it without an aligned ambiguity."""

    def __init__(self, universe):
        self.universe = tuple(dict.fromkeys(name.lower() for name in universe))
        self.stats = Counter()
        self.comparisons = 0
        self._changes = {}

    def _alternatives(self, name, spelling):
        key = len(name), spelling.lower()
        if key not in self._changes:
            self._changes[key] = {d for alternate in self.universe if (d := deviation(*key, alternate)) is not None}
        return self._changes[key]

    def ambiguous(self, first, second):
        if len(first[0]) == len(second[0]) and first[1].lower() == second[1].lower():
            return "same name length, same spelling"
        if self._alternatives(*first) & self._alternatives(*second):
            return "an alternative pair deviates identically"
        return None

    def establish(self, members):
        candidates = defaultdict(list)
        owners = defaultdict(set)
        count = 0
        for name, checksum, spellings in members:
            for cpp in spellings:
                seed = implied_parent(checksum, name, cpp)
                candidates[seed].append((name, cpp))
                owners[seed].add((name, checksum))
                count += 1
        self.comparisons += count * (count - 1) // 2
        known, disputed = {}, {}
        for parent, options in candidates.items():
            if not parent or len({name for name, _ in options}) < 2:
                continue
            self.stats["candidate agreements"] += 1
            reasons = set()
            for left, right in combinations(options, 2):
                if left[0] == right[0]:
                    continue
                reason = self.ambiguous(left, right)
                if reason is None:
                    known[parent] = (*left, *right)
                    self.stats["established"] += 1
                    break
                reasons.add(reason)
            else:
                disputed[parent] = sorted(reasons)
                self.stats["refused"] += 1
                self.stats.update("refused: " + reason for reason in reasons)
        return Agreements(known, disputed, dict(owners))
