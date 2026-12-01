"""Account-owned chapter ranges for verified native series."""
from decimal import Decimal
import json

SCHEMA = """CREATE TABLE IF NOT EXISTS request_chapter_scope(
    request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
    policy TEXT NOT NULL)"""


def chapter_number(value):
    if type(value) not in (int, float) or not 0 <= value <= 999999:
        raise ValueError("Choose a chapter number between 0 and 999999.")
    if Decimal(str(value)).normalize().as_tuple().exponent < -3:
        raise ValueError("Chapter numbers support up to three decimal places.")
    return int(value) if value == int(value) else value


def get(db, request_id):
    row = db.execute("SELECT policy FROM request_chapter_scope WHERE request_id=?", (request_id,)).fetchone()
    return json.loads(row[0]) if row else None


def includes(policy, unit):
    if not policy:
        return True
    number = unit.get("number")
    return (unit.get("sourceMangaId") == policy["source"]
            and type(number) in (int, float)
            and any(start <= number <= end for start, end in policy["ranges"]))


def save(db, request_id, item, selection, *, existing):
    binding = item.get("nativeSource") or {}
    if item.get("kind") not in ("manga", "manhwa", "webtoon") or not binding.get("key"):
        raise ValueError("Chapter ranges require a series with a built-in reading source.")
    if selection == "all":
        db.execute("DELETE FROM request_chapter_scope WHERE request_id=?", (request_id,))
        return
    if not isinstance(selection, dict) or set(selection) != {"from", "through"}:
        raise ValueError("Choose the first and last chapter to monitor.")
    start, end = chapter_number(selection["from"]), chapter_number(selection["through"])
    if item.get('nativeMigration') and start <= item['nativeMigration']['after']:
        raise ValueError('Choose a range after the chapter protected during source migration.')
    if start > end:
        raise ValueError("The last chapter must be at or after the first.")
    previous = get(db, request_id)
    if existing and not previous:
        raise ValueError("Your request already monitors the whole series.")
    if previous and previous["source"] != binding["key"]:
        raise ValueError("The source changed. Review this series before adding more chapters.")
    ranges = sorted([*(previous or {}).get("ranges", []), [start, end]])
    merged = []
    for first, last in ranges:
        if merged and first <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], last)
        else:
            merged.append([first, last])
    if len(merged) > 64:
        raise ValueError("Choose up to 64 separate chapter ranges.")
    policy = {"source": binding["key"], "ranges": merged}
    db.execute("INSERT INTO request_chapter_scope VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy",
               (request_id, json.dumps(policy)))
