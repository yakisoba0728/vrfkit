"""Stable view names used by the package CLI and the isolated bridge."""
PARQUET = frozenset(("rounds", "spike_carrier", "active_effects", "damage_events"))
DOCUMENTS = frozenset(("map_targeting", "spike_interactions", "wall_paths", "match_observations"))
CHECKPOINT_REQUIRED = frozenset(("armor", "patch_geometry", "ground_volumes", "cellular_patches"))
DIRECTORIES = CHECKPOINT_REQUIRED | {"engagements", "ability_resources", "lives", "firing",
                                     "blinds", "ultimate_balance"}
BRIDGE_VIEWS = PARQUET | DOCUMENTS | DIRECTORIES
ALL_VIEWS = BRIDGE_VIEWS | {"ability_stats", "combat", "economy", "kill_ledger", "round_participants", "round_rewards"}
ALL_DIRECTORIES = DIRECTORIES | {"combat", "round_participants"}

OPTIONS = {
    "recover_unresolved": {"map_targeting"},
    "strict": {"spike_carrier"},
    "with_directions": {"wall_paths"},
    "with_beeps": {"spike_interactions"},
    "with_checkpoints": {"ultimate_balance", "ability_resources", "lives", "blinds",
                         "round_participants", "match_observations"},
}
