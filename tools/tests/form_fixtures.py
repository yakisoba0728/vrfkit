"""Artificial body, alternate pawn, death, inventory and checkpoint records."""
from __future__ import annotations

from types import SimpleNamespace

from movement_evidence import Actors
from resource_history import History
from resource_respawns import Signals
from test_ability_resources import opening, reader
from test_resource_history import sample, saved
from test_resource_respawns import FORM, ITEM, actor, respawn, setup


def owner(i, t, p, value):
    return dict(physical_row_ordinal=i, time_ms=t, packet_id=p, value=value, status="decoded", actor_net_guid=20)


def write(i, h, v, t=180, p=15):
    return sample(i, h=h, val=v, t=t, p=p, decoder=reader(path=ITEM))


class Scene:
    def __init__(self):
        self.start = actor(150, FORM, 180, 14)
        self.end = actor(150, FORM, 600, 29, "close")
        self.actors = [actor(), opening(ITEM), self.start, self.end]
        self.body = dict(character_net_guid=100, player_state_net_guid=44)
        self.possession = dict(pawn_net_guid=150, pawn_class=FORM, source_body=self.body, pawn_open_ordinal=2)
        self.registrations = [dict(pawn_net_guid=150, player_state_row_ordinal=14, evidence=self.possession)]
        self.deaths = {100: [(2, 171, 36)]}
        self.rounds = [dict(event_row_ordinal=0, time_ms=122, round=0),
                       dict(event_row_ordinal=3, time_ms=711, round=1)]
        self.owners = [owner(8, 126, 9, 100), owner(34, 600, 30, 0), owner(53, 712, 47, 100)]
        self.fields = [write(10, 2, 0, 131, 10), write(11, 5, 1, 131, 10), write(12, 7, 1, 131, 10),
                       write(19, 3, 1), write(20, 7, 0), write(56, 2, 1, 712, 47), write(57, 3, 2, 712, 47),
                       write(58, 5, 0, 712, 47), write(59, 7, 1, 712, 47)]
        self.saved = [saved(i+1, h=h, val=v, t=600, path=ITEM) for i, (h, v) in enumerate(
            ((2, 0), (3, 2), (5, 1), (7, 1)))]
        self.slots = True
        self.lives = [(9, respawn(128, 0, 9)), (51, respawn(712, 1, 46))]
        self.events = []

    def find(self, who, item, row, i):
        if self.slots and who == 100 and item == 20 and (i, row["time_ms"]) in ((19, 180), (57, 712)):
            return dict(slot=5, item_net_guid=20)

    def run(self):
        from resource_forms import Limits

        roster = setup()
        roster.actors = Actors(self.actors)
        stream = SimpleNamespace(roster=roster, slots=self, pawns=SimpleNamespace(registrations=lambda: self.registrations))
        context = SimpleNamespace(stream=stream, owners={20: self.owners}, deaths=SimpleNamespace(events=self.deaths),
                                  rounds=SimpleNamespace(starts=self.rounds))
        history = History(self.fields, roster.actors)
        signals = Signals(roster)
        for pair in self.lives:
            signals.observe(*pair)
        for i, event in self.events:
            signals.event(i, event)
        self.history = history
        self.context = context
        self.limits = Limits(context, history, signals)
        return self.limits

    def snapshots(self):
        self.run()
        actor = Actors([dict(opening(ITEM), time_ms=600, packet_id=1)])
        return self.history.compare(4, actor, self.saved)[0]
