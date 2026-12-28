"""Expected exporter text maintained independently of the counter parser."""
from textwrap import indent

TRAILERS = """\
ActiveBlinds trailers: {active} empty deltas
VisibleOverrides trailers: 0 empty deltas
FocusProjectiles trailers: 0 empty deltas
EffectLocations trailers: 0 empty deltas
FocusProjectiles refused: 0 parent updates with a mismatched declaration
ActorListActors trailers: 0 empty deltas
PlayspaceAuthPlayspaces trailers: 0 empty deltas
ActorListActors refused: 0 parent updates with a mismatched declaration
PlayspaceAuthPlayspaces refused: 0 parent updates with a mismatched declaration
AttachChildren trailers: 0 empty deltas
AttachmentDataAssets trailers: 0 empty deltas
AttachChildren refused: 0 parent updates with a mismatched declaration
AttachmentDataAssets refused: 0 parent updates with a mismatched declaration
"""


def trailers(prefix="", *, active=0):
    return indent(TRAILERS.format(active=active), prefix)


NO_ROUTES = (
    "0 player info / 0 rewards / 0 selected / 0 kills / 0 active effects / 0 ignore actors / 0 "
    "blinds / 0 projectile path / 0 focus projectiles / 0 visible overrides / 0 using characters / "
    "0 spawned attributes / 0 spotted characters / 0 effect locations / 0 actor list actors / 0 "
    "playspace auth playspaces / 0 attach children / 0 attachment data assets\n"
)
