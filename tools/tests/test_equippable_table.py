"""equippable_table.py: the lookup the damage and bundle tools price weapons by.

The display names are a fixed reference set that valplay matches literally, so
the table is pinned entry by entry, not just by shape.
"""
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)

import equippable_table as table

DEFINITIONS = table.EQUIPPABLE_DEFINITIONS
LOOKUP = table.EQUIPPABLE_BY_PATH


class DefinitionTests(unittest.TestCase):
    def test_every_priced_class_is_bound_to_its_own_display_name(self):
        # A swap within a category would preserve the old uniqueness tests.
        paths = {
            "BasePistol/BasePistol": ("Classic", "sidearm"),
            "Slim/SawedOffShotgun": ("Shorty", "sidearm"),
            "AutoPistol/AutomaticPistol": ("Frenzy", "sidearm"),
            "Luger/LugerPistol": ("Ghost", "sidearm"),
            "Compact/CompactPistol": ("Compact Pistol", "sidearm"),
            "Revolver/RevolverPistol": ("Sheriff", "sidearm"),
            "Vector/Vector": ("Stinger", "smg"),
            "MP5/SubMachineGun_MP5": ("Spectre", "smg"),
            "PumpShotgun/PumpShotgun": ("Bucky", "shotgun"),
            "AutoShotgun/AutomaticShotgun": ("Judge", "shotgun"),
            "Burst/AssaultRifle_Burst": ("Bulldog", "rifle"),
            "BattleRifle/BattleRifle": ("Warden", "rifle"),
            "Dmr/DMR": ("Guardian", "rifle"),
            "Carbine/AssaultRifle_ACR": ("Phantom", "rifle"),
            "AK/AssaultRifle_AK": ("Vandal", "rifle"),
            "Leversniper/LeverSniperRifle": ("Marshal", "sniper_rifle"),
            "Boltsniper/BoltSniper": ("Operator", "sniper_rifle"),
            "Doublesniper/DS_Gun": ("Outlaw", "sniper_rifle"),
            "LMG/LightMachineGun": ("Ares", "machine_gun"),
            "HMG/HeavyMachineGun": ("Odin", "machine_gun"),
        }
        categories = dict(sidearm="Sidearms", smg="SubMachineGuns", shotgun="Shotguns", rifle="Rifles",
                          sniper_rifle="SniperRifles", machine_gun="HvyMachineGuns")
        expected = {
            "/Game/Characters/_Core/Equippable_Unarmed.Equippable_Unarmed_C": ("Unarmed", "unarmed"),
            "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C": ("Melee", "melee"),
            "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C": ("Spike", "bomb"),
            "/Game/Characters/Deadeye/S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol.Gun_Deadeye_Q_Pistol_C":
                ("Headhunter", "ability"),
            "/Game/Characters/Deadeye/S0/Ability_X/Gun_Giantslayer/Gun_Deadeye_X_Giantslayer_Prototype_"
            "FIreRatePrototype.Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C": ("Tour de Force", "ability"),
        }
        for path, (label, category) in paths.items():
            folder = "SniperRifles" if label == "Guardian" else categories[category]
            name = path.rpartition("/")[2]
            expected[f"/Game/Equippables/Guns/{folder}/{path}.{name}_C"] = label, category
        self.assertEqual({path: (name, kind) for path, name, kind in DEFINITIONS}, expected)

    def test_paths_names_and_categories_are_unique_where_they_must_be(self):
        paths = [path for path, _, _ in DEFINITIONS]
        names = [name for _, name, _ in DEFINITIONS]
        self.assertEqual(len(paths), len(set(paths)), "a class path is defined twice")
        self.assertEqual(len(names), len(set(names)), "a display name is defined twice")

    def test_every_definition_is_a_game_class_path_with_a_known_category(self):
        categories = {"unarmed", "melee", "bomb", "sidearm", "smg", "shotgun", "rifle",
                      "sniper_rifle", "machine_gun", "ability"}
        for path, name, category in DEFINITIONS:
            with self.subTest(path=path):
                self.assertTrue(path.startswith("/Game/"))
                _, dot, class_name = path.rpartition(".")
                self.assertEqual(dot, ".")
                self.assertTrue(class_name.endswith("_C"), class_name)
                self.assertTrue(name.strip() and name == name.strip())
                self.assertIn(category, categories)

    def test_measured_names_are_the_ones_valplay_prices_by(self):
        by_name = {name: category for _, name, category in DEFINITIONS}
        # Not renamed to the 13.06 name: valplay leaves a rename unpriced.
        self.assertEqual(by_name["Compact Pistol"], "sidearm")
        self.assertNotIn("Bandit", by_name)
        for name, category in (("Vandal", "rifle"), ("Phantom", "rifle"), ("Operator", "sniper_rifle"),
                               ("Classic", "sidearm"), ("Spike", "bomb"), ("Melee", "melee"),
                               ("Odin", "machine_gun"), ("Tour de Force", "ability")):
            with self.subTest(name=name):
                self.assertEqual(by_name[name], category)


class LookupTests(unittest.TestCase):
    def test_every_definition_resolves_by_class_path_package_and_archetype(self):
        for path, name, category in DEFINITIONS:
            package, _, class_name = path.rpartition(".")
            for key in (path, package, "Default__" + class_name):
                with self.subTest(key=key):
                    self.assertEqual(LOOKUP[key], (name, category, path))

    def test_an_alias_path_resolves_to_the_canonical_definition(self):
        canonical = "/Game/Equippables/Guns/SniperRifles/Dmr/DMR.DMR_C"
        alias = "/Game/Equippables/Guns/SniperRifles/DMR/DMR.DMR_C"
        self.assertIn(alias, table.EQUIPPABLE_PATH_ALIASES[canonical])
        self.assertEqual(LOOKUP[alias], ("Guardian", "rifle", canonical))
        self.assertEqual(LOOKUP[alias.rpartition(".")[0]], ("Guardian", "rifle", canonical))
        self.assertEqual(LOOKUP["Default__DMR_C"], ("Guardian", "rifle", canonical))

    def test_every_alias_is_for_a_defined_class_and_collides_with_nothing(self):
        defined = {path for path, _, _ in DEFINITIONS}
        for canonical, aliases in table.EQUIPPABLE_PATH_ALIASES.items():
            self.assertIn(canonical, defined)
            for alias in aliases:
                self.assertNotIn(alias, defined)

    def test_matching_is_exact_with_no_case_folding(self):
        path = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"
        self.assertEqual(LOOKUP[path][0], "Vandal")
        for near_miss in (path.lower(), path.upper(), path + " ", " " + path,
                          path.replace("AssaultRifle_AK_C", "AssaultRifle_AK"), ""):
            with self.subTest(near_miss=near_miss):
                self.assertNotIn(near_miss, LOOKUP)

    def test_the_lookup_holds_exactly_the_keys_the_definitions_imply(self):
        expected = set()
        for path, _, _ in DEFINITIONS:
            for variant in (path, *table.EQUIPPABLE_PATH_ALIASES.get(path, ())):
                package, _, class_name = variant.rpartition(".")
                expected |= {variant, package, "Default__" + class_name}
        self.assertEqual(set(LOOKUP), expected)

    def test_default_archetype_keys_do_not_collide_across_definitions(self):
        # Two definitions sharing a class name would silently overwrite each other.
        seen = {}
        for path, _, _ in DEFINITIONS:
            archetype = "Default__" + path.rpartition(".")[2]
            self.assertNotIn(archetype, seen, f"{path} collides with {seen.get(archetype)}")
            seen[archetype] = path


if __name__ == "__main__":
    unittest.main()
