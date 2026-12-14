#!/usr/bin/env python3
"""Geometry operations on vector layers, via OGR and GEOS.

Buffer, centroid, convex hull, dissolve, simplify and polygonize.

The subtle one is **buffer distance units**. GEOS operates in whatever
coordinate system it is handed. Buffering a layer in EPSG:4326 by ``100``
asks for a hundred *degrees* -- about eleven thousand kilometres -- and GEOS
will happily oblige, producing a polygon that wraps the planet. Because the
call succeeds, nothing warns the user.

``--metric-via-utm`` handles this properly: the layer is reprojected to the
UTM zone covering its own centre, buffered in metres there, and projected
back to the original CRS. For projected CRSs whose unit is not the metre --
US survey feet are endemic in American state-plane data -- ``--unit-scale``
converts instead.
"""

from __future__ import annotations

import argparse
import math
import os
import sys

try:
    from osgeo import gdal, ogr, osr
except ImportError:  # pragma: no cover - environment-dependent
    sys.stderr.write(
        "The GDAL Python bindings are not installed.\n"
        "On Debian or Ubuntu: sudo apt install python3-gdal\n"
    )
    raise SystemExit(2)

gdal.UseExceptions()
ogr.UseExceptions()

OPERATIONS = ("buffer", "centroid", "convex_hull", "dissolve", "simplify", "polygonize")


# ───────────────────────── pure helpers (unit tested) ─────────────────────────

def utm_zone(lon, lat):
    """UTM zone for a position, including the Norway and Svalbard exceptions."""
    lon = ((lon + 180.0) % 360.0 + 360.0) % 360.0 - 180.0
    zone = int(math.floor((lon + 180.0) / 6.0)) + 1
    zone = max(1, min(60, zone))
    if 56.0 <= lat < 64.0 and 3.0 <= lon < 12.0:
        zone = 32
    if 72.0 <= lat < 84.0:
        if lon < 9.0:
            zone = 31
        elif lon < 21.0:
            zone = 33
        elif lon < 33.0:
            zone = 35
        elif lon < 42.0:
            zone = 37
    return zone


def utm_epsg(lon, lat):
    """EPSG code of the WGS 84 UTM zone covering a position."""
    if abs(lat) > 84.0:
        # UTM is undefined at the poles; EASE-Grid 2.0 Global is equal-area
        # and defined everywhere.
        return 6933
    return (32600 if lat >= 0 else 32700) + utm_zone(lon, lat)


def driver_for(path, explicit=None):
    """OGR driver name for an output path."""
    if explicit:
        return explicit
    ext = os.path.splitext(path)[1].lower().lstrip(".")
    return {
        "geojson": "GeoJSON",
        "json": "GeoJSON",
        "shp": "ESRI Shapefile",
        "fgb": "FlatGeobuf",
        "kml": "KML",
        "sqlite": "SQLite",
        "csv": "CSV",
    }.get(ext, "GPKG")


def effective_distance(distance, unit_scale):
    """Apply a CRS unit conversion to a distance given in metres."""
    return distance * unit_scale if unit_scale else distance


# ───────────────────────────── OGR plumbing ─────────────────────────────

def parse_args(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--operation", required=True, choices=OPERATIONS)
    p.add_argument("--input", required=True)
    p.add_argument("--output", required=True)
    p.add_argument("--layer", default=None)
    p.add_argument("--format", default=None, help="override the output driver")
    p.add_argument("--distance", type=float, default=0.0,
                   help="buffer distance or simplify tolerance")
    p.add_argument("--segments", type=int, default=16,
                   help="quadrant segments approximating a buffer's curves")
    p.add_argument("--field", default=None, help="attribute to group a dissolve by")
    p.add_argument("--band", type=int, default=1, help="raster band to polygonize")
    p.add_argument("--metric-via-utm", action="store_true",
                   help="treat --distance as metres on a geographic layer")
    p.add_argument("--unit-scale", type=float, default=None,
                   help="multiply --distance by this to reach the CRS's own units")
    return p.parse_args(argv)


def open_layer(path, name):
    ds = ogr.Open(path, 0)
    if ds is None:
        raise SystemExit(f"Could not open {path}")
    layer = ds.GetLayerByName(name) if name else ds.GetLayer(0)
    if layer is None:
        available = ", ".join(ds.GetLayer(i).GetName() for i in range(ds.GetLayerCount()))
        raise SystemExit(
            f"Layer {name!r} not found in {path}"
            + (f". Available: {available}" if available else "")
        )
    return ds, layer


def create_output(path, driver_name, srs, geom_type, field_defns):
    driver = ogr.GetDriverByName(driver_name)
    if driver is None:
        raise SystemExit(f"The OGR driver {driver_name} is not available in this GDAL build")
    if os.path.exists(path):
        try:
            driver.DeleteDataSource(path)
        except Exception:
            os.remove(path)
    ds = driver.CreateDataSource(path)
    if ds is None:
        raise SystemExit(f"Could not create {path}")
    name = os.path.splitext(os.path.basename(path))[0] or "layer"
    layer = ds.CreateLayer(name, srs, geom_type)
    if layer is None:
        raise SystemExit(f"Could not create a layer in {path}")
    for defn in field_defns:
        layer.CreateField(defn)
    return ds, layer


def transform_pair(source_srs):
    """Build transforms to and from the UTM zone covering the layer."""
    wgs84 = osr.SpatialReference()
    wgs84.ImportFromEPSG(4326)
    try:
        wgs84.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
        source_srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
    except AttributeError:
        pass  # GDAL 2 has no axis mapping strategy and is already lon/lat.
    return wgs84


def layer_center_lon_lat(layer, source_srs):
    """Centre of the layer's extent in longitude/latitude."""
    min_x, max_x, min_y, max_y = layer.GetExtent()
    cx, cy = (min_x + max_x) / 2.0, (min_y + max_y) / 2.0
    wgs84 = transform_pair(source_srs)
    if source_srs is not None and not source_srs.IsSame(wgs84):
        try:
            to_wgs = osr.CoordinateTransformation(source_srs, wgs84)
            lon, lat, *_ = to_wgs.TransformPoint(cx, cy)
            return lon, lat
        except Exception:
            pass
    return cx, cy


def apply_operation(geom, args, distance):
    """Run the requested operation on one geometry."""
    op = args.operation
    if op == "buffer":
        return geom.Buffer(distance, max(2, args.segments))
    if op == "centroid":
        # PointOnSurface is guaranteed to lie inside the feature; a true
        # centroid of a crescent or a ring falls outside it, which is wrong
        # for labelling and for any "which polygon is this in" join.
        try:
            return geom.PointOnSurface()
        except Exception:
            return geom.Centroid()
    if op == "convex_hull":
        return geom.ConvexHull()
    if op == "simplify":
        # Topology-preserving: plain Simplify can pull adjacent polygons
        # apart and leave slivers along what was a shared border.
        return geom.SimplifyPreserveTopology(distance)
    raise SystemExit(f"{op} is not a per-feature operation")


def run_per_feature(args):
    ds_in, layer = open_layer(args.input, args.layer)
    source_srs = layer.GetSpatialRef()
    distance = effective_distance(args.distance, args.unit_scale)

    to_metric = from_metric = None
    if args.metric_via_utm and source_srs is not None:
        lon, lat = layer_center_lon_lat(layer, source_srs)
        epsg = utm_epsg(lon, lat)
        metric = osr.SpatialReference()
        metric.ImportFromEPSG(epsg)
        try:
            metric.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            source_srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
        except AttributeError:
            pass
        to_metric = osr.CoordinateTransformation(source_srs, metric)
        from_metric = osr.CoordinateTransformation(metric, source_srs)
        sys.stdout.write(f"Measuring in EPSG:{epsg} ({lon:.3f}, {lat:.3f})\n")

    defn = layer.GetLayerDefn()
    fields = [defn.GetFieldDefn(i) for i in range(defn.GetFieldCount())]
    geom_type = {
        "buffer": ogr.wkbMultiPolygon,
        "centroid": ogr.wkbPoint,
        "convex_hull": ogr.wkbPolygon,
        "simplify": defn.GetGeomType(),
    }[args.operation]

    ds_out, out_layer = create_output(
        args.output, driver_for(args.output, args.format), source_srs, geom_type, fields
    )
    out_defn = out_layer.GetLayerDefn()

    written = skipped = repaired = 0
    for feature in layer:
        geom = feature.GetGeometryRef()
        if geom is None or geom.IsEmpty():
            skipped += 1
            continue
        geom = geom.Clone()

        # Self-intersecting input makes GEOS throw; a zero-width buffer is
        # the conventional repair and is cheaper than MakeValid on old GDAL.
        if not geom.IsValid():
            try:
                fixed = geom.MakeValid() if hasattr(geom, "MakeValid") else geom.Buffer(0)
                if fixed is not None and not fixed.IsEmpty():
                    geom, repaired = fixed, repaired + 1
            except Exception:
                pass

        try:
            if to_metric is not None:
                geom.Transform(to_metric)
            result = apply_operation(geom, args, distance)
            if result is None or result.IsEmpty():
                skipped += 1
                continue
            if from_metric is not None:
                result.Transform(from_metric)
        except Exception as exc:
            sys.stdout.write(f"WARNING: feature {feature.GetFID()} skipped: {exc}\n")
            skipped += 1
            continue

        out_feature = ogr.Feature(out_defn)
        for i in range(out_defn.GetFieldCount()):
            out_feature.SetField(i, feature.GetField(i))
        out_feature.SetGeometry(result)
        out_layer.CreateFeature(out_feature)
        out_feature = None
        written += 1

    ds_out = None
    ds_in = None

    if repaired:
        sys.stdout.write(f"WARNING: repaired {repaired} invalid geometries before processing\n")
    if skipped:
        sys.stdout.write(f"WARNING: {skipped} features produced no output\n")
    if written == 0:
        raise SystemExit("No features were written; check the distance and the input geometry")
    sys.stdout.write(f"{written} features written to {args.output}\n")


def run_dissolve(args):
    ds_in, layer = open_layer(args.input, args.layer)
    source_srs = layer.GetSpatialRef()
    defn = layer.GetLayerDefn()

    key_index = -1
    out_fields = []
    if args.field:
        key_index = defn.GetFieldIndex(args.field)
        if key_index < 0:
            available = ", ".join(
                defn.GetFieldDefn(i).GetName() for i in range(defn.GetFieldCount())
            )
            raise SystemExit(f"No field named {args.field!r}. Available: {available}")
        out_fields.append(defn.GetFieldDefn(key_index))

    groups = {}
    skipped = 0
    for feature in layer:
        geom = feature.GetGeometryRef()
        if geom is None or geom.IsEmpty():
            skipped += 1
            continue
        geom = geom.Clone()
        if not geom.IsValid():
            try:
                geom = geom.MakeValid() if hasattr(geom, "MakeValid") else geom.Buffer(0)
            except Exception:
                skipped += 1
                continue
        key = feature.GetField(key_index) if key_index >= 0 else None
        groups.setdefault(key, []).append(geom)

    ds_out, out_layer = create_output(
        args.output,
        driver_for(args.output, args.format),
        source_srs,
        ogr.wkbUnknown,
        out_fields,
    )
    out_defn = out_layer.GetLayerDefn()

    written = 0
    for key, geoms in groups.items():
        # UnionCascaded only accepts a MultiPolygon, not this generic
        # collection. UnaryUnion also supports lines and points.
        collection = ogr.Geometry(ogr.wkbGeometryCollection)
        for g in geoms:
            collection.AddGeometry(g)
        try:
            if hasattr(collection, "UnaryUnion"):
                merged = collection.UnaryUnion()
            else:
                # Older GDAL: combine a balanced tree instead of repeatedly
                # growing one union against every remaining feature.
                pending = geoms
                while len(pending) > 1:
                    pending = [
                        pending[i].Union(pending[i + 1])
                        if i + 1 < len(pending) else pending[i]
                        for i in range(0, len(pending), 2)
                    ]
                merged = pending[0]
        except Exception as exc:
            sys.stdout.write(f"WARNING: group {key!r} could not be merged: {exc}\n")
            continue
        if merged is None or merged.IsEmpty():
            continue
        out_feature = ogr.Feature(out_defn)
        if key_index >= 0:
            if key is None:
                out_feature.SetFieldNull(0)
            else:
                out_feature.SetField(0, key)
        out_feature.SetGeometry(merged)
        out_layer.CreateFeature(out_feature)
        out_feature = None
        written += 1

    ds_out = None
    ds_in = None
    if skipped:
        sys.stdout.write(f"WARNING: {skipped} features had no usable geometry\n")
    if written == 0:
        raise SystemExit("Dissolve produced no features")
    sys.stdout.write(f"{written} dissolved features written to {args.output}\n")


def run_polygonize(args):
    src = gdal.Open(args.input, gdal.GA_ReadOnly)
    if src is None:
        raise SystemExit(f"Could not open {args.input}")
    count = src.RasterCount
    if args.band < 1 or args.band > count:
        raise SystemExit(f"Band {args.band} is out of range; the raster has {count}")
    band = src.GetRasterBand(args.band)

    srs = osr.SpatialReference()
    wkt = src.GetProjection()
    if wkt:
        srs.ImportFromWkt(wkt)
    else:
        srs = None

    field = ogr.FieldDefn("value", ogr.OFTReal)
    ds_out, layer = create_output(
        args.output, driver_for(args.output, args.format), srs, ogr.wkbPolygon, [field]
    )
    # Mask with the band's own no-data so fill does not become a giant polygon.
    mask = band.GetMaskBand() if band.GetNoDataValue() is not None else None
    gdal.Polygonize(band, mask, layer, 0, [])
    written = layer.GetFeatureCount()
    ds_out = None
    src = None
    sys.stdout.write(f"{written} polygons written to {args.output}\n")


def main(argv=None):
    args = parse_args(argv)
    if args.operation == "dissolve":
        run_dissolve(args)
    elif args.operation == "polygonize":
        run_polygonize(args)
    else:
        run_per_feature(args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
