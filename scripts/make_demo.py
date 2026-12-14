#!/usr/bin/env python3
"""Generate a small, fictional four-band landscape and vector overlay for demos.

Usage: /usr/bin/python3 scripts/make_demo.py /tmp/geoversegis-demo
Requires GDAL Python bindings and NumPy. No data downloads are needed.
"""
import json
from pathlib import Path
import sys
import numpy as np
from osgeo import gdal, osr


def make_demo(folder):
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    y, x = np.mgrid[0:384, 0:512]
    river = np.abs(x - (255 + 48*np.sin(y/57))) < 18
    fields = ((x//65+y//58) % 3)
    texture = 8*np.sin(x/8)*np.cos(y/12)
    red = 65 + fields*24 + texture
    green = 104 + fields*19 + texture
    blue = 47 + fields*13 + texture
    for data, value in [(red,35),(green,92),(blue,142)]: data[river] = value
    nir = np.where(river,25,180+fields*18+texture)
    path = folder/'landscape.tif'
    ds = gdal.GetDriverByName('GTiff').Create(str(path),512,384,4,gdal.GDT_Byte,
                                           ['COMPRESS=DEFLATE','TILED=YES'])
    ds.SetGeoTransform((106.70,.0002,0,-6.10,0,-.0002))
    srs = osr.SpatialReference(); srs.ImportFromEPSG(4326)
    ds.SetProjection(srs.ExportToWkt())
    for i, (data, label) in enumerate(zip([red,green,blue,nir],['Visible red','Visible green','Visible blue','Near infrared']),1):
        band=ds.GetRasterBand(i)
        band.SetColorInterpretation(gdal.GCI_GrayIndex if i==1 else gdal.GCI_Undefined)
        band.SetDescription(label)
        band.WriteArray(np.clip(data,0,255).astype('uint8'))
    ds=None
    (folder/'sites.geojson').write_text(json.dumps({'type':'FeatureCollection','features':[
        {'type':'Feature','properties':{'name':'Site A'},'geometry':{'type':'Point','coordinates':[106.725,-6.12]}},
        {'type':'Feature','properties':{'name':'Site B'},'geometry':{'type':'Point','coordinates':[106.775,-6.155]}}
    ]}))
    print(path)


if __name__ == '__main__':
    make_demo(sys.argv[1] if len(sys.argv)>1 else '/tmp/geoversegis-demo')
