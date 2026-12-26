"""Exercise the registry, exact asset parents and flash source identities."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import blind_assets as assets
from wire_bits import WireError


class BlindAssetsTests(unittest.TestCase):
    def test_package_ancestry_and_pair(self):
        path = "/Game/Characters/Phoenix/S0/Ability_E/Production/"
        config = "BlindConfig_Phoenix_E_Flash"
        effect = "FXC_Phoenix_E_Blinded_Production"
        registry = {759: (config + "_C", 761), 761: (path + config, None)}
        rule = assets.resolve(registry, 759)
        self.assertEqual(rule.effect, (effect + "_C", path + effect))
        self.assertEqual(rule.body, "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C")
        self.assertEqual(rule.item, path + "Ability_Phoenix_E_FlareCurve_Production."
                         "Ability_Phoenix_E_FlareCurve_Production_C")
        self.assertEqual(len(rule.causers), 2)
        self.assertIn(path + "Projectile_Phoenix_E_FlareCurve_Synced_Right."
                      "Projectile_Phoenix_E_FlareCurve_Synced_Right_C", rule.causers)
        for change in ({759: ("BlindConfig_Unknown_C", 761), 761: (path + "BlindConfig_Unknown", None)},
                       {759: (config + "_C", 762), 762: (path + config, None)},
                       {761: (path + config, 759)}, {761: ("/Game/Unknown/" + config, None)},
                       {761: (path + config.lower(), None)}, {759: (config + "_C", None)}):
            with self.subTest(change=change), self.assertRaises(WireError):
                assets.resolve(registry | change, 759)

    def test_distinct_configs_and_assets(self):
        self.assertEqual(len(assets.CONFIGS), 8)
        self.assertEqual(len(assets.EFFECTS), 8)
        self.assertEqual(len(assets.CAUSERS), 11)
        self.assertEqual(len(assets.ITEMS), 8)
        self.assertNotIn(assets.HAWK, assets.CAUSERS)
        self.assertIn("Pawn_Stealth_4_Decoy_V2_C", assets.DECOY.causers[0])
        self.assertEqual(assets.CONFIGS["BlindConfig_Breach_Q_Flash_C"].effect[0], "FXC_Breach_Q_Blind_C")
        self.assertEqual(assets.CONFIGS["BlindConfig_Grenadier_Flash_C"].body,
                         "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C")
        for name, rule in assets.CONFIGS.items():
            self.assertEqual(rule.config[0], name)
            self.assertEqual(assets.resolve({753: (name, 755), 755: (rule.config[1], None)}, 753), rule)
            self.assertIs(assets.EFFECTS[rule.effect[0]], rule)
            self.assertIs(assets.ITEMS[rule.item], rule)
            for cls in rule.causers:
                self.assertIs(assets.CAUSERS[cls], rule)
