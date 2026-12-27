"""Participant and team observations at an effect or communication window."""
from __future__ import annotations

from controlled_pawns import Possession
from reload_evidence import ORDER, _prior
from spike_calls import BOT
from team_history import History


def _team(participant):
    assignment = participant and participant["assignment"]
    return assignment and assignment["team"]


class Participants:
    def __init__(self, roster, decoder):
        self.roster = roster
        self.teams = History(decoder)
        self.pawns = Possession(roster)

    def find(self, actor, row, i):
        if not actor:
            return None
        pawn = self.pawns.resolve(actor, row, i)
        body = pawn["source_body"] if pawn else self.roster.body(actor, row, i)
        if not body:
            return None
        assignment = self.teams.player(body["player_state_net_guid"], row, i)
        return {"body": body, "assignment": assignment, "controlled_pawn": pawn}

    def spike(self, event, row, i, origins):
        actor = event["character_net_guid"]
        if event["character_class"] != BOT:
            return self.find(actor, row, i)
        writes = origins.instigator.get(actor, ())
        prior = _prior(writes, {**row, "physical_row_ordinal": i})
        if not prior or not prior["value"]:
            return None
        source = self.find(prior["value"], row, i)
        if not source or source["controlled_pawn"]:
            return None
        return {**source, "proxy_instigator_row_ordinal": ORDER(prior)}

    def _switch(self, switches, speaker, row, i):
        team = _team(speaker)
        if not team or not switches or not switches[0][0]:
            return None
        other = self.teams.team(1 - speaker["assignment"]["code"], row, i)
        side = team["role"]
        own, opposing = team["Wins"], other and other["Wins"]
        gap = agrees = None
        if own is not None and opposing is not None:
            gap = own - opposing
            label = "DoingGreat" if gap > 0 else "DoingPoorly" if gap < 0 else "Tied"
            agrees = switches[0][1] == label
        return {"opposing_team": other, "wins_difference": gap, "score_direction_agrees": agrees,
                "side_agrees": switches[1][1].lower() == side if side else None}

    def communication(self, event, row, i):
        speaker = self.find(event["character_net_guid"], row, i)
        own = _team(speaker)

        def peer(who):
            value = self.find(who, row, i)
            team = _team(value)
            same = None
            if own and team and own["game_state_net_guid"] == team["game_state_net_guid"]:
                same = own["team_component_net_guid"] == team["team_component_net_guid"]
            return {"character_net_guid": who, "participant": value, "same_team": same}

        specific = event.get("specific_allies")
        wait = event.get("wait_character_net_guid")
        return {"speaker": speaker, "wait": peer(wait) if wait else None,
                "specific": [peer(who) for who in specific] if specific is not None else None,
                "switch_comparison": self._switch(event.get("switches"), speaker, row, i)}
