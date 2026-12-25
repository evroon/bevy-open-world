#!/usr/bin/env python3
"""Stream an adsb.lol daily release into a gzip-compressed CSV of aircraft tracks."""

import argparse
import csv
import datetime as dt
import gzip
import io
import json
import math
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import urllib.request

EARTH_RADIUS_KM = 6371.0088


def distance_km(lat1, lon1, lat2, lon2):
    a = math.sin(math.radians(lat2 - lat1) / 2) ** 2 + (
        math.cos(math.radians(lat1))
        * math.cos(math.radians(lat2))
        * math.sin(math.radians(lon2 - lon1) / 2) ** 2
    )
    return 2 * EARTH_RADIUS_KM * math.asin(math.sqrt(min(1.0, a)))


class Concatenated(io.RawIOBase):
    """Read split tar parts sequentially without downloading them to disk."""

    def __init__(self, sources):
        self.sources = iter(sources)
        self.current = None

    def readable(self):
        return True

    def readinto(self, buffer):
        while True:
            if self.current is None:
                try:
                    self.current = next(self.sources)()
                except StopIteration:
                    return 0
            count = self.current.readinto(buffer)
            if count:
                return count
            self.current.close()
            self.current = None

    def close(self):
        if self.current is not None:
            self.current.close()
        super().close()


def release_sources(day, source):
    tag = f"v{day:%Y.%m.%d}-planes-readsb-{source}-0"
    url = f"https://api.github.com/repos/adsblol/globe_history_{day.year}/releases/tags/{tag}"
    headers = {"Accept": "application/vnd.github+json", "User-Agent": "bevy-open-world"}
    if token := os.environ.get("GH_TOKEN"):
        headers["Authorization"] = f"Bearer {token}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=120) as response:
        release = json.load(response)
    assets = sorted(
        (a for a in release["assets"] if a["name"] == f"{tag}.tar"
         or a["name"].startswith(f"{tag}.tar.")),
        key=lambda a: a["name"],
    )
    names = [a["name"] for a in assets]
    if not names or (len(names) > 1 and names != [
        f"{tag}.tar.{chr(97 + i // 26)}{chr(97 + i % 26)}" for i in range(len(names))
    ]):
        raise ValueError(f"Missing or incomplete tar parts in release {tag}: {names}")
    return [
        lambda url=a["browser_download_url"]: urllib.request.urlopen(
            urllib.request.Request(url, headers={"User-Agent": "bevy-open-world"}), timeout=120
        )
        for a in assets
    ]


def filter_archive(sources, output, start, end, center=None, radius=None, types=(), icaos=()):
    count = 0
    with Concatenated(sources) as raw, io.BufferedReader(raw) as stream:
        with tarfile.open(fileobj=stream, mode="r|") as archive:
            for member in archive:
                if (not member.isfile() or "/traces/" not in f"/{member.name}"
                        or not Path(member.name).name.startswith("trace_full_")
                        or not member.name.endswith((".json", ".json.gz"))):
                    continue
                file = archive.extractfile(member)
                if file is None:
                    raise ValueError(f"Could not read {member.name}")
                with gzip.open(file, "rt", encoding="utf-8") as trace_file:
                    trace = json.load(trace_file)
                icao = trace["icao"].strip().lower()
                aircraft_type = trace.get("t", "").strip().upper()
                if (types and aircraft_type not in types) or (icaos and icao not in icaos):
                    continue
                points = []
                for point in trace["trace"]:
                    if len(point) < 7 or not all(isinstance(point[i], (int, float)) for i in (0, 1, 2)):
                        continue
                    timestamp = trace["timestamp"] + point[0]
                    lat, lon = point[1:3]
                    if start <= timestamp < end and -90 <= lat <= 90 and -180 <= lon <= 180:
                        points.append((timestamp, lat, lon, point[3], point[6]))
                if center and not any(distance_km(*center, p[1], p[2]) <= radius for p in points):
                    continue
                for timestamp, lat, lon, altitude, flags in points:
                    output.writerow((icao, aircraft_type, timestamp, lat, lon, altitude, flags))
                count += bool(points)
    return count


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("day", type=dt.date.fromisoformat, help="UTC date (YYYY-MM-DD)")
    parser.add_argument("--output", required=True, type=Path, help="Output .csv.gz")
    parser.add_argument("--center", type=float, nargs=2, metavar=("LAT", "LON"))
    parser.add_argument("--radius-km", type=float)
    parser.add_argument("--type", action="append", default=[], help="ICAO aircraft type; repeatable")
    parser.add_argument("--icao", action="append", default=[], help="Aircraft hex address; repeatable")
    parser.add_argument("--source", choices=("prod", "staging"), default="prod")
    parser.add_argument("--archive", type=Path, nargs="+", help="Local tar parts in order, instead of downloading")
    args = parser.parse_args()
    if (args.center is None) != (args.radius_km is None):
        parser.error("--center and --radius-km must be supplied together")
    if args.center and (not -90 <= args.center[0] <= 90 or not -180 <= args.center[1] <= 180):
        parser.error("invalid center coordinates")
    if args.radius_km is not None and (not math.isfinite(args.radius_km) or args.radius_km <= 0):
        parser.error("--radius-km must be finite and positive")
    if not args.output.name.endswith(".csv.gz"):
        parser.error("--output must end in .csv.gz")
    start = dt.datetime.combine(args.day, dt.time(), tzinfo=dt.timezone.utc).timestamp()
    sources = ([lambda path=path: path.open("rb") for path in args.archive]
               if args.archive else release_sources(args.day, args.source))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(dir=args.output.parent, delete=False) as file:
            temporary = Path(file.name)
            with gzip.open(file, "wt", encoding="utf-8", newline="") as compressed:
                writer = csv.writer(compressed)
                writer.writerow(("icao", "type", "timestamp", "lat", "lon", "altitude_ft", "flags"))
                count = filter_archive(
                    sources, writer, start, start + 86400, args.center, args.radius_km,
                    {value.upper() for value in args.type}, {value.lower() for value in args.icao},
                )
        if not count:
            raise ValueError("No matching aircraft found")
        temporary.replace(args.output)
        print(f"Wrote {count} aircraft to {args.output}", file=sys.stderr)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
