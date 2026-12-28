# SPDX-License-Identifier: Apache-2.0
"""Synthetic data only. No archive or executable needed."""

from base64 import b64decode
from struct import pack
from zlib import decompress

MARKER = "CanaryPrivate"
BRANCH = "++Ares-Core+release-12.10"


def string(value):
    data = value.encode() + b"\0"
    return pack("<I", len(data)) + data


def chunk(kind, data=b""):
    return pack("<II", kind, len(data)) + data


def preamble(branch=BRANCH, *, compressed=False):
    # Matches vrf-testkit's synthetic LocalFileReplay v7 wire format.
    info = (
        pack("<3I", 0x43F4EFDD, 7, 1)
        + pack("<5I", 0x95A4F03E, 0x7E0B49E4, 0xBA43D356, 0x94FF87D9, 7)
        + pack("<3I", 60000, 19, 1234)
        + string(MARKER)
        + pack("<IqIII", 0, 42, compressed, 0, 0)
    )
    header = (
        pack("<6I", 0x2CF5A13D, 19, 0, 1234, 32, 5678)
        + pack("<4I3HI", 1, 2, 3, 4, 12, 10, 1, 123456)
        + string(branch)
        + string(MARKER)
        + pack("<4I", 1001, 1002, 1003, 1)
        + string(MARKER)
        + pack("<3I", 42, 10, 1)
        + string(MARKER)
        + pack("<4f", 15, 30, 33, 250)
        + string(MARKER)
        + bytes([7, 3])
    )
    return info + chunk(0, header)


# Two synthetic ReplayData chunks generated from vrfkit/tests/movement_reader.rs
# with with_roster(replay(&[]), CHARACTER, synthetic_subject), omitting its
# preamble. The repeated movement resolves to one sample and one local player.
# Store the wire bytes here so installed-wheel tests run without Rust.
MOVEMENT = decompress(
    b64decode(
        b"eJxjZGBgaGBmAIOEVwwMBcwQDAEL7Hn4mLSADP3g5KLMghL9kNTiEr2g1MSU1CLf/LLU3NS8knjnnM"
        b"TiYr/UEufE5IxUBiYGPgZGBrdibl8GJ6DGoNSCnMTKYuecTKDSoNTk1Myy1KDU3PySVOeMxKLE5JLU"
        b"otCClMSS1OLgzLz0nFTHoqLESr98x9KS/Lz83PzSYrA7BJhykRwRnJEP1F/knpibqgcxPwCIU4uc8/"
        b"NKivJzclKLrCi3lodBgIGRybpv6UUGcbA/sGmGOI6BkeXRFpsABlkgB+o2uEJguLiXZqaEJeaUpsJU"
        b"s6V1i6sxiAA5zvm5Bfl5QCe6JJYkBpcUpSbmghUxKQMJNkYGGfxBz4AFsAPx5AatBgYJFmA8MAAxSE"
        b"RFgUsBZCBEBELuB4tza4hHvSmtufrjq9Hn9oMP8yMWHmr6/3/PLev9rv/YFdlkLCM97Ke4+f79v/7h"
        b"y01Bu5ffeZdfEZR68e++hbsSZrAsuX/L3zhaerJNHMOBpa/fa5eF//9v729Sbr0pjXvO19yjrz3NY3"
        b"kk/v6fH8mt/j37tGwjS8nkNUdr2af8/v///369L4k5rAwMk/QYGA6onJri/BMoCHLtn//8gfKbrvz1"
        b"n6hW1vvd4e0C61kc//d7xv75/9+/4RzXR/nisDf/93+YwcZwAOSHBqZLrY1i1bLxpnV7z/xJLPghHb"
        b"Ziw4P/9uu/ncuf+N+xg9HdT+wS/9LA4P//syt2rbnyTnP7b+l5IZEl+/NX6EmoMb7c/u3ymWvHVPrF"
        b"GQpe/vrddffq///nhc/e7Vtzkym9Nvpj1SVfcWa3///Trx06+fdWkbsC412V7ML7jE//Ad27nrtWIp"
        b"qRoWEJNwODQafR0wCQICiA//93vtKuU/o/eEln7GPbAOsXfWqH/ucHiQOlhRdsdvpzfI7o7//6NssY"
        b"wdEGIm8zIvLhaUYIhoAD9lxCTOagxABK9GDCNz8ltVjfKT83CUxAckBwCTBV6qHx450Z+pkYhBgY9c"
        b"5kieowcIBSaWlSVmoyJP0AJXqZevxsQxgEQTIFieV5qSnw9AtWIsLkSrbdGMWDCAPUW2xA7JpbUFIJ"
        b"SfJ2QIKLkYECX2IBzUAszMi1g1+Ci6FgweH/5l9vPN/6r37l208XE5cWmV9bd899ittLi/Vpz9LYFt"
        b"1U29pXdv7MmbxpzWFuD7QO8v9duvm1IdCEB+ofl2knpny0PwCMPHtggcl3QkLuZQoDh8Lyy1xpwNLy"
        b"Pw9DQ0qLxbdzv59xOF7jezBhHj9DnO/ta1H//3f7TLwVCXYLACmh7O4="
    )
)
REPLAY = preamble() + MOVEMENT


# Regression fixture from vrf-testkit::archive_that_panics_the_codec.
# The vendored codec rejects this truncated archive before table decoding.
def corrupt_archive():
    body = bytes.fromhex("0c 0a 00 00 07 88 00 05") + bytes(5)
    archive = pack("<II", 64, len(body)) + body
    payload = pack("<4I", 0, 60000, len(archive), 64) + archive
    return preamble(compressed=True) + chunk(1, payload)
