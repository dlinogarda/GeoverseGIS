#!/usr/bin/env python3
"""Block-wise band calculator with an explicit, restricted expression grammar."""
import argparse
import ast
import operator
import os
import re
import sys
import numpy as np

FUNCTIONS = {name: getattr(np, name) for name in (
    'abs', 'sqrt', 'log', 'log10', 'exp', 'sin', 'cos', 'tan',
    'minimum', 'maximum', 'where', 'clip', 'round', 'isfinite', 'isnan')}
OPERATORS = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul,
             ast.Div: operator.truediv, ast.Pow: operator.pow, ast.Mod: operator.mod,
             ast.BitAnd: np.logical_and, ast.BitOr: np.logical_or,
             ast.Lt: operator.lt, ast.LtE: operator.le, ast.Gt: operator.gt,
             ast.GtE: operator.ge, ast.Eq: operator.eq, ast.NotEq: operator.ne}


def expression(source, band_count):
    tree = ast.parse(source, mode='eval')
    bands = set()
    def visit(node, values):
        if isinstance(node, ast.Expression):
            return visit(node.body, values)
        if isinstance(node, ast.Constant) and type(node.value) in (int, float, bool):
            return node.value
        if isinstance(node, ast.Name):
            if node.id in ('pi', 'e'):
                return getattr(np, node.id)
            if re.fullmatch(r'B[1-9][0-9]*', node.id) and int(node.id[1:]) <= band_count:
                bands.add(int(node.id[1:]))
                return values.get(node.id, np.ones((1, 1)))
            raise ValueError(f'Unknown band or constant: {node.id}')
        if isinstance(node, ast.BinOp) and type(node.op) in OPERATORS:
            return OPERATORS[type(node.op)](visit(node.left, values), visit(node.right, values))
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.UAdd, ast.USub, ast.Invert)):
            value = visit(node.operand, values)
            return -value if isinstance(node.op, ast.USub) else np.logical_not(value) if isinstance(node.op, ast.Invert) else value
        if isinstance(node, ast.Compare):
            left = visit(node.left, values)
            result = True
            for op, right_node in zip(node.ops, node.comparators):
                if type(op) not in OPERATORS:
                    raise ValueError('Unsupported comparison')
                right = visit(right_node, values)
                result = np.logical_and(result, OPERATORS[type(op)](left, right))
                left = right
            return result
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in FUNCTIONS and not node.keywords:
            return FUNCTIONS[node.func.id](*(visit(arg, values) for arg in node.args))
        raise ValueError('Use B1, B2, arithmetic, comparisons and supported numeric functions only')
    with np.errstate(all='ignore'):
        visit(tree, {})
    return bands, lambda values: visit(tree, values)


def main():
    from osgeo import gdal
    gdal.UseExceptions()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--expression', required=True)
    parser.add_argument('--compress', action='store_true')
    args = parser.parse_args()
    if os.path.realpath(args.input) == os.path.realpath(args.output):
        raise ValueError('Output must differ from input')
    source = gdal.Open(args.input)
    bands, calculate = expression(args.expression, source.RasterCount)
    options = ['TILED=YES'] + (['COMPRESS=DEFLATE'] if args.compress else [])
    output = gdal.GetDriverByName('GTiff').Create(args.output, source.RasterXSize, source.RasterYSize, 1, gdal.GDT_Float32, options)
    transform = source.GetGeoTransform(can_return_null=True)
    if transform is not None:
        output.SetGeoTransform(transform)
    output.SetProjection(source.GetProjection())
    target = output.GetRasterBand(1)
    target.SetNoDataValue(-9999)
    for y in range(0, source.RasterYSize, 512):
        for x in range(0, source.RasterXSize, 512):
            w, h = min(512, source.RasterXSize-x), min(512, source.RasterYSize-y)
            values, valid = {}, np.ones((h, w), dtype=bool)
            for number in bands:
                band = source.GetRasterBand(number)
                data = band.ReadAsArray(x, y, w, h).astype(np.float64)
                valid &= np.isfinite(data)
                nodata = band.GetNoDataValue()
                if nodata is not None:
                    valid &= data != nodata
                valid &= band.GetMaskBand().ReadAsArray(x, y, w, h) != 0
                values[f'B{number}'] = data
            with np.errstate(all='ignore'):
                result = np.broadcast_to(np.asarray(calculate(values), dtype=np.float64), (h, w))
                valid &= np.isfinite(result) & (np.abs(result) <= np.finfo(np.float32).max)
                target.WriteArray(np.where(valid, result, -9999).astype(np.float32), x, y)
    output.FlushCache()
    output = None
    print('Calculated raster; invalid values and input NoData preserved as NoData')


if __name__ == '__main__':
    try:
        main()
    except Exception as error:
        sys.exit(str(error))
