"""Generate a small, entirely fictional Mapbox vector tile for scene tests."""

import sys
from pathlib import Path


def varint(value):
    result = bytearray()
    while value >= 128:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def integer(field, value):
    return varint(field << 3) + varint(value)


def blob(field, value):
    return varint((field << 3) | 2) + varint(len(value)) + value


def zigzag(value):
    return value * 2 if value >= 0 else -value * 2 - 1


def geometry(points, polygon):
    values = [9, zigzag(points[0][0]), zigzag(points[0][1])]
    values.append(((len(points) - 1) << 3) | 2)
    for (x0, y0), (x1, y1) in zip(points, points[1:]):
        values.extend((zigzag(x1 - x0), zigzag(y1 - y0)))
    if polygon:
        values.append(15)
    return b"".join(varint(value) for value in values)


def layer(name, features):
    keys = sorted({key for tags, _, _ in features for key in tags})
    values = sorted({value for tags, _, _ in features for value in tags.values()})
    result = blob(1, name.encode()) + integer(15, 2) + integer(5, 4096)
    for index, (tags, points, polygon) in enumerate(features, 1):
        tag_indices = []
        for key, value in sorted(tags.items()):
            tag_indices.extend((keys.index(key), values.index(value)))
        feature = integer(1, index)
        feature += blob(2, b"".join(varint(value) for value in tag_indices))
        feature += integer(3, 3 if polygon else 2)
        feature += blob(4, geometry(points, polygon))
        result += blob(2, feature)
    for key in keys:
        result += blob(3, key.encode())
    for value in values:
        result += blob(4, blob(1, value.encode()))
    return blob(3, result)


def main(output):
    road = [
        ({"class": "primary", "oneway": "yes", "maxspeed": "80"},
         [(256, 2048), (3840, 2048)], False),
        ({"class": "minor"}, [(2048, 256), (2048, 3840)], False),
        ({"class": "service", "access": "private"},
         [(3000, 2800), (3700, 3200)], False),
        ({"class": "rail"}, [(256, 512), (3840, 512)], False),
        ({"class": "ferry"}, [(256, 3500), (2000, 3500)], False),
    ]
    buildings = [
        ({"class": "residential", "height": "12"},
         [(900, 900), (1400, 900), (1400, 1400), (900, 1400)], True),
    ]
    airport = [
        ({"class": "aerodrome"},
         [(2700, 2300), (3900, 2300), (3900, 3900), (2700, 3900)], True),
    ]
    data = layer("transportation", road)
    data += layer("building", buildings)
    data += layer("aeroway", airport)
    Path(output).write_bytes(data)


if __name__ == "__main__":
    main(sys.argv[1])
