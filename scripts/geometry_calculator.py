#!/usr/bin/env python3
"""Add geometry measurements while preserving source geometry and attributes."""
import argparse
import os
import sys


def main():
    from osgeo import ogr, osr
    from vector_ops import open_layer, create_output, layer_center_lon_lat, utm_epsg
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--layer')
    parser.add_argument('--measure', choices=['area', 'length', 'perimeter', 'x', 'y'], required=True)
    parser.add_argument('--field', required=True)
    parser.add_argument('--metric', action='store_true')
    args = parser.parse_args()
    if os.path.realpath(args.input) == os.path.realpath(args.output):
        raise ValueError('Output must differ from input')
    source, layer = open_layer(args.input, args.layer)
    definition = layer.GetLayerDefn()
    if not args.field.strip() or definition.GetFieldIndex(args.field) >= 0 or args.field.lower() in ('fid', 'geom'):
        raise ValueError('Choose a new, nonempty attribute field name (other than fid or geom)')
    srs = layer.GetSpatialRef()
    conversion, scale = None, 1.0
    if args.metric and args.measure not in ('x', 'y'):
        if srs is None:
            raise ValueError('Assign the source CRS before calculating metric measurements')
        if srs.IsGeographic():
            lon, lat = layer_center_lon_lat(layer, srs)
            target = osr.SpatialReference()
            target.ImportFromEPSG(utm_epsg(lon, lat))
            srs.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            target.SetAxisMappingStrategy(osr.OAMS_TRADITIONAL_GIS_ORDER)
            conversion = osr.CoordinateTransformation(srs, target)
        else:
            scale = srs.GetLinearUnits()
    fields = [definition.GetFieldDefn(i) for i in range(definition.GetFieldCount())]
    output, result = create_output(args.output, 'GPKG', srs, layer.GetGeomType(), fields)
    result.CreateField(ogr.FieldDefn(args.field, ogr.OFTReal))
    count = 0
    for feature in layer:
        out = ogr.Feature(result.GetLayerDefn())
        out.SetFrom(feature)
        geometry = feature.GetGeometryRef()
        if geometry is not None and not geometry.IsEmpty():
            measured = geometry.Clone()
            if conversion:
                measured.Transform(conversion)
            if args.measure in ('x', 'y'):
                centroid = measured.Centroid()
                value = centroid.GetX() if args.measure == 'x' else centroid.GetY()
            elif args.measure == 'area':
                value = measured.GetArea() * scale * scale
            else:
                kind = ogr.GT_Flatten(measured.GetGeometryType())
                line = measured.Boundary() if kind in (ogr.wkbPolygon, ogr.wkbMultiPolygon) else measured
                value = line.Length() * scale
            out.SetField(args.field, value)
        else:
            out.SetFieldNull(args.field)
        result.CreateFeature(out)
        count += 1
    output = None
    print(f'Calculated {args.measure} into {args.field} for {count} features')


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        sys.exit(str(error))
