#!/usr/bin/env python3
"""Project the oracle-stamped locale image maps into per-oracle shards.

The whole maps `scryfall-images.<schema>.<lng>.json` are the generator's
intermediate, read from `--maps` and never published: localized-image-fallback.py
stamps every entry with the oracle id its English key printing is looked up
under.  This script projects each map into the published family
`scryfall-images.<schema>.<lng>.shard-<prefix>.json` in `--output`, whose body is
`{oracle_id: {english_printing_id: {id, faces}}}` and whose prefix is the oracle
id's first `width` hex digits.

data-files.json declares the family and its one width for every locale, as
`scryfall-printings-shard-<prefix>.json` declares the printings family.  A
publish replaces no shard unless every locale projects and validates; `--check`
reports whether every published shard already equals its projection and no
shard file outside the declared family remains (a missing declared shard
answers without reading the maps).  A publish removes such undeclared files
after the replacements land, so a width change is a manifest edit alone and the
output directory holds exactly the declared family.

Shard keys are slices of canonical lowercase UUIDs, so no case folding happens
(the CLAUDE.md jq `js_downcase` rule does not apply).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import tempfile
from pathlib import Path
from typing import Any, Iterator

ORACLE_ID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
HEX = "0123456789abcdef"


def hex_prefixes(width: int) -> list[str]:
    prefixes = [""]
    for _ in range(width):
        prefixes = [prefix + digit for prefix in prefixes for digit in HEX]
    return prefixes


def shard_name(schema_version: str, locale: str, prefix: str) -> str:
    return f"scryfall-images.{schema_version}.{locale}.shard-{prefix}.json"


def map_name(schema_version: str, locale: str) -> str:
    return f"scryfall-images.{schema_version}.{locale}.json"


def shard_family(manifest: Any, schema_version: str, locales: tuple[str, ...]) -> int:
    if not isinstance(manifest, list):
        raise ValueError("data-files.json must be a JSON array")
    pattern = re.compile(
        rf"scryfall-images\.{re.escape(schema_version)}\.(?P<locale>[a-z]{{2}})\.shard-(?P<prefix>[0-9a-f]+)\.json"
    )
    family: dict[str, list[str]] = {}
    for name in manifest:
        match = pattern.fullmatch(name) if isinstance(name, str) else None
        if match:
            family.setdefault(match["locale"], []).append(match["prefix"])
    if sorted(family) != sorted(locales):
        raise ValueError(
            f"data-files.json locale image shard locales {sorted(family)} differ from the generated locales {sorted(locales)}"
        )
    widths = {len(prefix) for prefixes in family.values() for prefix in prefixes}
    width = widths.pop() if len(widths) == 1 else 0
    for locale, prefixes in family.items():
        if width == 0 or sorted(prefixes) != hex_prefixes(width):
            raise ValueError(
                "data-files.json must list scryfall-images.<schema>.<locale>.shard-<prefix>.json "
                f"for every lowercase hex prefix of one width, for every locale (locale {locale})"
            )
    return width


def project(image_map: Any, width: int) -> dict[str, dict[str, dict[str, Any]]]:
    if not isinstance(image_map, dict):
        raise ValueError("locale image map is not an object")
    shards: dict[str, dict[str, dict[str, Any]]] = {prefix: {} for prefix in hex_prefixes(width)}
    for key, entry in image_map.items():
        oracle = entry.get("oracle_id") if isinstance(entry, dict) else None
        if not isinstance(oracle, str) or not ORACLE_ID.fullmatch(oracle):
            raise ValueError(f"locale image map key {key} has no lowercase oracle id")
        value = {name: field for name, field in entry.items() if name != "oracle_id"}
        shards[oracle[:width]].setdefault(oracle, {})[key] = value
    return shards


def validate_partition(image_map: dict[str, Any], shards: dict[str, Any], width: int) -> None:
    seen = 0
    for prefix, shard in shards.items():
        if not isinstance(shard, dict):
            raise ValueError(f"shard {prefix}: expected one JSON object")
        for oracle, printings in shard.items():
            if oracle[:width] != prefix:
                raise ValueError(f"shard {prefix}: oracle {oracle} belongs to another shard")
            for key, value in printings.items():
                entry = image_map.get(key)
                if not isinstance(entry, dict) or entry.get("oracle_id") != oracle:
                    raise ValueError(f"shard {prefix}: {key} is not a printing of oracle {oracle}")
                if value != {name: field for name, field in entry.items() if name != "oracle_id"}:
                    raise ValueError(f"shard {prefix}: entry {key} differs from the locale map")
                seen += 1
    if seen != len(image_map):
        raise ValueError(f"shards hold {seen} entries; the locale map holds {len(image_map)}")


def render(shard: dict[str, Any]) -> bytes:
    return (json.dumps(shard, ensure_ascii=False, separators=(",", ":"), sort_keys=True) + "\n").encode("utf-8")


def projections(maps: Path, schema_version: str, locales: tuple[str, ...], width: int) -> Iterator[tuple[str, dict[str, Any], dict[str, dict[str, Any]]]]:
    for locale in locales:
        image_map = json.loads((maps / map_name(schema_version, locale)).read_text(encoding="utf-8"))
        yield locale, image_map, project(image_map, width)


def undeclared_shards(output: Path, schema_version: str, locales: tuple[str, ...], width: int) -> list[Path]:
    """Shard files of the published locales that the declared family does not name.

    The filename match is strict (whole name, hex prefix), so a whole map
    `scryfall-images.<schema>.<lng>.json` left by an earlier generator (the
    generator removes it) and dot-prefixed temporaries never match.
    """
    declared = {shard_name(schema_version, locale, prefix) for locale in locales for prefix in hex_prefixes(width)}
    pattern = re.compile(
        rf"scryfall-images\.{re.escape(schema_version)}\.(?P<locale>[a-z]{{2}})\.shard-[0-9a-f]+\.json"
    )
    stale = []
    for path in sorted(output.iterdir()):
        match = pattern.fullmatch(path.name)
        if match and match["locale"] in locales and path.name not in declared:
            stale.append(path)
    return stale


def check_shards(maps: Path, output: Path, schema_version: str, locales: tuple[str, ...], width: int) -> bool:
    declared = (output / shard_name(schema_version, locale, prefix) for locale in locales for prefix in hex_prefixes(width))
    if not all(path.is_file() for path in declared) or undeclared_shards(output, schema_version, locales, width):
        return False
    current = True
    for locale, _image_map, shards in projections(maps, schema_version, locales, width):
        for prefix, shard in shards.items():
            path = output / shard_name(schema_version, locale, prefix)
            if path.read_bytes() != render(shard):
                current = False
    return current


def write_shards(maps: Path, output: Path, schema_version: str, locales: tuple[str, ...], width: int) -> None:
    candidates: list[tuple[Path, Path]] = []
    try:
        for locale, image_map, shards in projections(maps, schema_version, locales, width):
            sizes = []
            for prefix, shard in shards.items():
                name = shard_name(schema_version, locale, prefix)
                body = render(shard)
                sizes.append(len(body))
                fd, temporary = tempfile.mkstemp(prefix=f".{name}.", suffix=".tmp", dir=output)
                candidates.append((Path(temporary), output / name))
                with os.fdopen(fd, "wb") as destination:
                    destination.write(body)
                if Path(temporary).read_bytes() != body:
                    raise ValueError(f"{name}: candidate bytes differ from the projection")
            validate_partition(image_map, shards, width)
            oracles = sum(len(shard) for shard in shards.values())
            empty = sum(1 for shard in shards.values() if not shard)
            print(f"  {locale}: {len(image_map)} entries, {oracles} oracles, {len(shards)} shards ({empty} empty), largest {max(sizes)} bytes")
        for temporary, path in candidates:
            os.chmod(temporary, 0o644)
            os.replace(temporary, path)
        candidates.clear()
        for stale in undeclared_shards(output, schema_version, locales, width):
            stale.unlink()
    finally:
        for temporary, _path in candidates:
            try:
                temporary.unlink()
            except FileNotFoundError:
                pass


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--maps", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--schema-version", default="v2")
    parser.add_argument("--locales", nargs="+", required=True)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    locales = tuple(args.locales)
    try:
        width = shard_family(json.loads(args.manifest.read_text(encoding="utf-8")), args.schema_version, locales)
        if args.check:
            return 0 if check_shards(args.maps, args.output, args.schema_version, locales, width) else 1
        write_shards(args.maps, args.output, args.schema_version, locales, width)
        return 0
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    raise SystemExit(main())
