"""Artificial actor lifetimes and opening references for blind sources."""
from __future__ import annotations

from types import SimpleNamespace

from blind_fixtures import MODERN, actor
from movement_evidence import Actors
from wire_fixtures import field_row, packed

REF = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
GUIDE = "/Game/Characters/Guide/S0/Ability_E/"
STEALTH = "/Game/Characters/Stealth/S0/Ability_4/"


def make(folder, leaf):
    return folder + leaf + "." + leaf + "_C"


FLASH = make(GUIDE, "GameObject_Guide_E_HawkFlash_FlashSource")
HAWK = make(GUIDE, "Projectile_Guide_E_HawkFlash")
GUIDE_ITEM = make(GUIDE, "Ability_Guide_E_HawkFlash")
DECOY = make(STEALTH, "Pawn_Stealth_4_Decoy_V2")
DECOY_ITEM = make(STEALTH, "Ability_Stealth_4_Decoy")


def ref(opening, slot, value):
    raw = packed(value)
    return field_row({k: opening[k] for k in ("actor_net_guid", "time_ms", "packet_id", "channel_index")},
                     handle=slot, group_path=opening["class_path"], field_name=REF[slot][0],
                     compatible_checksum=REF[slot][1], raw_bits=raw, bit_count=8*len(raw), value_i64=value)


class Scene:
    def __init__(self, decoy=False):
        path = "Stealth" if decoy else "Guide"
        self.opens = [actor(100, f"/Game/Characters/{path}/{path}_PC.{path}_PC_C", 2, 3, 2)]
        self.fields = []
        self.items = [104]
        self.add(actor(104, DECOY_ITEM if decoy else GUIDE_ITEM, 3, 4, 3), 100)
        if not decoy:
            self.add(actor(120, HAWK, 5, 120, 8), 104)
            self.opens.append(actor(120, HAWK, 5, 587, 18, "close"))
        self.add(actor(130, DECOY if decoy else FLASH, 9, 595, 19), 174 if decoy else 104)
        self.entry = dict(actor_net_guid=200, object_net_guid=208, time_ms=610, packet_id=20,
                          first_parent_ordinal=90, checkpoint_index=None, values={"CausingActor": 130})

    def add(self, opening, owner):
        self.opens.append(opening)
        self.fields.extend([ref(opening, 11, owner), ref(opening, 13, 100)])

    def body(self, a, row, i):
        if (a, row["time_ms"], i) == (100, 610, 90):
            return {"character_net_guid": a, "player_state_net_guid": 44}
        return None

    def find(self, who, item, row, i):
        if item in self.items and who == 100 and i == 90 and row["time_ms"] == 610:
            return dict(item_net_guid=item, slot=3 if self.opens[1]["class_path"] == DECOY_ITEM else 5)

    def run(self):
        import blind_sources

        roster = SimpleNamespace(build=MODERN, actors=Actors(self.opens),
                                 declared={x["class_path"]: REF.copy() for x in self.opens},
                                 registry={}, body=self.body)
        return blind_sources.Sources(roster, self, enumerate(self.fields, 12))
