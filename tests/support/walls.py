"""All four split transform routes and a sparse AliveChunks update."""
from .effects import SCREEN, asset
from .evidence import actor, delta, export, field, packed, ref
from .match import CACHE, declarations

TUNNEL = asset("Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel")
ANCHOR = asset("Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager")
FLAME = asset("Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production")
SHOT = asset("Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision")
WAVE = asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave")
CHUNK = asset("Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk")
ROUTES = {
    TUNNEL: (2, "MulticastAddTunnelPoint", 1127608755), ANCHOR: (4, "MulticastAddAnchor", 256808577),
    FLAME: (6, "MulticastAddSmokeScreenPoint", 4206074434), SCREEN: (8, "MulticastAddSmokeScreenPoint", 4206074434),
}
ARGS = {0: ("249", 177696787), 1: ("Translation", 2794273677), 2: ("Scale3D", 1639439377)}
GROUPS = {WAVE: {15: ("AliveChunks", 2654240405), 16: ("AliveChunks", 2056926411)}}
for asset_path, (_, fn, checksum) in ROUTES.items():
    GROUPS[asset_path + CACHE] = {1: (fn, checksum)}
    GROUPS[asset_path + ":" + fn] = ARGS
GROUPS[TUNNEL + ":" + ROUTES[TUNNEL][1]] = {0: ("249", 3900929965), 1: ("Translation", 1558103964),
                                            2: ("Scale3D", 4194281276)}
GROUPS[SCREEN + ":" + ROUTES[SCREEN][1]] = {**ARGS, 3: ("ProjectileLocation", 3168914961),
                                            4: ("ValveDistance", 2659545020), 5: ("CreatingProjectile", 1904779440)}


def point(path, ms, xyz, *, rotation=(0., 0., 0.), scale=(1., 1., 1.), projectile=10):
    who, name, _ = ROUTES[path]
    args = GROUPS[path + ":" + name]
    values = [(str(v), packed("ddd", *v)) for v in (rotation, xyz, scale)]
    if path == SCREEN:
        values.extend([("(8,9,10)", packed("ddd", 8, 9, 10)), (10., packed("d", 10)), (projectile, ref(projectile))])
    return [field(name + "." + args[i][0], ms, who, value, bits=bits, handle=1, group=path + CACHE, checksum=args[i][1])
            for i, (value, bits) in enumerate(values)]


def chunks(ms, *members):
    raw = delta(*[(index, [(16, ref(value))]) for index, value in members])
    return field("AliveChunks", ms, 12, group=WAVE, bits=raw, handle=15, checksum=2654240405)


def walls_export(root, rows=None, *, extra=(), **options):
    actors = [actor(who, path) for path, (who, _, _) in ROUTES.items()]
    actors.extend([actor(10, SHOT), actor(12, WAVE), actor(14, CHUNK), *extra])
    if rows is None:
        rows = [row for ms in (150, 185) for path in ROUTES for row in point(path, ms, (ms, 3., 4.))]
    return export(root, **{**dict(fields=rows, actors=actors, manifest=declarations(GROUPS)), **options})
