"""Exercise the pure helpers in vector_ops.py without GDAL installed."""
import os, sys, types, importlib.util, unittest

fake = types.ModuleType("osgeo")
for name in ("gdal", "ogr", "osr"):
    m = types.ModuleType(f"osgeo.{name}")
    m.UseExceptions = lambda: None
    for attr in ("wkbMultiPolygon","wkbPoint","wkbPolygon","wkbGeometryCollection",
                 "OFTReal","GA_ReadOnly","OAMS_TRADITIONAL_GIS_ORDER"):
        setattr(m, attr, 0)
    setattr(fake, name, m); sys.modules[f"osgeo.{name}"] = m
sys.modules["osgeo"] = fake

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("vo", os.path.join(HERE, "vector_ops.py"))
vo = importlib.util.module_from_spec(spec); spec.loader.exec_module(vo)

class Utm(unittest.TestCase):
    def test_basic_zones(self):
        self.assertEqual(vo.utm_zone(-177, 0), 1)
        self.assertEqual(vo.utm_zone(177, 0), 60)
        self.assertEqual(vo.utm_zone(15, 45), 33)
        self.assertEqual(vo.utm_zone(106.8, -6.2), 48)

    def test_norway_and_svalbard_exceptions(self):
        self.assertEqual(vo.utm_zone(5, 60), 32)
        self.assertEqual(vo.utm_zone(5, 78), 31)
        self.assertEqual(vo.utm_zone(15, 78), 33)
        self.assertEqual(vo.utm_zone(25, 78), 35)
        self.assertEqual(vo.utm_zone(35, 78), 37)
        self.assertEqual(vo.utm_zone(5, 50), 31)

    def test_hemisphere_selects_the_epsg_block(self):
        self.assertEqual(vo.utm_epsg(106.8, -6.2), 32748)
        self.assertEqual(vo.utm_epsg(106.8,  6.2), 32648)
        self.assertEqual(vo.utm_epsg(-74.0, 40.7), 32618)

    def test_polar_falls_back_to_an_equal_area_crs(self):
        self.assertEqual(vo.utm_epsg(0, 88), 6933)
        self.assertEqual(vo.utm_epsg(0, -88), 6933)

    def test_longitude_wraps(self):
        self.assertEqual(vo.utm_zone(190, 0), vo.utm_zone(-170, 0))

    def test_matches_the_rust_implementation(self):
        # Same table as transform.rs asserts, so the two never drift.
        for lon, lat, expect in [(-177,0,32601),(177,0,32660),(15,45,32633),
                                 (106.8,-6.2,32748),(-58.38,-34.6,32721),
                                 (132.45,34.38,32653)]:
            self.assertEqual(vo.utm_epsg(lon, lat), expect, f"{lon},{lat}")

class Drivers(unittest.TestCase):
    def test_extension_picks_the_driver(self):
        self.assertEqual(vo.driver_for("/x/a.geojson"), "GeoJSON")
        self.assertEqual(vo.driver_for("/x/a.SHP"), "ESRI Shapefile")
        self.assertEqual(vo.driver_for("/x/a.gpkg"), "GPKG")
        self.assertEqual(vo.driver_for("/x/a.weird"), "GPKG")
        self.assertEqual(vo.driver_for("/x/noext"), "GPKG")

    def test_explicit_driver_wins(self):
        self.assertEqual(vo.driver_for("/x/a.gpkg", "FlatGeobuf"), "FlatGeobuf")

class Distance(unittest.TestCase):
    def test_no_scale_is_identity(self):
        self.assertEqual(vo.effective_distance(100.0, None), 100.0)

    def test_survey_feet_conversion(self):
        # 100 m is about 328.08 US survey feet.
        d = vo.effective_distance(100.0, 3937.0/1200.0)
        self.assertAlmostEqual(d, 328.0833, places=3)

class Cli(unittest.TestCase):
    def test_operations_parse(self):
        for op in vo.OPERATIONS:
            a = vo.parse_args(["--operation",op,"--input","i","--output","o"])
            self.assertEqual(a.operation, op)

    def test_unknown_operation_is_rejected(self):
        with self.assertRaises(SystemExit):
            vo.parse_args(["--operation","explode","--input","i","--output","o"])

    def test_buffer_flags(self):
        a = vo.parse_args(["--operation","buffer","--input","i","--output","o",
                           "--distance","250","--segments","8","--metric-via-utm"])
        self.assertEqual(a.distance, 250.0)
        self.assertEqual(a.segments, 8)
        self.assertTrue(a.metric_via_utm)

if __name__ == "__main__":
    unittest.main(verbosity=1)
