"""Calculator value and source-preservation tests with real GDAL subprocesses."""
import pathlib
import subprocess
import tempfile
import unittest
import sys

SCRIPTS = pathlib.Path(__file__).resolve().parent


class CalculatorTests(unittest.TestCase):
    def run_python(self, code, *args):
        result = subprocess.run([sys.executable, '-c', code, *map(str, args)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_expression_grammar_and_values(self):
        self.run_python('''
import sys
sys.path.insert(0, sys.argv[1])
import numpy as np
from raster_calculator import expression
bands, f = expression('where(B1 > 2, sqrt(B1), B2 * 2)', 2)
assert bands == {1, 2}
np.testing.assert_allclose(f({'B1':np.array([1.,4.]),'B2':np.array([3.,8.])}),[6,2])
for source in ["__import__('os')", 'B1.shape', 'B1[0]', 'B3', '[x for x in B1]']:
    try: expression(source, 2)
    except ValueError: pass
    else: raise AssertionError(source)
''', SCRIPTS)

    def test_real_raster_nodata_and_geometry_values(self):
        with tempfile.TemporaryDirectory() as directory:
            self.run_python('''
import sys, pathlib, subprocess
from osgeo import gdal, ogr, osr
import numpy as np
root, scripts = map(pathlib.Path, sys.argv[1:])
raster = root/'input.tif'
ds = gdal.GetDriverByName('GTiff').Create(str(raster),3,1,2,gdal.GDT_Float32)
ds.SetGeoTransform((10,2,0,20,0,-2))
srs=osr.SpatialReference(); srs.ImportFromEPSG(3857); ds.SetProjection(srs.ExportToWkt())
for n, values in [(1, [2,-9999,0]), (2,[6,4,0])]:
    band=ds.GetRasterBand(n); band.SetNoDataValue(-9999); band.WriteArray(np.array([values]))
ds=None
output=root/'calculated.tif'
subprocess.run([sys.executable,str(scripts/'raster_calculator.py'),'--input',str(raster),'--output',str(output),'--expression','(B2-B1)/(B2+B1)'],check=True)
ds=gdal.Open(str(output)); np.testing.assert_allclose(ds.ReadAsArray(),[[.5,-9999,-9999]])
assert ds.GetGeoTransform()==(10,2,0,20,0,-2)
assert ds.GetRasterBand(1).GetNoDataValue()==-9999
ds=None
vector=root/'input.gpkg'
ds=ogr.GetDriverByName('GPKG').CreateDataSource(str(vector)); layer=ds.CreateLayer('features',srs,ogr.wkbPolygon)
layer.CreateField(ogr.FieldDefn('name',ogr.OFTString))
f=ogr.Feature(layer.GetLayerDefn());f.SetField('name','square');f.SetGeometry(ogr.CreateGeometryFromWkt('POLYGON ((0 0,10 0,10 10,0 10,0 0))'));layer.CreateFeature(f);f=None;layer=None;ds=None
for measure, expected in [('area',100),('perimeter',40),('length',40),('x',5),('y',5)]:
    output=root/(measure+'.gpkg')
    subprocess.run([sys.executable,str(scripts/'geometry_calculator.py'),'--input',str(vector),'--output',str(output),'--measure',measure,'--field','value','--metric'],check=True)
    ds=ogr.Open(str(output)); f=ds.GetLayer(0).GetNextFeature()
    assert abs(f.GetField('value')-expected)<1e-8,(measure,f.GetField('value'))
    assert f.GetField('name')=='square'
    assert f.GetGeometryRef().GetArea()==100
    f=None;ds=None
# CRS assignment keeps coordinates, reprojection changes them.
assigned=root/'assigned.tif'
subprocess.run(['gdal_translate','-q','-a_srs','EPSG:4326',str(raster),str(assigned)],check=True)
ds=gdal.Open(str(assigned));assert ds.GetGeoTransform()==(10,2,0,20,0,-2)
assert '4326' in ds.GetProjection()
''', directory, SCRIPTS)


if __name__ == '__main__':
    unittest.main()
