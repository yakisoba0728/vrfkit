"""A synthetic regional contract. No measured route catalog is needed."""

from tests.stdlib.test_core import snapshot
from vrfkit_tools.core.catalog import load_catalog
from vrfkit_tools.core.privacy import RELEASE_PREFIX

BRANCHES = tuple(RELEASE_PREFIX + suffix for suffix in ("13.10", "13.11", "china-13.11"))
MOVEMENT = "Move_ClassNetCache"
PARAMETERS = "Arguments"


def catalog():
    doc = snapshot()
    doc["builds"] = list(BRANCHES)
    doc["routes"] = []
    for branch in BRANCHES:
        for name, spec in (
            (
                "motion",
                {
                    "enabled": True,
                    "profile": "motion_v1",
                    "watch": [PARAMETERS],
                    "required": [
                        {"group": MOVEMENT, "handle": 1, "name": "Move", "crc": 9, "kind": ""},
                        {"group": PARAMETERS, "handle": 2, "name": "flag", "crc": 5, "kind": ""},
                    ],
                },
            ),
            ("closed", {"enabled": False, "profile": "manual", "watch": [], "required": []}),
            ("bookmarks", {"enabled": True, "profile": "fixed_clock", "watch": [], "required": []}),
        ):
            doc["routes"].append(dict(branch=branch, scope="both", name=name, **spec))
    return load_catalog(doc)


def group(name, *entries):
    return {
        "path": name,
        "fields": [{"handle": h, "name": key, "compatible_checksum": crc} for h, key, crc in entries],
    }


def groups():
    return [group(MOVEMENT, (1, "Move", 9)), group(PARAMETERS, (2, "flag", 5))]


def document(branch=BRANCHES[0]):
    return {
        "replay_build": branch,
        "replay_version": "5.3.2",
        "replay_changelist": 40,
        "net_field_export_groups": groups(),
        "checkpoint_export_groups": groups(),
    }
