"""Audit tracked working files and the release notice without printing matched data.

The default check needs only Git and Python 3.11+. Use --check-graph with
Cargo 1.86 to check all workspace locks and both default CLI trees.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
APACHE = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
VENDOR = "55610df9a06c4c335282dc567adea3620aa883a71ee1fa1addf2c27575364066"
# Digests of the reviewed registry metadata and the complete upstream texts.
REVIEW = "ec9ccbae08bd454ab6c9685f377f6e7be5e3082dee9f68d11989543eacfb5e19"
ATTRIBUTIONS = "c5202cef7afbf7ea3785f107652313825f676ec5a3d1f08f2b6776d7cad73fb6"
SIMD = "627eff66d6c4b984355e737e8a92b262d584865956e93a1ece6e285a083d8be9"
PROJECT = "866f45b6a5dd880f54445aaba7364f366f6c3fce1c42a7f4a8173e4b73d8886e"
DERIVED = "19128ab4204cb3d1c7d8efea46c58b175ba3f66f2290303c0b5fcf404e0142eb"
TARGETS = {"Windows": "x86_64-pc-windows-msvc", "Linux": "x86_64-unknown-linux-gnu"}
STANDALONE_ROOTS = {
    "crates/vrf-synth-suite",
    "crates/vrfkit-py",
    "crates/vrfkit-ffi",
    "crates/vrf-resilience-tests",
}
ARTIFACTS = re.compile(
    r"(?i)(?:^|/)(?:\.?cache|__pycache__|\.pytest_cache|\.mypy_cache|\.ruff_cache|\.venv|"
    r"node_modules|target(?:-[^/]*)?|out|dist|tmp|temp|exports?|\.refsrc)(?:/|$)|"
    r"\.(?:vrf|replay|parquet|arrow|feather|jsonl|ndjson|vrfview|wasm|glb|gltf|py[co]|cache|tmp|temp|bak|"
    r"zip|gz|tar|7z|rar|exe|dll|so|dylib|pdb|bin|dmp|dump|pak|ucas|utoc|uasset|umap|uexp|ubulk|"
    r"db|sqlite|log|pem|key|pfx|p12)$|(?:^|/)(?:\.env(?:\..*)?|\.DS_Store|Thumbs\.db|id_rsa|manifest\.json)$|~$"
)
# Common examples are literal placeholders, never arbitrary prefixes.
EXAMPLES = re.compile(r"(?i)(?:-?[a-z]|file|input|example|sample(?:-[123])?|match|replay|missing|test|other|synthetic)\.vrf")
RULES = {
    "replay": re.compile(r"""(?i)(?<![\w.-])[\w.-]+(?:\.vrf\b|\.replay(?=["'\x60]))"""),
    "uuid": re.compile(r"(?i)(?:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|(?<![0-9a-f])[0-9a-f]{32}(?![0-9a-f]))"),
    "account": re.compile(r'''(?i)\b(?:puuid|riot_?id|account_?id|player_?subject|game_?name|tag_?line)["']?\s*[:=]\s*(?:["'][^"'\r\n]{3,128}["']|[a-z0-9_-]{16,})'''),
    "subject": re.compile(r"""(?i)\bsubject["']?\s*[:=]\s*["'][a-z0-9_-]{20,}["']"""),
    "riot-tag": re.compile(r"(?<![\w./])[\w]{3,16}#[\w]{3,5}(?!\w)"),
    "puuid": re.compile(r"(?<![A-Za-z0-9_-])[A-Za-z0-9_-]{70,90}(?![A-Za-z0-9_-])"),
    "email": re.compile(r"[\w.+%-]{1,64}@[\w.-]{1,253}\.[A-Za-z]{2,63}"),
    "user-path": re.compile(r'''(?i)(?:/(?:home|Users)/|[a-z]:[\\/]+Users[\\/]+)[^\\/\s"'<>]+'''),
    "token": re.compile(
        r"(?i)(?:gh[pousr]_[a-z0-9]{20,}|github_pat_[a-z0-9_]{20,}|(?:AKIA|ASIA)[A-Z0-9]{16}|"
        r"RGAPI-[0-9a-f-]{32,}|sk-[\w-]{20,}|xox[baprs]-[\w-]{12,}|AIza[\w-]{35}|"
        r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----|eyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{8,}|"
        r"bearer\s+[\w./+=-]{12,}|https?://[^/\s:@]+:[^/\s@]+@|"
        r'''(?:token|password|passwd|secret|api[_-]?key|access[_-]?key)["']?\s*[:=]\s*(?:["'][^"'\r\n]{8,}["']|[\w/+=-]{8,}(?![\w.(])))'''
    ),
    "license-header": re.compile(r"(?i)(?:SPDX-License-Identifier\x3a(?!\s*Apache-2\.0\s*(?:$|\n|\*/))\s*\S+|licensed under (?:the )?(?:MIT|[AL]?GPL|BSD)\b)"),
    "binary-dump": re.compile(r"(?:0[xX][\da-fA-F]{2},\s*){32,}|(?:\\x[\da-fA-F]{2}){32,}|[a-zA-Z0-9+/]{256,}={0,2}|version https://git-lfs\.github\.com/spec/v1"),
}
# Only previously reviewed fixtures, synthetic literals, documentation examples
# and schema constants. Fingerprints bind the sorted multiset of matches to its
# tracked file. Copying a literal elsewhere or adding a duplicate fails closed.
REVIEWED = {
    ".github/workflows/ci.yml": "611b86ca68196fdcc58b987076c05cc750eb21878dd78d082a3532b21a56ac5b",
    "crates/vrf-container/src/error.rs": "aa809cd8dc4999b002dfd332ee673af98c96d7a42795139a1c61d51ae6cfad8e",
    "crates/vrf-container/src/limits.rs": "aa809cd8dc4999b002dfd332ee673af98c96d7a42795139a1c61d51ae6cfad8e",
    "crates/vrf-decode/src/ftext.rs": "d4e4c6ccd31c7b400aff37f336fdd10b164ed6f654058dd9d17f012628383a90",
    "crates/vrf-decode/src/table.rs": "27f72da6e52141983027a962f8165a101965efb01b7f0371f69496b0ac0e0072",
    "crates/vrf-decode/src/tests/blueprint_fields.rs": "d4e4c6ccd31c7b400aff37f336fdd10b164ed6f654058dd9d17f012628383a90",
    "crates/vrf-decode/src/tests/scalar.rs": "0e93028b934e167307193462995df62df14a722879da70375ec4fcb1f37a68b8",
    "crates/vrf-export/src/ipc/actors.b64": "bb0b84203e28cb8e9d1214b32e443d021943ab847bf942323cc8f7cc1de36863",
    "crates/vrf-export/src/ipc/checkpoint_actors.b64": "6418e0981249f39e95938b01e3c12ed267e0305b17b574b1fd24a48d998f2409",
    "crates/vrf-export/src/ipc/checkpoint_fields.b64": "4232a65eb4de5cb9505cb196ad5bfa35d91dff23150fc5d4d81be168fc270d76",
    "crates/vrf-export/src/ipc/fields.b64": "f074e8ac3ec0f98828df26a886d6baf71600a86bd476f4d7bd87602b85873071",
    "crates/vrf-resilience-tests/Cargo.toml": "6e62d2bd9b714184ed49248866d924e5559b1dae289e499add32893de23baaa5",
    "crates/vrf-resilience-tests/tests/resilience/cli.rs": "74d98acca3694614e676e15a3fff02db2811c3035d01f8292e3685ffddc1dcaa",
    "crates/vrf-resilience-tests/tests/resilience/fixtures.rs": "73ef71a0acdb02ba5f97658f2fa7142bf41448522a7a03b9ed4e64e2bf1522c3",
    "crates/vrf-synth-suite/SUITE.md": "95a06e36fb539031e683fadc6843dd72b773d248c9526d5b8c6b4feea88f301f",
    "crates/vrf-synth-suite/benchmark.py": "e5a41302d4992cb1bbb6c65398de21c6e21385d4eaeeed01c99224692218288c",
    "crates/vrf-synth-suite/src/main.rs": "e5a41302d4992cb1bbb6c65398de21c6e21385d4eaeeed01c99224692218288c",
    "crates/vrf-synth-suite/src/utility.rs": "42b87cedf3deaf97ec405e93a8f177f5485b08a398a7e093b10f587f421e3640",
    "crates/vrf-synth-suite/tests/conformance.py": "90287b9b4280a90767ef7307281b91bf2acc4ed28a98ba9563d91e89e47bb51d",
    "crates/vrf-transform/src/sbox.rs": "458300556dff986a9cd6ebec1df1f8202ed72f8a42319e23cd6d1f5bc2929c7d",
    "crates/vrf-transform/tests/data/recovered_1311_vectors.rs": "f59b07d1c92b81a79629d6d46377981828e132259fbba20e396067c8f0888a72",
    "crates/vrfkit-ffi/tests/abi.rs": "2cfec858ab104a4fea755e9ece67f8d68bb64a79d0c3c270aa6e6c7ea2dce275",
    "crates/vrfkit-py/tests/fixtures.py": "3393f50bf57a268ffcc05b4dd14091347fdb7f9e81a3f6fc0c27c99b0127c9a3",
    "crates/vrfkit/src/cli.rs": "ec3b1ef0de398171861bbddbb175110fafbb8757f11704203f9e62f3db7c7e4d",
    "crates/vrfkit/src/diagnose.rs": "772b38ee19bac0376810c69ba4d72ab05b981d6b42602467626c9b0a5be8e2ed",
    "crates/vrfkit/src/driver/publish.rs": "6576fe60ca2be5ab436c285c27f744ce5dbce22a57817fad2c6a31d9dca0111f",
    "crates/vrfkit/src/gameplay/abilities/window.rs": "eaed9cc40ccfa5a71d68f8df4cfd295423994b7d713fa6da52a9b1ba7c308539",
    "crates/vrfkit/src/reader_input.rs": "bfd878c95a1880e2fb13bebf7cb7e5012397963bad4c12ec94c4821e9c542731",
    "crates/vrfkit/src/sink/blobs/tests.rs": "c0da217a0c05c1f57c5464e730d8e8fbded947c343985c1200b26f70cfd86695",
    "crates/vrfkit/src/sink/measured_routes.rs": "561e7e5218f26cba9348615971d25c1ce7b1d822afead1be87050e3e5f56921f",
    "crates/vrfkit/src/sink/stream.rs": "6db573461bfde1bda1e8d6fc5d1d9561c55422ee23463e794f3cd3881880b5bb",
    "crates/vrfkit/src/wire/declarations/voice.rs": "f193976dac84ce77bcc4ba85893437967a30a6f581e9096a867d7366b0133793",
    "crates/vrfkit/tests/checkpoint_partials.rs": "4ba4759b0aaa99a7145821547b640d0f85853071988afd168b5648f2b0f9aa90",
    "crates/vrfkit/tests/checkpoint_schema_losses.rs": "49eaa7dbb393cd8d22d9fc1e0ad7478a4c4bfc9c4c23d5fb9a63ed8a01889c8b",
    "crates/vrfkit/tests/checkpoint_unread.rs": "9be64d85194835688acb5eddeebb6bac663bfcf2e7ad334e06d27378356a0d53",
    "crates/vrfkit/tests/cli_input.rs": "c9f251c29dd3a3f52a0efb3c21023814d3a119cd1a1d6ae7b9c2ce97e458d744",
    "crates/vrfkit/tests/cli_messages.rs": "857718efa72f8cdbce342b75c130f2ce6aa9609751d6a6ed8b99c10a648b87b3",
    "crates/vrfkit/tests/corrupt_archive.rs": "77805c0bb0a4026078789719f213be343aa64cac80f9cac3d42cfd14913d997f",
    "crates/vrfkit/tests/frame_skips.rs": "2deba11c0cec283d06ee18c401257e7a60324bd6235a2c1b4a3a6a05573b4b5a",
    "crates/vrfkit/tests/gameplay.rs": "6731735c2a741ab2bafd6c4452aee546bc03b7175aafb6565c167724f46bf940",
    "crates/vrfkit/tests/reader_checkpoints/index.rs": "48d4bc19894f40e6698f6842ef7bb6c7c4dff3168f1a0f3871148942999eed86",
    "crates/vrfkit/tests/wire_reader.rs": "819530641bab515edfd0ad2887a9aaa06bbc1662fab636f81619fa7e8351e0d0",
    "tools/ability_updates.py": "eaed9cc40ccfa5a71d68f8df4cfd295423994b7d713fa6da52a9b1ba7c308539",
    "tools/apply_type_corrections.py": "27f72da6e52141983027a962f8165a101965efb01b7f0371f69496b0ac0e0072",
    "tools/baselines/bench.json": "6412837754da8e2657d620dcadf2e0701eb3d40817e2ffa2c89961b82c4fe3cd",
    "tools/baselines/build_1210.json": "9883357c2db1df7adde8c6189f4febe03b0cc1da1a3ca3bdcd224b8762fdf073",
    "tools/baselines/build_1211.json": "9fc6bcd9fabb4a2664c5add85f2b8f763cddcc450270d8638b2bdd7036653e01",
    "tools/baselines/build_1300.json": "9f4ea75b4409d78e9731aa3d7383d4d62b983176146ad829c1076cfe4e91aa6c",
    "tools/baselines/build_1301.json": "6412837754da8e2657d620dcadf2e0701eb3d40817e2ffa2c89961b82c4fe3cd",
    "tools/baselines/build_1302.json": "d5e382eb07fcf88f86d3ec5bbdaad77268a76abc3caa425749c60cc1afd5a79d",
    "tools/baselines/build_1304.json": "eab3e1c07ee2a8971f4b4ef82d8baccb609b1abb1c0ffd9e6043ff79fe5adaf8",
    "tools/baselines/build_1305.json": "c5cf683bf9763ef30f731e496d40a2a6794d85e75a8b126dcb5167eed0db958d",
    "tools/baselines/build_1306.json": "f27924e6727cfc997818ce256e94ee7bee4884d147a25abf67d96fc83d9c8035",
    "tools/baselines/build_1308.json": "cfe3d6e304edfc9643b660c4a74481d6937e8759126de3d110b8a16e794563a9",
    "tools/baselines/build_1309.json": "2fc3ddb6e994e2558b76cce8ab6a78c03a7cfba59925de3ebfc4e39ea2c8891d",
    "tools/baselines/build_1310.json": "9645f9cc54fd954c6a9a81d147a0181b2190c7c39ca4defb13962d4276f1a35d",
    "tools/baselines/build_1311.json": "8a2604635784618754815dc293308802e4c843135f7ddfb6ea22a8da62a8f337",
    "tools/baselines/build_china_1311.json": "34eec7e68ec465c582ad9a21724dc2cdc789a7ea556d565c88698fa96fc2974f",
    "tools/baselines/checkpoint_02d4d478.json": "6412837754da8e2657d620dcadf2e0701eb3d40817e2ffa2c89961b82c4fe3cd",
    "tools/baselines/export_02d4d478.json": "6412837754da8e2657d620dcadf2e0701eb3d40817e2ffa2c89961b82c4fe3cd",
    "tools/baselines/metrics_builds.json": "4520d2baf0e6b64d1b0778fca0443636b758c8c4af39448b9e81455ed3a24f9a",
    "tools/charge_fields.py": "878fd1485da19c8d43c0af0f150bdfbc3cbedb13031f1a5efc9f0ff405eff6fe",
    "tools/check_entry_survival.py": "6501804ade74a8918520767b1034d44f10250a78b55f9534bd1a0100c3b9b888",
    "tools/communication_calls.py": "f193976dac84ce77bcc4ba85893437967a30a6f581e9096a867d7366b0133793",
    "tools/fixtures/native_bulk_vectors.json": "f813474d075e4ff2492bfcb72332e5f1f291e047c54cc928fa4e51a6ddc7257d",
    "tools/package_release.py": "93f6f92e794f7e641362df8a346d519c1da9246f1f260cb933fc0b8311ab6a1b",
    "tools/rpc_signatures.py": "f193976dac84ce77bcc4ba85893437967a30a6f581e9096a867d7366b0133793",
    "tools/tests/test_ability_updates.py": "4eb46a3d64aaedf117af5fadc6e6b231403a278e380f6120d426e3519061f990",
    "tools/tests/test_aggregate_matches.py": "fd5bcf074742bd7d9882d3793576d20c482e23cb86b7ab77e5431e346caaf847",
    "tools/tests/test_analyze_raw_properties.py": "bb9478e24e1f8bb2fbc04ce7cd44e4b88a856f6df8eeaf8caf5fb3b78f5bbcc9",
    "tools/tests/test_apply_type_corrections.py": "49832fbd1e979dbadab2973a8118eae8e94bad67ee4345fd2080cf87e33152ee",
    "tools/tests/test_atomic_outputs.py": "d09006cd71aa34adf35a864d0425b181ae70388d4e7a3828953085e5ab149200",
    "tools/tests/test_baseline_schemas.py": "54891d34ae95f63252be44cbff5ea12d645a13803682ce9ea6f9c85d61348f49",
    "tools/tests/test_bench_export.py": "25653760127ea6497ace3cd1c8fc5d87d2921f6e3346106b280610c4f8ad8488",
    "tools/tests/test_benchmark_resources.py": "722925c23d57d6493237f65ddfcae2a5dd11973987cfa05fe2e35c708711584d",
    "tools/tests/test_charge_fields.py": "878fd1485da19c8d43c0af0f150bdfbc3cbedb13031f1a5efc9f0ff405eff6fe",
    "tools/tests/test_check_corpus_baseline.py": "bb3dc9574a8dd7c2fb119418b408fec54285c0f2f5e633c18db8d3b278640a6b",
    "tools/tests/test_check_decode_errors_corpus.py": "fe038fc1a3ad822aa8246819aadb9a1851ba106ef8e792f5bc8e2c1882ac29a3",
    "tools/tests/test_check_docs.py": "fec00416c9e09c5275b63ac10e617ab963debae714bd4af03f6433ba93616af4",
    "tools/tests/test_check_export_baseline.py": "ae3138b25714f72eba63ffe6f7caeda4137fa70b69aadd74638bed6552a6fe7d",
    "tools/tests/test_check_metrics_baseline.py": "b72ffc80b600ab9380481cf499a4afb74a103fabd946eb0e3d3e15a0f8c7904a",
    "tools/tests/test_communication_calls.py": "f193976dac84ce77bcc4ba85893437967a30a6f581e9096a867d7366b0133793",
    "tools/tests/test_corpus_scan.py": "4b5c9e2ee585b3f6e4530918764fc3b90aed62b7766c3dba60a4df4086e94460",
    "tools/tests/test_export_formats.py": "9b1f4a6451cf08f815ec2dcf2e4f754dde2a8f23af6bfa0cc14da923350cb283",
    "tools/tests/test_export_jsonl.py": "f5f251a83f2dc30554f6233020c6404fbeebcd04f00b163cca1afb773d8df7e9",
    "tools/tests/test_extract_ability_stats.py": "939cf27d3a48129e372ad3d9d7967a32dcd4a178bc24b3e5c0713e77182d701b",
    "tools/tests/test_extract_unique_ids.py": "c3c1366c854181a6564fc8ad9bcae6ac2170c106c8d7ca92edee3b02701933ff",
    "tools/tests/test_levitation.py": "35f8aca77f1b3f7bfacd274541ae9fa52d038a3d70503597f14ed2fe31b8f255",
    "tools/tests/test_map_analytics.py": "2ca00186641bdab7416342cf59dfecb6a7f0edfff40903a086edb6b648de1e94",
    "tools/tests/test_match_summary_card.py": "587e95a7e9a344ba060882d95c3c7ae0c561fe589d890a7170880b4f7502a4b3",
    "tools/tests/test_movement_wire.py": "adaa64757cd48b72893bf9878d2d66006a6576f3ecd9bcbeed53a62b46844122",
    "tools/tests/test_replay_diff.py": "bfd17b17def14accedcf6dfdf4f565bb3dac58b1ae5f343a887b4452eb42637e",
    "tools/tests/test_replay_workflows.py": "a9408e396615a0ac5b953b427c6af86a80025fc1c379e98a9dfcae7e163e63c2",
    "tools/tests/test_tactical_metrics.py": "b5b9d23ee25bcb30cb3a301788dbb930837ff509a05e594b6a9434e97403c157",
    "tools/tests/test_to_valplay_bundle.py": "5591614b3b76fe766ca65b3a234839fa40a39137c7df9b32ce1a36a80d7622bf",
    "tools/tests/test_validate_corpus.py": "36ff0fd96f0fca4d7d3a0017000b4f2a565ed8dc62fbee57126ca451ac0ca907",
    "tools/tests/test_validate_type_evidence.py": "a948f65120c68417f707a11e967258951f22913398787120cd28c4316a17c191",
    "tools/tests/test_verify_build_corpus.py": "c6a9b133af9da85f556c51328686b8f7a1b8c1ba3bba9d51b8f1c656f37ad95b",
    "vendor/oozextract/src/decoder/huffman.rs": "75c3eea2e8961648b3ea3da1ae426924cf2fba1c6f37777544cde0d2013ee473",
}


def digest(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def hits(text: str):
    lower = text.lower()
    for rule, pattern in RULES.items():
        if rule == "subject" and "subject" not in lower:
            continue
        if (rule == "email" and "@" not in text) or (rule == "riot-tag" and "#" not in text):
            continue
        if rule == "replay" and ".vrf" not in lower and ".replay" not in lower:
            continue
        if rule == "license-header" and "license" not in lower:
            continue
        for match in pattern.finditer(text):
            value = match.group()
            if rule == "replay" and EXAMPLES.fullmatch(value):
                continue
            if rule == "puuid" and not (any(c.isdigit() for c in value) and
                                        any(c.isupper() for c in value) and any(c.islower() for c in value)):
                continue
            yield rule, match.start(), value


def fingerprint(matches) -> str:
    return digest("\n".join(sorted(f"{rule}\0{value}" for rule, _, value in matches)))


def scan_file(path: str, data: bytes) -> list[tuple[str, int]]:
    problems = []
    # The offline checksum generator uses one small, declaration-only fixture.
    fixture = (path == "tools/fixtures/checksum_export/manifest.json"
               and hashlib.sha256(data.replace(b"\r\n", b"\n")).hexdigest()
               == "760eaaecfe5db12d332485989442a8fd920f463a276b7347e05dcb95c89c8cb6")
    if ARTIFACTS.search(path) and not fixture:
        problems.append(("artifact", 0))
    if any(hits(path)):
        problems.append(("sensitive-path", 0))
    try:
        text = data.decode("utf-8-sig").replace("\r\n", "\n")
    except UnicodeDecodeError:
        return problems + [("binary", 0)]
    if "\0" in text or data.startswith((b"MZ", b"\x7fELF", b"glTF", b"PK\x03\x04")):
        problems.append(("binary", 0))
    matches = list(hits(text))
    if matches and REVIEWED.get(path) != fingerprint(matches):
        # A large dump can trigger thousands of findings. Walk the text once.
        previous, line = 0, 1
        for rule, offset, _ in sorted(matches, key=lambda hit: hit[1]):
            line += text.count("\n", previous, offset)
            previous = offset
            problems.append((rule, line))
    return problems


def tracked(root: Path) -> list[str]:
    result = subprocess.run(["git", "ls-files", "--stage", "-z"], cwd=root, capture_output=True, check=True)
    paths = []
    for record in result.stdout.split(b"\0"):
        if not record:
            continue
        header, raw = record.split(b"\t", 1)
        mode, _, stage = header.split()
        if mode not in (b"100644", b"100755") or stage != b"0":
            raise ValueError("nonregular or unmerged entry")
        paths.append(raw.decode("utf-8"))
    if not paths:
        raise ValueError("empty index")
    return paths


def registry_review(packages: list[dict], rows: list[tuple[str, ...]]) -> str:
    locked = sorted((p["name"], p["version"], p["source"], p["checksum"])
                    for p in packages if "source" in p)
    return digest("\n".join("\t".join(row) for row in locked + sorted(rows)))


def notice_rows(notice: str) -> list[tuple[str, ...]]:
    return re.findall(r"^\| ([\w-]+) \| ([\w.+-]+) \| (Windows|Linux|both|other) \| ([^|\n]+) \|$",
                      notice, re.M)


def licenses(files: dict[str, str]) -> list[str]:
    issues = []
    workspace = tomllib.loads(files["Cargo.toml"])["workspace"]
    packages = tomllib.loads(files["Cargo.lock"])["package"]
    notice = files["NOTICE.md"]
    project, heading, rest = notice.partition("\n# Third-party notices\n")
    derived = project + heading + rest.partition("\n# Disclaimer\n")[0]
    if workspace["package"]["license"] != "Apache-2.0" or digest(files["LICENSE"]) != APACHE:
        issues.append("workspace-license")
    if digest(project) != PROJECT or digest(derived) != DERIVED:
        issues.append("source-notice")
    version = workspace["package"]["version"]
    excluded = set(workspace.get("exclude", []))
    nested_locks = {path for path in files if path.endswith("/Cargo.lock")}
    if (excluded != {"vendor/oozextract"} | STANDALONE_ROOTS
            or nested_locks != {d + "/Cargo.lock" for d in STANDALONE_ROOTS}
            or any(d + "/Cargo.toml" not in files for d in STANDALONE_ROOTS)):
        issues.append("local-lock")
    local = {(p["name"], p["version"]) for p in packages if "source" not in p}
    manifests = set()
    for path, text in files.items():
        if not path.endswith("/Cargo.toml"):
            continue
        directory = path.removesuffix("Cargo.toml")
        dir_key = directory.rstrip("/")
        manifest = tomllib.loads(text)
        crate = manifest["package"]
        name = crate["name"]
        if path.startswith("vendor/"):
            license_text = files[directory + "LICENSE"]
            if (directory != "vendor/oozextract/" or name != "oozextract" or crate.get("license") != "MIT"
                    or digest(license_text) != VENDOR or license_text not in derived
                    or f"oozextract\n{crate['version']}]" not in derived):
                issues.append("vendor-notice")
        else:
            if crate.get("license") not in ({"workspace": True}, "Apache-2.0"):
                issues.append("crate-license")
            if directory.startswith("crates/"):
                if files.get(directory + "LICENSE") != files["LICENSE"]:
                    issues.append("crate-license-text")
                crate_notice = files.get(directory + "NOTICE.md", "")
                if not crate_notice.startswith(project) or (
                        name in {"vrf-bitio", "vrf-decode", "vrf-transform", "vrfkit"} and crate_notice != derived):
                    issues.append("crate-notice")
        if dir_key in STANDALONE_ROOTS:
            nested_ws = manifest.get("workspace")
            nested_lock_text = files.get(directory + "Cargo.lock")
            declared = crate.get("version", "0.0.0")
            if (not isinstance(nested_ws, dict)
                    or nested_ws.get("package", {}).get("license") != "Apache-2.0"
                    or crate.get("license") != {"workspace": True}
                    or not nested_lock_text):
                issues.append("local-lock")
            else:
                nested_pkgs = tomllib.loads(nested_lock_text)["package"]
                nested_local = {(p["name"], p["version"]) for p in nested_pkgs if "source" not in p}
                if (nested_local - local != {(name, declared)}
                        or ("vrfkit", version) not in nested_local):
                    issues.append("local-lock")
            continue
        declared = crate.get("version", "0.0.0")
        manifests.add((name, version if declared == {"workspace": True} else declared))
    if local != manifests or ("vrfkit", version) not in local or ("oozextract", "0.5.4") not in local:
        issues.append("local-lock")
    rows = notice_rows(notice)
    locked = sorted((p["name"], p["version"]) for p in packages if "source" in p)
    if sorted(row[:2] for row in rows) != locked or registry_review(packages, rows) != REVIEW:
        issues.append("registry-review")
    texts = notice.partition("## Additional license texts and notices\n")[2]
    if digest(texts) != ATTRIBUTIONS:
        issues.append("binary-attributions")
    if any(name == "flate2" for name, _ in locked):
        versions = [v for n, v in locked if n == "simd-adler32"]
        if len(versions) != 1 or digest(simd_text(texts, versions[0])) != SIMD:
            issues.append("simd-adler32-mit")
    return issues


def simd_text(texts: str, version: str) -> str:
    marker = f"### simd-adler32 {version} / LICENSE.md\n\n\x60\x60\x60\n"
    return texts.partition(marker)[2].partition("\n\x60\x60\x60\n")[0]


def check_locks(root: Path, files: dict[str, str]) -> list[str]:
    """Let Cargo verify dependency edges, including feature-selected writers."""
    def packages(rows):
        return sorted((p["name"], p["version"], p.get("source") or "") for p in rows)

    for directory in ["", *sorted(STANDALONE_ROOTS)]:
        lock = (Path(directory) / "Cargo.lock").as_posix()
        if lock not in files:
            return ["locked-dependency-graph"]
        result = subprocess.run(
            ["cargo", "metadata", "--locked", "--format-version", "1", "--all-features"],
            cwd=root / directory, capture_output=True,
        )
        if result.returncode:
            return ["locked-dependency-graph"]
        metadata = json.loads(result.stdout)
        if (packages(metadata["packages"]) != packages(tomllib.loads(files[lock])["package"])
                or Path(metadata["workspace_root"]).resolve() != root / directory
                or (directory and len(metadata["workspace_members"]) != 1)):
            return ["locked-dependency-graph"]
    return []


def check_graph(root: Path, notice: str) -> list[str]:
    rows = notice_rows(notice)
    problems = []
    for target, triple in TARGETS.items():
        result = subprocess.run(["cargo", "tree", "--locked", "-p", "vrfkit", "--target", triple,
                                 "--edges", "normal", "--prefix", "none", "--format", "{p}"],
                                cwd=root, capture_output=True, check=True)
        # Path packages show their directory in parentheses. Keep proc macros.
        actual = set()
        for line in result.stdout.decode().splitlines():
            name, version, *extra = line.split()
            if extra and extra[0] not in {"(*)", "(proc-macro)"}:
                continue
            actual.add((name, version.removeprefix("v")))
        expected = {(n, v) for n, v, scope, _ in rows if scope in (target, "both")}
        if not actual or actual != expected:
            problems.append(target + "-dependency-graph")
    return problems


def audit(root: Path, graph: bool = False) -> int:
    paths = tracked(root)
    files = {}
    flags = 0
    for index, path in enumerate(paths, 1):
        source = root / path
        if source.is_symlink() or not source.is_file() or source.resolve() != root / path:
            raise ValueError("missing or redirected file")
        data = source.read_bytes()
        for category, line in scan_file(path, data):
            flags += 1
            if flags <= 50:
                print(f"tracked file {index}, line {line}: {category}", file=sys.stderr)
        if source.name in {"Cargo.toml", "Cargo.lock", "LICENSE", "NOTICE.md"}:
            files[path] = data.decode("utf-8").replace("\r\n", "\n")
    issues = licenses(files)
    if graph:
        issues.extend(check_locks(root, files))
        issues.extend(check_graph(root, files["NOTICE.md"]))
    for issue in issues:
        print(f"license review: {issue}", file=sys.stderr)
    flags += len(issues)
    print(f"Release hygiene: {len(paths)} tracked files, {len(notice_rows(files['NOTICE.md']))} "
          f"registry packages, {flags} flags")
    return int(bool(flags))


class _RedactedArgumentParser(argparse.ArgumentParser):
    def error(self, message: str):
        print("usage: audit_release_hygiene.py [-h] [--check-graph]", file=sys.stderr)
        print("audit_release_hygiene.py: error: invalid arguments", file=sys.stderr)
        raise SystemExit(2)


def main(argv=None) -> int:
    parser = _RedactedArgumentParser(prog="audit_release_hygiene.py", description=__doc__)
    parser.add_argument("--check-graph", action="store_true", help="verify all locks and CLI dependencies with Cargo")
    args = parser.parse_args(argv)
    try:
        return audit(ROOT, args.check_graph)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, subprocess.CalledProcessError):
        # Diagnostics can contain the very values the scan is trying to protect.
        print("Release hygiene incomplete. Check Git, tracked files, manifests and toolchain.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
