#!/usr/bin/env python3
"""Build the offline Android place index from Natural Earth 1:10m cultural data.

Pass the admin_1_states_provinces and populated_places_simple ZIP files in that order.
Requires numpy, pyshp and shapely. Natural Earth data is public domain.
"""

import argparse
import gzip
from pathlib import Path

import numpy as np
import shapefile
import shapely
from shapely.geometry import shape

GRID_SIZE = 1024  # A four-character geohash uses ten bits per axis.
OUTPUT = Path(__file__).resolve().parents[1] / "app/src/main/assets/location"


def write_index(filename, data):
    # AAPT unpacks assets ending in .gz, so these gzip streams use .pack.
    (OUTPUT / filename).write_bytes(gzip.compress(data, mtime=0))


def build_regions(source):
    names = [("", "")]
    indexes = {names[0]: 0}
    geometries, identifiers = [], []
    with shapefile.Reader(str(source)) as reader:
        for entry in reader.iterShapeRecords():
            record = entry.record.as_dict()
            pair = (record["name_en"] or record["name"], record["admin"])
            pair = tuple("" if name in (None, "-99") else name for name in pair)
            if pair not in indexes:
                indexes[pair] = len(names)
                names.append(pair)
            geometries.append(shapely.make_valid(shape(entry.shape.__geo_interface__)))
            identifiers.append(indexes[pair])

    tree = shapely.STRtree(geometries)
    identifiers = np.asarray(identifiers, dtype=np.uint16)
    grid = np.zeros((GRID_SIZE, GRID_SIZE), dtype=">u2")
    longitudes = (np.arange(GRID_SIZE) + 0.5) * (360 / GRID_SIZE) - 180
    latitudes = (np.arange(GRID_SIZE) + 0.5) * (180 / GRID_SIZE) - 90
    for start in range(0, GRID_SIZE, 32):
        tile = grid[start : start + 32].reshape(-1)
        x, y = np.meshgrid(longitudes, latitudes[start : start + 32])
        cells, regions = tree.query(shapely.points(x.ravel(), y.ravel()), predicate="within")
        # Resolve overlaps consistently by source record order.
        order = np.argsort(regions)[::-1]
        tile[cells[order]] = identifiers[regions[order]]

    write_index("regions.u16.pack", grid.tobytes())
    write_index("regions.tsv.pack", "\n".join(f"{province}\t{country}" for province, country in names).encode("utf-8"))


def build_cities(source):
    with shapefile.Reader(str(source)) as reader:
        rows = [
            f"{record['latitude']:.4f}\t{record['longitude']:.4f}\t{record['name']}"
            for entry in reader.iterRecords()
            if (record := entry.as_dict())["name"]
        ]
    write_index("cities.tsv.pack", "\n".join(rows).encode("utf-8"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("regions", type=Path)
    parser.add_argument("cities", type=Path)
    args = parser.parse_args()
    OUTPUT.mkdir(parents=True, exist_ok=True)
    build_regions(args.regions)
    build_cities(args.cities)
