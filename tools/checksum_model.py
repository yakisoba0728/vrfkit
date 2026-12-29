"""Unreal property checksum types, candidate spellings and sibling agreement."""
from __future__ import annotations

import collections
import re
import struct
import zlib
from dataclasses import dataclass
from itertools import compress, repeat
from typing import NamedTuple

from overlay_mirror import is_fname_index as is_unresolved_fname_index


CLASS_NET_CACHE = "_ClassNetCache"


def compatible_checksum(name: str, cpp_type: str, static_index: int = 0,
                        parent: int = 0) -> int:
    """UE 5.3 `GetRepLayoutCmdCompatibleChecksum` for one property, continuing
    from `parent` (see `check_checksum_types.py`). ASCII only: `ToLower` and the
    TCHAR width both differ from Python's outside ASCII, so a non-ASCII input
    raises instead of hashing to a plausible wrong value.
    """
    if not (name.isascii() and cpp_type.isascii()):
        raise ValueError(f"non-ASCII input: {name!r} {cpp_type!r}")
    crc = zlib.crc32(name.lower().encode("utf-32-le"), parent)
    crc = zlib.crc32(cpp_type.lower().encode("utf-32-le"), crc)
    return zlib.crc32(struct.pack("<I", static_index), crc)


def compatible_enum_checksum(name: str, cpp_type: str, width: int, parent: int = 0) -> int:
    """Reproduce measured index-zero enum declarations with an explicit bit width."""
    if any(not isinstance(s, str) or not s or "\0" in s or not s.isascii() for s in (name, cpp_type)):
        raise ValueError("expected nonempty ASCII enum spellings without NUL")
    if type(width) is not int or not 1 <= width <= 8:
        raise ValueError("expected a measured enum width from 1 to 8 bits")
    if type(parent) is not int or not 0 <= parent < 1 << 32:
        raise ValueError("expected an unsigned 32-bit parent checksum")
    return zlib.crc32(struct.pack("<Q", width), compatible_checksum(name, cpp_type, parent=parent))


def repeated_array_element(fields, parent: int, cpp_type: str, enum_width=None):
    """Check the adjacent same-name primitive element under a verified parent.

    The field index must be local to the parent group and stream. Keep the
    full spelling, including any generated suffix and C++ type whitespace.
    """
    if (type(parent) is not int or not 0 <= parent < 2**32 - 1
            or not isinstance(cpp_type, str) or not cpp_type
            or "\0" in cpp_type or not cpp_type.isascii()):
        return None
    outer, inner = fields.get(parent), fields.get(parent + 1)
    if outer is None or inner is None:
        return None
    name, seed = outer
    child, crc = inner
    if (not isinstance(name, str) or not name or "\0" in name or not name.isascii()
            or child != name or type(seed) is not int or not 0 < seed < 2**32
            or type(crc) is not int or not 0 < crc < 2**32):
        return None
    if enum_width is None:
        expected = compatible_checksum(name, cpp_type, parent=seed)
    elif type(enum_width) is int and 1 <= enum_width <= 8:
        expected = compatible_enum_checksum(name, cpp_type, enum_width, parent=seed)
    else:
        return None
    return inner if crc == expected else None


def chain_checksum(links) -> int:
    """The checksum at the end of `(name, cpp_type)` links, outermost first:
    the parent seed of the last link's members."""
    crc = 0
    for name, cpp_type in links:
        crc = compatible_checksum(name, cpp_type, 0, crc)
    return crc


# Name-level facts, not a dump: each entry is a name and a type with its
# source, and the report prints how many declared checksums each reproduces.

#: Hardcoded FNames the replay writes as a bare index (`"249"`): UE 5.3
#: `UnrealNames.inl`, indices read from the 13.06 executable's name table.
HARDCODED_FNAMES = {
    "58": "Name", "59": "Vector", "100": "Object", "102": "Actor",
    "215": "Role", "216": "RemoteRole", "241": "Team", "248": "Location",
    "249": "Rotation", "253": "ID",
}


class EnumSignature(NamedTuple):
    """Audit one in-scope declaration independently of its value or opaque siblings."""

    name: str
    cpp_type: str
    width: int
    parent: int
    checksum: int
    generated: bool = False

    def classify(self, rendered, checksum, *, expected_slot=False):
        """Keep named or expected slots in the denominator even if their checksum drifts."""
        name = HARDCODED_FNAMES.get(rendered, rendered) if isinstance(rendered, str) else ""
        candidate = name == self.name or (self.generated and name.startswith(self.name + "_"))
        if type(checksum) is not int or checksum != self.checksum:
            return "unmatched" if candidate or expected_slot else "unrelated"
        if not candidate or (self.generated and not re.fullmatch(r"_[0-9a-fA-F]{32}", name[len(self.name):])):
            return "refused"
        actual = compatible_enum_checksum(name, self.cpp_type, self.width, self.parent)
        return "accepted" if actual == checksum else "refused"


class Chain(NamedTuple):
    """A path of struct/array properties from the top of a class or an RPC's
    parameters; its members continue from `chain_checksum(links)`."""
    links: tuple
    source: str


PARENT_CHAINS = (
    Chain((("Transform", "FTransform"),),
          "UE 5.3 FTransform {Rotation: FQuat, Translation, Scale3D: FVector}; the "
          "property/parameter name from exe reflection 13.06: "
          "UEffectManagerComponent:MulticastPlay{Continuous,OneShot}Effect, "
          "AAresEquippable:MulticastPlay*EffectFromClient, UTransformTransitionContext"),
    Chain((("SpawnTransform", "FTransform"),),
          "exe reflection 13.06: AAresGameStateBase:MulticastResetForRespawn"),
    Chain((("AttachmentReplication", "FRepAttachment"),),
          "UE 5.3 AActor::AttachmentReplication (FRepAttachment)"),
    Chain((("Handle", "FForceModuleHandle"),),
          "exe reflection 13.06: UForceModuleManagerComponent:NetMulticast"
          "{Apply,Remove}ForceModule; FForceModuleHandle {HandleNumber: uint32, "
          "ModuleType: enum}"),
    Chain((("TimeStamp", "FNetworkedMovementTimestamp"),),
          "exe reflection 13.06: UForceModuleManagerComponent:NetMulticastApplyForceModule"),
    Chain((("AuthServerCorrectRepVariables", "FInventoryServerCorrectRepVariables"),),
          "exe reflection 13.06: UAresInventory"),
    Chain((("EffectID", "FEffectID"),),
          "exe reflection 13.06: the EffectID parameter of the UEffectManagerComponent "
          "and ULocationalEffectManagerComponent effect RPCs; FEffectID {EffectID: "
          "int64, SourceID: FName, bLocalEffect, bTransient: bool}"),
    Chain((("CurrentEffectID", "FEffectID"),),
          "exe reflection 13.06: UReplayEffectComponent:ReplayPlayContinuousEffectAtLocation"),
    Chain((("ServerActiveEffects", "TArray"), ("ServerActiveEffects", "FActiveEffectInfo")),
          "exe reflection 13.06: UEffectManagerComponent.ServerActiveEffects"),
    Chain((("ServerActiveEffects", "TArray"), ("ServerActiveEffects", "FActiveEffectInfo"),
           ("EffectID", "FEffectID")),
          "exe reflection 13.06: FActiveEffectInfo.EffectID"),
    Chain((("AuthBlindManagerState", "FBlindManagerState"),),
          "exe reflection 13.06: UBlindManagerComponent.AuthBlindManagerState"),
)

#: Engine classes an object reference commonly points at. The candidates for
#: `A<Class>*` / `U<Class>*` are these plus every class the input declares a
#: group for; public UE 5.3 names, nothing game-specific.
ENGINE_CLASSES = (
    "Object", "Class", "Actor", "Pawn", "Character", "Controller",
    "PlayerController", "AIController", "PlayerState", "GameStateBase",
    "GameState", "Info", "HUD", "PlayerCameraManager", "WorldSettings",
    "ActorComponent", "SceneComponent", "PrimitiveComponent", "MeshComponent",
    "StaticMeshComponent", "SkeletalMeshComponent", "MovementComponent",
    "CharacterMovementComponent", "DamageType", "DataAsset",
    "PrimaryDataAsset", "StaticMesh", "SkeletalMesh", "Texture2D",
    "MaterialInterface", "SoundBase", "AnimMontage", "CurveFloat",
)


@dataclass(frozen=True)
class FieldTypeSpec:
    """How to test one `FieldType` variant.

    `expected` are the C++ spellings a value of this type can have. When none
    reproduces, `unreproduced` is the untestable reason -- unless an
    alternative spelling reproduces instead, which is a mismatch.
    """
    expected: tuple = ()
    unreproduced: str = "not reproduced under any known seed"
    objects: bool = False
    #: Whether another spelling reproducing it contradicts it. Not for a type
    #: with no spelling of its own: its C++ type is unknown, so nothing can.
    alternatives: bool = True


NOT_REPRODUCED = "not reproduced under any known seed (nested member, static array element or spelling outside the candidates)"
ENUM_CAPABLE = "enum-capable type not reproduced as uint8 (specific enum spelling and bit width unknown)"
OBJECT_UNREPRODUCED = "object class not among the candidates, or a nested member"

#: One entry per `FieldType` variant in `decode.rs`. A variant that is not
#: here stops the run (exit 2): it would otherwise be silently untestable.
CPP_TYPES = {
    "Bool": FieldTypeSpec(("bool", "uint8"), NOT_REPRODUCED),
    **dict.fromkeys(("Byte", "EnumByte", "EnumRemainingBits"), FieldTypeSpec(("uint8",), ENUM_CAPABLE)),
    **{type_: FieldTypeSpec((type_.lower(),), NOT_REPRODUCED)
       for type_ in ("Int32", "UInt32", "Int64", "UInt64", "Float", "Double")},
    "FString": FieldTypeSpec(("FString",), NOT_REPRODUCED),
    "UniqueNetIdRepl": FieldTypeSpec(("FUniqueNetIdRepl",), NOT_REPRODUCED),
    "FText": FieldTypeSpec(("FText",), NOT_REPRODUCED),
    # The same C++ type as `FText`: which reader vrfkit uses -- the string-table
    # key reader or the whole history tree -- is not part of the checksum.
    "FTextTree": FieldTypeSpec(("FText",), NOT_REPRODUCED),
    "FName": FieldTypeSpec(("FName",), NOT_REPRODUCED),
    "ObjectNetGuid": FieldTypeSpec(("UClass*",), OBJECT_UNREPRODUCED, True),
    "Guid": FieldTypeSpec(("FGuid",), NOT_REPRODUCED),
    "GameplayTag": FieldTypeSpec(("FGameplayTag",), NOT_REPRODUCED),
    "VectorFloat": FieldTypeSpec(("FVector3f",), NOT_REPRODUCED),
    "VectorDouble": FieldTypeSpec(("FVector",), NOT_REPRODUCED),
    "VectorNetQuantizeNormal": FieldTypeSpec(("FVector_NetQuantizeNormal",), NOT_REPRODUCED),
    "RotationShort": FieldTypeSpec(("FRotator",), NOT_REPRODUCED),
    "RotationByte": FieldTypeSpec(("FRotator",), NOT_REPRODUCED),
    "Transform": FieldTypeSpec(("FTransform",), NOT_REPRODUCED),
    "RepMovement": FieldTypeSpec(("FRepMovement",), NOT_REPRODUCED),
    "StationaryRepMovement": FieldTypeSpec(("FRepMovement",), NOT_REPRODUCED),
    # Parametrised: see `spec_for`.
    "SerializedInt": FieldTypeSpec((), ENUM_CAPABLE),
    "VectorNetQuantize": FieldTypeSpec((), NOT_REPRODUCED),
    "ByteArray": FieldTypeSpec((), "no single C++ spelling", alternatives=False),
}

#: `FieldType`s the overlay never decodes: not typed, never checked.
UNTYPED_VARIANTS = ("Raw", "Skip")

#: `VectorNetQuantize { scale }` names its C++ type; any other scale has none.
QUANTIZE_SPELLINGS = {1: "FVector_NetQuantize", 10: "FVector_NetQuantize10",
                      100: "FVector_NetQuantize100"}
#: `SerializedInt { max }` at a whole unsigned width reads exactly that many
#: bits, so it is that unsigned type; any other bound is an enum's.
SERIALIZED_INT_SPELLINGS = {256: "uint8", 65536: "uint16", 4294967296: "uint32"}

#: The spellings a mismatch is looked for among. Only a spelling that
#: REPRODUCES the checksum is ever reported, so a long list costs lottery
#: tickets (printed below), not false findings.
ALTERNATIVE_TYPES = (
    "bool", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64",
    "uint64", "float", "double", "FString", "FText", "FName", "FVector",
    "FVector3f", "FVector2D", "FRotator", "FQuat", "FTransform", "FGuid",
    "FGameplayTag", "FRepMovement", "FVector_NetQuantize",
    "FVector_NetQuantize10", "FVector_NetQuantize100",
    "FVector_NetQuantizeNormal", "FIntPoint", "FLinearColor", "FColor",
    "TArray", "UClass*",
)

#: Static-array indices tried for vrfkit's own spellings; alternatives are
#: tried at index 0 only.
MAX_STATIC_INDEX = 15

VERDICTS = ("match", "mismatch", "untestable")


def spelling_universe(objects=()) -> tuple:
    """Every C++ spelling this tool knows: the alternatives, each FieldType's
    own, and the object pointers -- what `SiblingSeeds` weighs an agreement
    against."""
    spellings = list(ALTERNATIVE_TYPES)
    for spec in CPP_TYPES.values():
        spellings.extend(spec.expected)
    spellings.extend(QUANTIZE_SPELLINGS.values())
    spellings.extend(SERIALIZED_INT_SPELLINGS.values())
    spellings.extend(objects)
    return tuple(dict.fromkeys(spellings))


_FIELD_TYPE_RE = re.compile(r"(?:FieldType::)?(\w+)(?:\s*\{(.*)\})?")


def parse_field_type(text: str) -> tuple[str, dict]:
    """`FieldType::X { k: v, .. }` (any whitespace) -> `("X", {k: v})`."""
    if "{" not in text:
        variant = text.strip().removeprefix("FieldType::")
        if variant.isascii() and variant.isidentifier():
            return variant, {}
    text = " ".join(text.split())
    m = _FIELD_TYPE_RE.fullmatch(text)
    if not m:
        raise ValueError(f"unparsable FieldType: {text!r}")
    params = {}
    if m[2] is not None:
        for part in m[2].strip().removesuffix(",").split(","):
            item = re.fullmatch(r"([^\W\d]\w*)\s*:\s*((?:\w+::)*\w+)", part.strip())
            if not item or item[1] in params:
                raise ValueError(f"unparsable FieldType: {text!r}")
            value = item[2].rsplit("::", 1)[-1]
            params[item[1]] = int(value) if value.isdigit() else value
    return m.group(1), params


def canonical_type(text: str) -> str:
    """One spelling per `FieldType`, whatever the source's whitespace."""
    variant, params = parse_field_type(text)
    if not params:
        return variant
    return f"{variant} {{ " + ", ".join(f"{k}: {v}" for k, v in params.items()) + " }"


def spec_for(field_type: str) -> FieldTypeSpec:
    variant, params = parse_field_type(field_type)
    if variant not in CPP_TYPES:
        raise KeyError(variant)
    spec = CPP_TYPES[variant]
    if variant == "VectorNetQuantize":
        spelling = QUANTIZE_SPELLINGS.get(params.get("scale"))
        if spelling is None:
            return FieldTypeSpec((), "quantization scale with no C++ spelling")
        return FieldTypeSpec((spelling,), spec.unreproduced)
    if variant == "SerializedInt":
        spelling = SERIALIZED_INT_SPELLINGS.get(params.get("max"))
        return FieldTypeSpec((spelling,) if spelling else (), spec.unreproduced)
    return spec


def class_candidates(groups) -> list[str]:
    """Class names the input declares groups for, plus `ENGINE_CLASSES`.

    Only object paths (`/Script/Pkg.Class`, `/Game/.../Asset.Asset_C`) name a
    class; a bare component instance name does not, so it is not offered.
    """
    names = set(ENGINE_CLASSES)
    for group in groups:
        path = group.split(":", 1)[0].removesuffix(CLASS_NET_CACHE)
        if path.startswith("/") and "." in path:
            leaf = path.rsplit(".", 1)[-1]
            if leaf and leaf.isascii():
                names.add(leaf)
    return sorted(names)


def object_spellings(classes) -> tuple:
    return tuple(f"{prefix}{name}*" for name in classes for prefix in "AU")


class Hit(NamedTuple):
    cpp_type: str
    seed: str
    static_index: int


@dataclass
class Verdict:
    verdict: str                  # one of VERDICTS
    detail: str                   # reason (untestable) or the reproducing spelling
    hit: Hit | None = None


class Seeds:
    """Named parent seeds: 0 plus every `PARENT_CHAINS` path."""

    def __init__(self, chains=PARENT_CHAINS):
        self.named = [("top level", 0)]
        for chain in chains:
            label = " > ".join(f"{n}:{t}" for n, t in chain.links)
            self.named.append((label, chain_checksum(chain.links)))


class Checker:
    """Classify `(FieldType, name, checksum)` keys; memoised, since the same
    property is declared by hundreds of groups.

    `trials` counts every (spelling, seed, index) recomputed, each a 1-in-2^32
    chance of an accidental reproduction; the report prints `trials / 2^32`,
    the chance reproductions to expect. It must stay far below 1 for a verdict
    to mean anything, and every spelling, seed or index added raises it.
    """

    def __init__(self, seeds: Seeds, objects: tuple):
        self.seeds = seeds
        self.objects = tuple(objects)
        self.trials = 0
        self._memo: dict = {}
        self._name_states: dict = {}
        self._encoded: dict = {}

    def _states(self, name):
        """`(seed label, CRC state after the name)` for every known seed."""
        states = self._name_states.get(name)
        if states is None:
            encoded = name.lower().encode("utf-32-le")
            states = [(label, zlib.crc32(encoded, seed)) for label, seed in self.seeds.named]
            self._name_states[name] = states
        return states

    def _tails(self, spellings, indices):
        # Cache each ordered layout once. The object layout alone can have
        # thousands of spellings, repeated for every declared property.
        key = (spellings, indices)
        tails = self._encoded.get(key)
        if tails is None:
            suffixes = [(i, struct.pack("<I", i)) for i in indices]
            found, encoded = [], []
            for spelling in spellings:
                body = spelling.lower().encode("utf-32-le")
                for i, suffix in suffixes:
                    found.append((spelling, i))
                    encoded.append(body + suffix)
            tails = self._encoded[key] = (found, encoded)
        return tails

    def _find(self, checksum, spellings, indices, states):
        """Every `Hit` among `spellings` x `states` x `indices`, where each
        state is the CRC after the name under one labelled seed."""
        if not states:
            return []
        found, encoded = self._tails(spellings, indices)
        hits = []
        matches = checksum.__eq__
        for label, state in states:  # C-level loop: millions of trials
            self.trials += len(encoded)
            hits.extend(Hit(spelling, label, index) for spelling, index in compress(
                found, map(matches, map(zlib.crc32, encoded, repeat(state)))))
        return hits

    def classify(self, field_type: str, name: str, checksum: int) -> Verdict:
        """The verdict under the known seeds: 0 and `PARENT_CHAINS`."""
        key = (field_type, name, checksum)
        verdict = self._memo.get(key)
        if verdict is None:
            spec = spec_for(field_type)
            hashed, early = hashable_name(name, checksum)
            if early is not None:
                verdict = early
            else:
                states = self._states(hashed)
                # An object pointer as the alternative at the top level only:
                # the candidates run to thousands, and the chain seeds would
                # multiply them.
                verdict = self._against(spec, checksum, states, states[:1])
            self._memo[key] = verdict
        return verdict

    def reclassify(self, field_type: str, name: str, checksum: int, seeds) -> Verdict:
        """The same test under other `(label, seed)` pairs -- the sibling
        seeds one group established (see `SiblingSeeds`)."""
        spec = spec_for(field_type)
        hashed, early = hashable_name(name, checksum)
        if early is not None:
            return early
        encoded = hashed.lower().encode("utf-32-le")
        states = [(label, zlib.crc32(encoded, seed)) for label, seed in seeds]
        return self._against(spec, checksum, states, states)

    def _against(self, spec, checksum, states, object_alternative_states):
        # vrfkit's own spellings: static indices 0..MAX; object pointers at
        # index 0 only, since there are thousands of them.
        hits = self._find(checksum, spec.expected, tuple(range(MAX_STATIC_INDEX + 1)), states)
        if spec.objects:
            hits += self._find(checksum, self.objects, (0,), states)
        if hits:
            return Verdict("match", hits[0].cpp_type, hits[0])
        if not spec.alternatives:
            return Verdict("untestable", spec.unreproduced)
        alternatives = tuple(t for t in ALTERNATIVE_TYPES if t not in spec.expected)
        hits = self._find(checksum, alternatives, (0,), states)
        if not spec.objects:
            hits += self._find(checksum, self.objects, (0,), object_alternative_states)
        if hits:
            return Verdict("mismatch", hits[0].cpp_type, hits[0])
        return Verdict("untestable", spec.unreproduced)


def hashable_name(name: str, checksum: int):
    """`(name the checksum hashed, None)`, or `(None, untestable Verdict)`."""
    if is_unresolved_fname_index(name):
        if name not in HARDCODED_FNAMES:
            return None, Verdict("untestable", f"bare FName index {name} not in HARDCODED_FNAMES")
        name = HARDCODED_FNAMES[name]
    if not name.isascii():
        return None, Verdict("untestable", "non-ASCII name")
    if checksum == 0:
        return None, Verdict("untestable", "declared checksum is 0")
    return name, None


def _crc_table():
    table = []
    for byte in range(256):
        crc = byte
        for _ in range(8):
            crc = (crc >> 1) ^ 0xEDB88320 if crc & 1 else crc >> 1
        table.append(crc)
    return tuple(table)


_CRC_TABLE = _crc_table()
#: The reflected CRC-32 table's top bytes are a permutation of 0..255, which
#: is what lets a CRC run backwards one byte at a time.
_BY_TOP_BYTE = {entry >> 24: index for index, entry in enumerate(_CRC_TABLE)}


def implied_parent(checksum: int, name: str, cpp_type: str, static_index: int = 0) -> int:
    """The one `parent` for which `compatible_checksum(name, cpp_type,
    static_index, parent) == checksum`: CRC-32 run backwards over the hashed
    bytes leaves the seed, so each hypothesis `cpp_type` implies exactly one
    parent, and members of one struct hypothesised correctly imply the same.
    """
    data = (name.lower().encode("utf-32-le") + cpp_type.lower().encode("utf-32-le")
            + struct.pack("<I", static_index))
    state = checksum ^ 0xFFFFFFFF
    for byte in reversed(data):
        index = _BY_TOP_BYTE[state >> 24]
        state = (((state ^ _CRC_TABLE[index]) << 8) & 0xFFFFFFFF) | (index ^ byte)
    return state ^ 0xFFFFFFFF


def deviation(name_length: int, hypothesis: str, truth: str):
    """Where and how `truth` differs from `hypothesis` in the hashed string:
    `(character offset of the first difference, the XOR of the differing
    run)`, or None when the two differ in length or not at all.

    A wrong hypothesis of the truth's length shifts the implied parent by an
    amount that depends on exactly this and nothing else -- not on the name,
    not on the true parent. See `SiblingSeeds`.
    """
    if len(hypothesis) != len(truth):
        return None
    xor = [ord(a) ^ ord(b) for a, b in zip(hypothesis.lower(), truth.lower())]
    nonzero = [i for i, x in enumerate(xor) if x]
    if not nonzero:
        return None
    return name_length + nonzero[0], tuple(xor[nonzero[0]:nonzero[-1] + 1])


class SiblingSeeds:
    """Parent seeds recovered from a group's own declarations.

    Members of one flattened struct continue from one parent checksum, so two
    differently named members whose types imply the SAME parent
    (`implied_parent`) are a 1-in-2^32 coincidence unless both types are
    right, or both are wrong the same way (`deviation`). A pair is refused:
      A. at the same name length under the same spelling, whatever the truth
         (`BombPlayerState`'s GUID words `A`..`D` agree under any type), or
      B. when any two spellings of the universe deviate identically at the
         offsets its names align (`uint32` read as `uint64` beside `int32`
         read as `int64`, names one character apart).
    What remains is chance (`comparisons`) and one blind spot: two truths
    outside the universe that deviate identically at aligned offsets.
    """

    def __init__(self, universe):
        self.universe = tuple(dict.fromkeys(t.lower() for t in universe))
        self.stats = collections.Counter()
        self.comparisons = 0
        self._keys: dict = {}

    def _deviations(self, name_length, hypothesis):
        key = (name_length, hypothesis.lower())
        keys = self._keys.get(key)
        if keys is None:
            keys = self._keys[key] = {d for t in self.universe
                                      if (d := deviation(name_length, hypothesis, t)) is not None}
        return keys

    def ambiguous(self, first, second) -> str | None:
        """Why the agreement of two `(name, spelling)` members proves nothing,
        or None when it establishes their parent."""
        (name_a, type_a), (name_b, type_b) = first, second
        if len(name_a) == len(name_b) and type_a.lower() == type_b.lower():
            return "same name length, same spelling"
        if self._deviations(len(name_a), type_a) & self._deviations(len(name_b), type_b):
            return "an alternative pair deviates identically"
        return None

    def establish(self, members) -> "Agreements":
        """The parents one group's members agree on.

        `members` are `(hashed name, checksum, spellings)`; each spelling is
        one hypothesis. Seed 0 is the top level, known already, and skipped.
        """
        implied = collections.defaultdict(list)
        carriers = collections.defaultdict(set)
        count = 0
        for name, checksum, spellings in members:
            for spelling in spellings:
                seed = implied_parent(checksum, name, spelling)
                implied[seed].append((name, spelling))
                carriers[seed].add((name, checksum))
                count += 1
        self.comparisons += count * (count - 1) // 2
        result = Agreements({}, {}, {})
        for seed, who in implied.items():
            result.implied_by[seed] = carriers[seed]
            if seed == 0 or len({name for name, _ in who}) < 2:
                continue
            self.stats["candidate agreements"] += 1
            reasons = []
            pair = None
            for i, first in enumerate(who):
                for second in who[i + 1:]:
                    if first[0] == second[0]:
                        continue
                    reason = self.ambiguous(first, second)
                    if reason is None:
                        pair = first + second
                        break
                    reasons.append(reason)
                if pair is not None:
                    break
            if pair is not None:
                result.established[seed] = pair
                self.stats["established"] += 1
            else:
                result.refused[seed] = sorted(set(reasons))
                self.stats["refused"] += 1
                for reason in set(reasons):
                    self.stats[f"refused: {reason}"] += 1
        return result


class Agreements(NamedTuple):
    """What `SiblingSeeds.establish` found in one group."""
    #: parent seed -> the (name, spelling, name, spelling) pair that proves it
    established: dict
    #: parent seed -> why every pair implying it was refused
    refused: dict
    #: parent seed -> every (hashed name, checksum) implying it
    implied_by: dict
