"""Independent synthetic identity windows for the checker and the actor index."""
import json
import struct

ONE, TWO = ["-".join(c * n for n in (8, 4, 4, 4, 12)) for c in ("a", "2")]


def string(value):
    return struct.pack("<i", len(value) + 1) + value.encode("ascii") + bytes(1)


def account(value):
    return bytes([248]) + string("Riot") + string(value)


def projection(prefix=248, kind="Riot", subject=ONE):
    return json.dumps({"prefix": prefix, "type": kind, "id": subject}, separators=(",", ":"))


def malformed_projections(subject, other):
    return [
        projection(prefix=7, subject=subject), projection(prefix=249, subject=subject),
        projection(kind="Steam", subject=subject),
        projection(subject=other),
        '{"prefix":248,"type":"Riot"}',
        '{"prefix":248,"type":"Riot","id":"' + subject + '","extra":1}',
        '{"prefix":248,"prefix":248,"type":"Riot","id":"' + subject + '"}',
        '{"prefix":248.0,"type":"Riot","id":"' + subject + '"}',
        '{"prefix":"248","type":"Riot","id":"' + subject + '"}',
        '{"prefix":248,"type":"Riot","id":248}',
        '{"type":"Riot","prefix":248,"id":"' + subject + '"}',
        '{"prefix": 248, "type": "Riot", "id": "' + subject + '"}',
        "{not json", "[]", "null",
    ]
