#!/usr/bin/env python3
"""Generate the pyinvoice task's synthetic `seed/data/transactions.csv`.

Every row is invented: the ten customer labels are numbered fictional placeholders,
and each date, customer and amount is drawn from a fixed-seed SplitMix64
stream. No row comes from a real ledger, export or person.

SplitMix64 is spelled out below, not taken from Python's `random`, whose
algorithms may change between Python versions; this file therefore produces
the same bytes on any Python 3. The file lives beside task.yaml, outside the
seed, so the agent under test never sees it.

Usage, from anywhere:
  python3 generate.py          rewrite the CSV
  python3 generate.py --check  exit 1 if the committed CSV differs

`validate_corpus.py` (CI) imports `OUTPUT` and `render()` and fails the build
when the committed CSV is not exactly this file's output.
"""

from __future__ import annotations

import csv
import datetime
import io
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUTPUT = Path("seed/data/transactions.csv")

SEED = 20261205
ROWS = 5000
FIRST_DATE = datetime.date(2026, 1, 1)
DAYS = 271  # 2026-01-01 through 2026-09-28
MIN_CENTS, MAX_CENTS = 500, 95_000  # $5.00 through $950.00
# (name, relative weight); the weights sum to 100.
CUSTOMERS = (
    ("Example Customer 01", 8),
    ("Example Customer 02", 12),
    ("Example Customer 03", 5),
    ("Example Customer 04", 15),
    ("Example Customer 05", 7),
    ("Example Customer 06", 10),
    ("Example Customer 07", 13),
    ("Example Customer 08", 4),
    ("Example Customer 09", 8),
    ("Example Customer 10", 18),
)

MASK64 = (1 << 64) - 1


class SplitMix64:
    """Steele, Lea and Flood's SplitMix64 (2014), 64-bit outputs."""

    def __init__(self, seed: int) -> None:
        self.state = seed & MASK64

    def next(self) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK64
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
        return z ^ (z >> 31)

    def below(self, n: int) -> int:
        """An integer in [0, n); modulo bias is under 1e-14 for n here."""
        return self.next() % n


def pick_customer(rng: SplitMix64) -> str:
    total = sum(weight for _, weight in CUSTOMERS)
    point = rng.below(total)
    for name, weight in CUSTOMERS:
        if point < weight:
            return name
        point -= weight
    raise AssertionError("unreachable: point < total")


def render() -> bytes:
    """The CSV's exact bytes: CRLF rows, as Python's csv module writes."""
    rng = SplitMix64(SEED)
    out = io.StringIO()
    writer = csv.writer(out, lineterminator="\r\n")
    writer.writerow(["id", "date", "customer", "amount"])
    for row_id in range(1, ROWS + 1):
        date = FIRST_DATE + datetime.timedelta(days=rng.below(DAYS))
        customer = pick_customer(rng)
        cents = MIN_CENTS + rng.below(MAX_CENTS - MIN_CENTS + 1)
        writer.writerow([row_id, date.isoformat(), customer, f"{cents // 100}.{cents % 100:02d}"])
    return out.getvalue().encode("utf-8")


def main(argv: list[str]) -> int:
    path = HERE / OUTPUT
    data = render()
    if argv == ["--check"]:
        if path.read_bytes() != data:
            print(f"{OUTPUT} differs from generate.py's output; run python3 generate.py")
            return 1
        print(f"{OUTPUT} matches generate.py")
        return 0
    if argv:
        print(__doc__)
        return 2
    path.write_bytes(data)
    print(f"wrote {OUTPUT} ({ROWS} rows)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
