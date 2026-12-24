#!/usr/bin/env python3
"""Rewrite the price tiers in profiles/loot_tiers.toml from current poe.ninja trade prices.

Facts under [client] come from the game client and are kept as they are.
"""
import argparse
import datetime
import json
import tomllib
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TIERS_FILE = ROOT / "profiles" / "loot_tiers.toml"
API = "https://poe.ninja/poe2/api/economy"
EXCHANGE_TYPES = (
    "Currency", "Fragments", "Abyss", "LineageSupportGems", "Essences", "SoulCores", "Idols",
    "Runes", "Ritual", "Expedition", "Delirium", "Breach", "Verisium",
)
UNIQUE_TYPES = (
    "UniqueWeapons", "UniqueArmours", "UniqueAccessories", "UniqueJewels", "UniqueFlasks",
    "UniqueCharms", "UniqueTablets",
)
CRAFTED_BASE_PREFIXES = ("Runemastered ", "Runeforged ")
TOP_DIVINE = 0.5
HIGH_EXALTED = 20.0
MID_EXALTED = 1.0


def fetch(path: str, league: str, kind: str) -> dict:
    """Return one poe.ninja economy overview."""
    query = urllib.parse.urlencode({"league": league, "type": kind})
    request = urllib.request.Request(f"{API}/{path}?{query}", headers={"User-Agent": "poe2lab"})
    with urllib.request.urlopen(request, timeout=30) as response:
        return json.load(response)


def exchange_prices(league: str) -> tuple[dict[str, float], float]:
    """Return divine prices by item name, and the number of exalted orbs per divine orb."""
    prices: dict[str, float] = {}
    rate = 0.0
    for kind in EXCHANGE_TYPES:
        page = fetch("exchange/current/overview", league, kind)
        core = page.get("core", {})
        rate = core.get("rates", {}).get("exalted", rate)
        names = {item["id"]: item["name"] for item in page.get("items", []) + core.get("items", [])}
        for line in page.get("lines", []):
            if name := names.get(line["id"]):
                prices[name] = max(prices.get(name, 0.0), line["primaryValue"])
    return prices, rate


def unique_base_prices(league: str) -> dict[str, float]:
    """Return, for each base, the divine price of the best unique an unidentified drop could be."""
    cheapest: dict[tuple[str, str], float] = {}
    for kind in UNIQUE_TYPES:
        for line in fetch("stash/current/item/overview", league, kind).get("lines", []):
            if not line["baseType"].startswith(CRAFTED_BASE_PREFIXES):
                key = (line["baseType"], line["name"])
                cheapest[key] = min(cheapest.get(key, float("inf")), line["primaryValue"])
    best: dict[str, float] = {}
    for (base, _), price in cheapest.items():
        best[base] = max(best.get(base, 0.0), price)
    return best


def tiers(prices: dict[str, float], rate: float) -> dict[str, list[str]]:
    """Split names into top, high, and mid price tiers. Cheaper names are left out."""
    out: dict[str, list[str]] = {"top": [], "high": [], "mid": []}
    for name, divine in sorted(prices.items()):
        exalted = round(divine * rate, 1)
        if divine >= TOP_DIVINE:
            out["top"].append(name)
        elif exalted >= HIGH_EXALTED:
            out["high"].append(name)
        elif exalted >= MID_EXALTED:
            out["mid"].append(name)
    return out


def render(table: str, values: dict) -> str:
    """Render one TOML table with one list entry per line, so price changes diff cleanly."""
    lines = [f"[{table}]"]
    for key, value in values.items():
        if isinstance(value, list) and value and isinstance(value[0], str):
            lines.append(f"{key} = [")
            lines.extend(f"  {json.dumps(name, ensure_ascii=False)}," for name in value)
            lines.append("]")
        else:
            lines.append(f"{key} = {json.dumps(value)}")
    return "\n".join(lines) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--league", default="Conquerors of Wraeclast")
    league = parser.parse_args().league
    client = tomllib.loads(TIERS_FILE.read_text(encoding="utf-8"))["client"]
    currency, rate = exchange_prices(league)
    uniques = unique_base_prices(league)
    if not currency or not uniques or rate <= 0:
        raise SystemExit(f"poe.ninja returned no prices for league {league!r}; tiers left unchanged")
    head = (
        "# Loot filter value tiers. Regenerate the price tables with `make loot-tiers`.\n"
        f"# Tiers: top >= {TOP_DIVINE:g} divine, high >= {HIGH_EXALTED:g} exalted, "
        f"mid >= {MID_EXALTED:g} exalted. Cheaper items are not listed.\n"
        "# [client] holds BaseItemTypes drop levels and map tiers read from the 1.0 game client.\n\n"
        f"league = {json.dumps(league)}\n"
        f"priced_on = \"{datetime.date.today().isoformat()}\"\n"
        f"exalted_per_divine = {rate:g}\n"
    )
    unique_tiers = tiers(uniques, rate)
    del unique_tiers["mid"]
    sections = [
        head,
        render("client", client),
        render("items", tiers(currency, rate)),
        render("unique_bases", unique_tiers),
    ]
    TIERS_FILE.write_text("\n".join(sections), encoding="utf-8")
    print(f"{TIERS_FILE.relative_to(ROOT)}: {len(currency)} items and {len(uniques)} unique bases priced")


if __name__ == "__main__":
    main()
