#!/usr/bin/env python3
"""Generate src-tauri/assets/summon-bonus-values.json from the game's summon_base_param.tbl.

The Builds tab uses this to show a summon equip-bonus's real magnitude instead of
its raw level: `bonus_id` (protocol EquippedSummon) keys this map, `bonus_level`
(0-indexed) indexes the ten-entry `values` array.

Regeneration on a game update (GBFRDataTools = github.com/Nenkai/GBFRDataTools):
    GBFRDataTools.exe extract -i <game>/data.i -f system/table/summon_base_param.tbl -o <tmp>
    python scripts/gen-summon-bonus-values.py <tmp>/system/table/summon_base_param.tbl

The table is parsed raw (64-byte rows, 8-byte row-count header):
  +0x00  f32 x10  the level values
  +0x28  u32      bonus id
  +0x38  u32      display multiplier
  +0x3C  u32      percent-display flag

Values are display-ready: raw LevelNValue x ValueDisplayMultiplier, with `percent`
carrying the table's percent-display flag.
"""

import json
import struct
import sys
from pathlib import Path

OUT_PATH = Path(__file__).resolve().parent.parent / "src-tauri" / "assets" / "summon-bonus-values.json"


def clean(value: float) -> float | int:
    rounded = round(value, 2)
    return int(rounded) if rounded == int(rounded) else rounded


ROW_SIZE = 64


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(f"usage: {sys.argv[0]} <summon_base_param.tbl>")

    data = Path(sys.argv[1]).read_bytes()
    row_count = struct.unpack_from("<q", data, 0)[0]
    if 8 + row_count * ROW_SIZE != len(data):
        sys.exit(f"summon_base_param.tbl is not {ROW_SIZE}-byte rows — re-derive the layout")

    out: dict[str, dict] = {}
    for index in range(row_count):
        at = 8 + index * ROW_SIZE
        levels = struct.unpack_from("<10f", data, at)
        key, multiplier, percent_flag = (
            struct.unpack_from("<I", data, at + offset)[0] for offset in (0x28, 0x38, 0x3C)
        )
        if percent_flag not in (0, 1) or multiplier not in (1, 10):
            sys.exit(f"row {index}: multiplier {multiplier} / percent {percent_flag} — the columns moved")
        out[format(key, "08x")] = {
            "values": [clean(level * multiplier) for level in levels],
            "percent": bool(percent_flag),
        }

    OUT_PATH.write_text(json.dumps(out, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
    print(f"wrote {len(out)} bonuses to {OUT_PATH}")


if __name__ == "__main__":
    main()
