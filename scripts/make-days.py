#!/usr/bin/env python3
"""Writes data/holidays.txt and data/borders.txt.

Needs the package `holidays` (MIT) and Natural Earth's file of countries
(public domain): ne_50m_admin_0_countries.geojson. Run it once a year, for the
Islamic holidays that governments have announced since:

    scripts/make-days.py ne_50m_admin_0_countries.geojson
"""
import json
import re
import sys
from datetime import date, timedelta

import holidays
from holidays.calendars.buddhist import _BuddhistLunisolar
from holidays.calendars.hebrew import _HebrewLunisolar
from holidays.calendars.hindu import _HinduLunisolar
from dateutil.easter import EASTER_ORTHODOX, easter

YEARS = range(2020, 2041)

# Words in the name of a holiday that say which religion it belongs to.
RELIGIONS = [
    ("islam", r"\b(eid|id-ul|ashura|tasu|prophet|muhammad|mawlid|maulid|milad|ramadan|ramadhan|isra\b|miraj|mi'raj|arafa\w*|"
              r"islamic new year|hijri|muharram|hari raya (puasa|haji|aidil\w*)|laylat|nuzul|kurban|bairam|bayram|"
              r"qurbani|quran|qu'ran|qur'an|imam|shab\b)"),
    ("christian", r"\b(christmas|easter|good friday|holy (thursday|saturday|friday|week)|maundy|ash wednesday|epiphany|"
                  r"palm sunday|pentecost|whit\b|ascension|corpus christi|assumption|all saints|all souls|"
                  r"immaculate conception|saint|st\.|nativity|christ\b|candlemas|dormition|our lady)"),
    ("hindu", r"\b(diwali|deepavali|deepawali|holi\b|dussehra|dashain|tihar|shivaratri|shivratri|janmashtami|"
              r"ganesh\w*|thaipusam|ram navami|raksha|navami|pongal|onam|krishna)"),
    ("jewish", r"(rosh hashanah|yom kippur|passover|pesach|sukkot|shavuot|simchat|purim|hanukkah)"),
    ("buddhist", r"(vesak|buddha|bodhi|makha|visakha|asa(l|rn)ha|lent day|poya)"),
    ("sikh", r"(guru |vaisakhi)"),
]


def religion(name):
    return next((r for r, words in RELIGIONS if re.search(words, name.lower())), "")


def dates_text(days):
    """Dates that come every year are written once."""
    by_day = {}
    for d in sorted({d for d in days if d.year in YEARS}):
        by_day.setdefault((d.month, d.day), []).append(d.year)
    out = []
    for (month, day), years in sorted(by_day.items()):
        if len(years) == len(YEARS):
            out.append(f"{month:02}{day:02}")
        elif len(years) > 3 and years == list(range(years[0], years[-1] + 1)):
            out.append(f"{month:02}{day:02}:{years[0]}-{years[-1]}")
        else:
            out += [f"{y}{month:02}{day:02}" for y in years]
    return ",".join(out)


def write_days(lines, entries):
    """entries: (name, religion, sure, first day, length)"""
    groups = {}
    for name, faith, sure, first, length in entries:
        groups.setdefault((name, faith, sure, length), []).append(first)
    for (name, faith, sure, length), days in sorted(groups.items()):
        lines.append(f"{name}|{faith}|{'' if sure else '?'}|{length}|{dates_text(sorted(days))}")


def country(code):
    kind = getattr(holidays, code)
    languages = kind.supported_languages or ()
    usual = kind.default_language or ""
    language = usual if usual.startswith("en") else next(
        (x for x in ("en_GB", "en_US") if x in languages), next((x for x in languages if x.startswith("en")), None))
    found = holidays.country_holidays(code, years=YEARS, language=language, observed=False)
    seen = {}
    for day, names in found.items():
        for name in names.split("; "):
            sure = not name.endswith("(estimated)")
            name = re.sub(r"\s*\((estimated|observed)[^)]*\)", "", name).replace("|", "/").strip()
            name = re.sub(r"(?<=\w) Holiday$", "", name) if len(name) > 16 else name
            seen.setdefault((name, sure), set()).add(day)
    entries = []
    for (name, sure), days in seen.items():
        days = sorted(days)
        first = days[0]
        for day, after in zip(days, days[1:] + [None]):
            if after != day + timedelta(1):
                entries.append((name, religion(name), sure, first, (day - first).days + 1))
                first = after
    return entries


def christian(kind):
    for y in YEARS:
        e = easter(y, kind) if kind else easter(y)
        for name, days in [("Ash Wednesday", -46), ("Palm Sunday", -7), ("Good Friday", -2), ("Easter", 0),
                           ("Ascension", 39), ("Pentecost", 49)]:
            if not (kind and name == "Ash Wednesday"):
                yield (name, "christian", True, e + timedelta(days), 1)
        if not kind:
            yield ("Epiphany", "christian", True, date(y, 1, 6), 1)
            yield ("All Saints’ Day", "christian", True, date(y, 11, 1), 1)
            yield ("Christmas", "christian", True, date(y, 12, 25), 1)


def table(faith, calendar, days):
    for y in YEARS:
        for name, method, length in days:
            for day in sorted(plain(getattr(calendar, method)(y))):
                yield (name, faith, True, day, length)


def plain(got):
    """The dates in an answer, which can be one, many, or with how sure they are."""
    if isinstance(got, date):
        return {got}
    return set().union(*map(plain, got)) if hasattr(got, "__iter__") else set()


def main():
    lines = ["# Made by scripts/make-days.py. name | religion | ? if the moon decides | days | dates",
             f"# from holidays {holidays.__version__}, https://github.com/vacanza/holidays, MIT",
             f"years {YEARS[0]} {YEARS[-1]}"]
    for code in sorted(c for c in holidays.list_supported_countries(include_aliases=False)):
        entries = country(code)
        if entries:
            lines.append(f"@{code}")
            write_days(lines, entries)
    faiths = {
        "christian": christian(None),
        "orthodox": christian(EASTER_ORTHODOX),
        "jewish": table("jewish", _HebrewLunisolar(), [
            ("Purim", "purim_date", 1), ("Passover", "passover_date", 8), ("Shavuot", "shavuot_date", 2),
            ("Rosh Hashanah", "rosh_hashanah_date", 2), ("Yom Kippur", "yom_kippur_date", 1),
            ("Sukkot", "sukkot_date", 7), ("Hanukkah", "hanukkah_date", 8)]),
        "hindu": table("hindu", _HinduLunisolar(), [
            ("Makar Sankranti", "makar_sankranti_date", 1), ("Maha Shivaratri", "maha_shivaratri_date", 1),
            ("Holi", "holi_date", 1), ("Ram Navami", "ram_navami_date", 1),
            ("Raksha Bandhan", "raksha_bandhan_date", 1), ("Janmashtami", "janmashtami_date", 1),
            ("Ganesh Chaturthi", "ganesh_chaturthi_date", 1), ("Dussehra", "dussehra_date", 1),
            ("Diwali", "diwali_india_date", 1)]),
        "sikh": table("sikh", _HinduLunisolar(), [
            ("Guru Gobind Singh Jayanti", "guru_gobind_singh_jayanti_date", 1), ("Vaisakhi", "vaisakhi_date", 1),
            ("Guru Nanak Jayanti", "guru_nanak_jayanti_date", 1)]),
        "buddhist": table("buddhist", _BuddhistLunisolar(), [("Vesak", "vesak_date", 1)]),
    }
    for faith, entries in faiths.items():
        lines.append(f"@{faith}")
        write_days(lines, entries)
    open("data/holidays.txt", "w", encoding="utf-8").write("\n".join(lines) + "\n")
    borders(sys.argv[1])


def simpler(points, most):
    """Douglas and Peucker: leaves out points that are nearly on the line."""
    keep, stack = {0, len(points) - 1}, [(0, len(points) - 1)]
    while stack:
        a, b = stack.pop()
        (ax, ay), (bx, by) = points[a], points[b]
        dx, dy = bx - ax, by - ay
        long = (dx * dx + dy * dy) ** 0.5
        far, at = 0, None
        for i in range(a + 1, b):
            px, py = points[i]
            off = abs(dx * (py - ay) - dy * (px - ax)) / long if long else ((px - ax) ** 2 + (py - ay) ** 2) ** 0.5
            if off > far:
                far, at = off, i
        if far > most:
            keep.add(at)
            stack += [(a, at), (at, b)]
    return [points[i] for i in sorted(keep)]


def borders(path):
    lines = ["# Made by scripts/make-days.py from Natural Earth 1:50m, public domain, https://www.naturalearthdata.com",
             "# country | name, then one ring to a line: longitude latitude, in hundredths of a degree, each from the last"]
    for feature in sorted(json.load(open(path))["features"], key=lambda f: f["properties"]["ISO_A2_EH"]):
        p = feature["properties"]
        code = "XK" if p["ADM0_A3"] == "KOS" else p["ISO_A2_EH"]
        if not re.fullmatch("[A-Z]{2}", code):
            continue
        lines.append(f"@{code}|{p['NAME_EN']}")
        shape = feature["geometry"]
        for polygon in shape["coordinates"] if shape["type"] == "MultiPolygon" else [shape["coordinates"]]:
            for ring in polygon:
                points = [(round(x * 100), round(y * 100)) for x, y in simpler(ring, 0.02)]
                if len(points) < 4:
                    points = [(round(x * 100), round(y * 100)) for x, y in ring]
                last, out = (0, 0), []
                for x, y in points:
                    out.append(f"{x - last[0]} {y - last[1]}")
                    last = (x, y)
                lines.append(",".join(out))
    open("data/borders.txt", "w", encoding="utf-8").write("\n".join(lines) + "\n")


main()
