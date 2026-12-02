"""Import the original MIT-licensed language catalog without a build-time YAML dependency."""
import json
import re
import sys
from pathlib import Path

original = Path(sys.argv[1])
destination = Path(__file__).resolve().parents[1] / "assets" / "locales"
destination.mkdir(parents=True, exist_ok=True)
catalog = {}
current = None
for number, line in enumerate((original / "TaskbarLyrics.App/text.yaml").read_text(encoding="utf-8-sig").splitlines(), 1):
    section = re.fullmatch(r"([A-Za-z][A-Za-z0-9-]*):\s*", line)
    if section:
        current = section[1]
        catalog[current] = {}
    elif line.startswith("  ") and ": " in line:
        key, value = line.strip().split(": ", 1)
        try:
            catalog[current][key] = json.loads(value)
        except ValueError as error:
            raise ValueError(f"Unsupported catalog value at {number}") from error
(destination / "original.json").write_text(json.dumps(catalog, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
(destination / "LICENSE.TaskbarLyrics.txt").write_text((original / "LICENSE").read_text(encoding="utf-8"), encoding="utf-8")
print({language: len(strings) for language, strings in catalog.items()})
