# /// script
# requires-python = ">=3.13"
# dependencies = []
# ///
"""Find AiNKI namespace descriptions that the v3.3.0 upgrade dropped.

The upgrade dropped the `decks` table. SQLite keeps the bytes of dropped
rows in free pages until it reuses them, and AiNKI never runs VACUUM, so a
raw copy of `ainki.db` (and `ainki.db-wal`) may still hold them. This script
reads the files byte by byte, finds every record shaped like a row of
`decks`, and prints what it finds as JSON lines:

    {"user_id": 1, "name": "Networking::TCP", "description": "...",
     "source": "ainki.db@123456"}

Usage: python3 recover_descriptions.py ainki.db [ainki.db-wal ...] > found.jsonl

It only reads the files. Standard library only; Python 3.13 or later.
"""

from __future__ import annotations

import json
import re
import sys
from collections.abc import Iterator
from dataclasses import asdict, dataclass
from pathlib import Path

STATUSES = frozenset({"active", "paused", "archived"})


@dataclass(frozen=True, slots=True)
class Found:
    user_id: int
    name: str
    description: str
    source: str


def varint(buf: bytes, at: int) -> tuple[int, int] | None:
    """SQLite's big-endian varint at `at`: (value, next offset), or None."""
    value = 0
    for i in range(9):
        if at + i >= len(buf):
            return None
        byte = buf[at + i]
        if i == 8:
            return (value << 8) | byte, at + 9
        value = (value << 7) | (byte & 0x7F)
        if byte < 0x80:
            return value, at + i + 1
    return None


def int_size(serial: int) -> int | None:
    """Bytes of an integer serial type; None if it isn't one."""
    return {1: 1, 2: 2, 3: 3, 4: 4, 5: 6, 6: 8, 8: 0, 9: 0}.get(serial)


def read_int(buf: bytes, at: int, serial: int) -> int:
    if serial == 8:
        return 0
    if serial == 9:
        return 1
    size = int_size(serial) or 0
    return int.from_bytes(buf[at : at + size], "big", signed=True)


def text_len(serial: int) -> int | None:
    """Bytes of a text serial type; None if it isn't text."""
    return (serial - 13) // 2 if serial >= 13 and serial % 2 == 1 else None


def record_at(buf: bytes, at: int, source: str) -> Found | None:
    """A `decks` row starting at `at`, if one is there.

    Two shapes are tried: the last one (id, user_id, name, description,
    created_at, status) and the one before migration 0034 (id, user_id,
    name, description, preset_id, exam_date, created_at).
    """
    head = varint(buf, at)
    if head is None:
        return None
    header_len, pos = head
    if header_len not in range(7, 40):
        return None
    end = at + header_len
    serials: list[int] = []
    while pos < end:
        v = varint(buf, pos)
        if v is None:
            return None
        serial, pos = v
        serials.append(serial)
    if pos != end or len(serials) not in (6, 7):
        return None
    # The id is the rowid: stored as NULL.
    if serials[0] != 0:
        return None
    user_serial, name_serial, desc_serial = serials[1], serials[2], serials[3]
    if int_size(user_serial) is None:
        return None
    name_len, desc_len = text_len(name_serial), text_len(desc_serial)
    if name_len is None or desc_len is None or name_len == 0:
        return None
    rest = serials[4:]
    if len(serials) == 6:
        created, status = rest
        if int_size(created) is None or text_len(status) not in (6, 8):
            return None
        tail = [int_size(created) or 0, text_len(status) or 0]
    else:
        preset, exam, created = rest
        if int_size(preset) is None or int_size(created) is None:
            return None
        if exam != 0 and text_len(exam) is None:
            return None
        tail = [int_size(preset) or 0, text_len(exam) or 0, int_size(created) or 0]
    body = end
    user_size = int_size(user_serial) or 0
    if body + user_size + name_len + desc_len + sum(tail) > len(buf):
        return None
    user_id = read_int(buf, body, user_serial)
    p = body + user_size
    try:
        name = buf[p : p + name_len].decode("utf-8")
        description = buf[p + name_len : p + name_len + desc_len].decode("utf-8")
    except UnicodeDecodeError:
        return None
    if user_id <= 0 or not name.strip() or "\x00" in name + description:
        return None
    if len(serials) == 6:
        s = p + name_len + desc_len + tail[0]
        status = buf[s : s + tail[1]].decode("utf-8", errors="replace")
        if status not in STATUSES:
            return None
    return Found(user_id, name, description, f"{source}@{at}")


# A row's header starts with its length (7 to 39 bytes for these rows) and
# then the id's serial type, 0, since the id is the rowid. Only offsets
# that start so are tried, which keeps a large file fast.
START = re.compile(rb"(?=[\x07-\x27]\x00)")


def scan(path: Path) -> Iterator[Found]:
    buf = path.read_bytes()
    for m in START.finditer(buf):
        found = record_at(buf, m.start(), path.name)
        if found is not None:
            yield found


def main(paths: list[str]) -> int:
    if not paths:
        print(__doc__, file=sys.stderr)
        return 2
    seen: set[tuple[int, str, str]] = set()
    with_text = 0
    for raw in paths:
        for f in scan(Path(raw)):
            key = (f.user_id, f.name, f.description)
            if key in seen:
                continue
            seen.add(key)
            with_text += bool(f.description.strip())
            print(json.dumps(asdict(f), ensure_ascii=False))
    print(
        f"{len(seen)} namespace rows found, {with_text} with a description.",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
