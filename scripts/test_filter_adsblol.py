import csv
import datetime as dt
import gzip
import io
import json
import tarfile
import unittest

from filter_adsblol import distance_km, filter_archive


class FilterTest(unittest.TestCase):
    def test_radius_selects_whole_day_and_types(self):
        day = dt.datetime(2025, 12, 30, tzinfo=dt.timezone.utc).timestamp()
        tracks = [
            {"icao": "abc123", "t": "A320", "timestamp": day, "trace": [
                [0, 52.3, 4.7, 1000, 100, 0, 0],
                [10, 53.0, 4.7, 2000, 100, 0, 0],
                [86400, 52.3, 4.7, 1000, 100, 0, 0],
            ]},
            {"icao": "def456", "t": "B738", "timestamp": day, "trace": [
                [0, 52.3, 4.7, "ground", 0, 0, 0],
            ]},
            {"icao": "aaa000", "t": "A320", "timestamp": day, "trace": [
                [0, 50.0, 4.7, 1000, 100, 0, 0],
            ]},
        ]
        archive_data = io.BytesIO()
        with tarfile.open(fileobj=archive_data, mode="w") as archive:
            for index, track in enumerate(tracks):
                data = gzip.compress(json.dumps(track).encode())
                info = tarfile.TarInfo(f"traces/00/trace_full_{index}.json")
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))
        data = archive_data.getvalue()
        parts = [data[:1234], data[1234:]]
        output = io.StringIO(newline="")
        count = filter_archive(
            [lambda part=part: io.BytesIO(part) for part in parts], csv.writer(output),
            day, day + 86400, (52.3, 4.7), 10, {"A320"}, set(),
        )
        rows = list(csv.reader(io.StringIO(output.getvalue())))
        self.assertEqual(count, 1)
        self.assertEqual([row[0] for row in rows], ["abc123", "abc123"])
        self.assertEqual([float(row[2]) for row in rows], [float(day), float(day + 10)])

    def test_distance_across_antimeridian(self):
        self.assertLess(distance_km(0, 179.9, 0, -179.9), 23)


if __name__ == "__main__":
    unittest.main()
