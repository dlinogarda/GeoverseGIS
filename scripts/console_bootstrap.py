"""Loaded into the Python console when GeoverseGIS starts it.

Defines geoverse_show(), which turns a table into a layer on the map. The
handoff is a marker line on stdout; the host watches for it, loads the file,
and does not print the marker.

GeoPandas is used when it is installed. When it is not, the same job is done
through osgeo.ogr, which GeoverseGIS already requires — so the helper works
on a bare install rather than only on a scientific stack.
"""

import os as _os
import re as _re
import tempfile as _tempfile

_MARKER = "@@GEOVERSEGIS:"
_DIR = _os.environ.get("GEOVERSEGIS_HANDOFF") or _tempfile.gettempdir()
_COUNTER = {"n": 0}

_X_NAMES = ["lon", "long", "lng", "longitude", "x", "easting", "east",
            "bujur", "garisbujur", "gb", "coordx", "xcoord", "londd",
            "decimallongitude"]
_Y_NAMES = ["lat", "latitude", "y", "northing", "north", "lintang",
            "garislintang", "gl", "coordy", "ycoord", "latdd",
            "decimallatitude"]


def _emit(verb, arg):
    print(f"{_MARKER}{verb} {arg}", flush=True)


def _normalise(s):
    return _re.sub(r"[^A-Za-z0-9]", "", str(s)).lower()


def _guess(columns, candidates):
    normalised = [_normalise(c) for c in columns]
    for i, n in enumerate(normalised):
        if n in candidates:
            return columns[i]
    for cand in (c for c in candidates if len(c) >= 3):
        for i, n in enumerate(normalised):
            if cand in n:
                return columns[i]
    return None


def _next_path(name):
    _COUNTER["n"] += 1
    safe = _re.sub(r"[^A-Za-z0-9._-]", "_", str(name))
    return _os.path.join(_DIR, f"{safe}_{_COUNTER['n']:02d}.gpkg")


def _to_float(value):
    """Parse a number, tolerating the decimal comma."""
    if isinstance(value, (int, float)):
        return float(value)
    try:
        return float(str(value).strip().replace(",", "."))
    except (TypeError, ValueError):
        return None


def geoverse_zoom(xmin, ymin, xmax, ymax):
    """Zoom the map to an extent in the project CRS."""
    _emit("ZOOM", f"{xmin} {ymin} {xmax} {ymax}")


def geoverse_show(data, x=None, y=None, crs=4326, name="py_layer"):
    """Send a table to the GeoverseGIS map.

    `data` may be a GeoDataFrame, a pandas DataFrame, or a list of dicts.
    Coordinate columns are guessed when not given.
    """
    # A GeoDataFrame already knows its geometry; write it straight out.
    if hasattr(data, "to_file") and hasattr(data, "geometry"):
        path = _next_path(name)
        data.to_file(path, layer=name, driver="GPKG")
        _emit("LAYER", path)
        return path

    if hasattr(data, "to_dict") and hasattr(data, "columns"):
        columns = [str(c) for c in data.columns]
        rows = data.to_dict("records")
    elif isinstance(data, (list, tuple)) and data and isinstance(data[0], dict):
        rows = list(data)
        columns = list(rows[0].keys())
    else:
        raise TypeError(
            "geoverse_show() takes a GeoDataFrame, a DataFrame, or a list of dicts"
        )
    if not rows:
        raise ValueError("geoverse_show(): the table has no rows")

    if x is None:
        x = _guess(columns, _X_NAMES)
    if y is None:
        y = _guess(columns, _Y_NAMES)
    if x is None or y is None:
        raise ValueError(
            "geoverse_show(): could not find coordinate columns in: "
            + ", ".join(columns)
            + '\n  pass them, e.g. geoverse_show(df, x="lon", y="lat")'
        )

    from osgeo import gdal, ogr, osr

    gdal.UseExceptions()
    path = _next_path(name)
    driver = ogr.GetDriverByName("GPKG")
    if _os.path.exists(path):
        driver.DeleteDataSource(path)
    ds = driver.CreateDataSource(path)
    srs = osr.SpatialReference()
    srs.ImportFromEPSG(int(crs))
    try:
        srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    except AttributeError:
        pass
    layer = ds.CreateLayer(str(name), srs, ogr.wkbPoint)

    # Every attribute is written as text. Guessing per-column types from a
    # sample is how mixed columns end up silently truncated; the GIS can
    # always cast later, but it cannot recover a value it never received.
    attributes = [c for c in columns if c not in (x, y)]
    for column in attributes:
        layer.CreateField(ogr.FieldDefn(str(column)[:63], ogr.OFTString))
    definition = layer.GetLayerDefn()

    written = skipped = 0
    for row in rows:
        lon, lat = _to_float(row.get(x)), _to_float(row.get(y))
        if lon is None or lat is None:
            skipped += 1
            continue
        feature = ogr.Feature(definition)
        for i, column in enumerate(attributes):
            value = row.get(column)
            feature.SetField(i, "" if value is None else str(value))
        point = ogr.Geometry(ogr.wkbPoint)
        point.AddPoint_2D(lon, lat)
        feature.SetGeometry(point)
        layer.CreateFeature(feature)
        feature = None
        written += 1

    ds = None
    if skipped:
        _emit("MESSAGE", f"{skipped} of {len(rows)} rows had unusable coordinates")
    if not written:
        raise ValueError("geoverse_show(): no rows had usable coordinates")
    _emit("LAYER", path)
    return path


def geoverse_read_csv(path, **kwargs):
    """Read a CSV with the right delimiter and show it in one step."""
    import csv

    with open(path, newline="", encoding="utf-8-sig") as handle:
        sample = handle.readline()
        handle.seek(0)
        delimiter = max([";", "\t", ",", "|"], key=sample.count)
        if sample.count(delimiter) == 0:
            delimiter = ","
        rows = list(csv.DictReader(handle, delimiter=delimiter))
    kwargs.setdefault("name", _os.path.splitext(_os.path.basename(path))[0])
    geoverse_show(rows, **kwargs)
    return rows


def geoverse_load(name):
    """Open a project layer by its name using GDAL (raster) or OGR (vector)."""
    from osgeo import gdal
    gdal.UseExceptions()
    path = layer_paths[name]
    if layer_kinds[name] == "raster":
        return gdal.Open(path)
    dataset = gdal.OpenEx(path, gdal.OF_VECTOR)
    return dataset
