"""Apply witnessed sibling frames to eight declaration-only receivers."""
import unittest

import support
import reflection_methods as rpc
from reflection_schema import BUILDS, measured
from replication_schema import Declarations
from test_reflection_methods import CURRENT, frame, read
from wire_bits import WireError
from wire_fixtures import BitWriter, field_row


def candidate(path, method, crc):
    d = Declarations({path: {0: (method, crc)}}, {path: 1})
    row = field_row(time_ms=1, packet_id=2, channel_index=3, actor_net_guid=4,
                    handle=0, group_path=path, field_name=method, bit_count=0)
    if method == "Break":
        return d, [row], BitWriter()
    group = path.removesuffix("_ClassNetCache") + ":" + method
    d.slots[group] = 2
    d.members[group] = {0: ("RandomInt", 1312762680)}
    row.update(field_name=method + ".RandomInt", compatible_checksum=1312762680,
               raw_bits=(-17).to_bytes(4, "little", signed=True), bit_count=32)
    return d, [row], frame([row], [0])


class DormantReceivers(unittest.TestCase):
    def test_no_body_authority_from_declarations(self):
        path = support.REPO / "crates/vrfkit/src/wire/reflection/tests/dormant.tsv"
        facts = path.read_text(encoding="ascii").splitlines()
        self.assertEqual(tuple(rpc.RELEASE_PREFIX + b for b in facts[1].split()[1:]), BUILDS)
        receivers = set()
        audio = 0
        for line in facts[3:]:
            receiver, name, crc, mask = line.split("\t")
            self.assertEqual(int(crc), {"PlayAmbientAudio": 3670618462, "Break": 814547396}[name])
            self.assertNotIn(receiver, receivers)
            receivers.add(receiver)
            audio += name == "PlayAmbientAudio"
            d, source, bits = candidate(receiver, name, int(crc))
            raw, width = bits.to_bytes()
            self.assertEqual(width, 57 if name == "PlayAmbientAudio" else 0)
            self.assertIn("B", mask)
            for build in BUILDS:
                for saved in (False, True):
                    self.assertFalse(list(rpc.method_bindings(build, receiver, 0, saved=saved)))
                    if measured(mask, build, saved):
                        with self.assertRaisesRegex(WireError, "rpc_scope" if saved else "rpc_declaration"):
                            rpc.method_call(build, d, source, raw, width, saved=saved)
        self.assertEqual((len(receivers), audio), (8, 7))

    def test_siblings_require_argument_order_width_declaration_and_no_suffix(self):
        for method, crc in (("Break", 814547396), ("PlayAmbientAudio", 3670618462)):
            path = next(m.receiver for choices in rpc._methods().values() for m in choices
                        if m.name == method and m.checksum == crc and measured(m.coverage, CURRENT, False))
            d, source, bits = candidate(path, method, crc)
            result = read(d, source, bits)
            with self.assertRaises(WireError):
                read(d, [], bits)
            for bad in (BitWriter().write(0, 9), BitWriter().extend(bits).write(0, 1)):
                with self.assertRaises(WireError):
                    read(d, source, bad)
            if method == "Break":
                self.assertEqual(len(result.arguments), 0)
                d.members[path][0] = "Break", 750346809
            else:
                self.assertEqual(result.scalar(0), -17)
                for key, width in [(2, 32), (1, 31), (1, 33)]:
                    bad = BitWriter().write(0, 1).packed(key).packed(width).write(0, width).packed(0)
                    with self.assertRaises(WireError):
                        read(d, source, bad)
                group = path.removesuffix("_ClassNetCache") + ":" + method
                d.members[group][0] = "RandomInt", 1312762681
            with self.assertRaises(WireError):
                read(d, source, bits)
