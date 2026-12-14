"""Exercise the pure math in raster_index.py without GDAL installed."""
import os, sys, types, math, importlib.util, unittest
import numpy as np

# Stub osgeo so the module imports; none of the tested functions touch it.
fake = types.ModuleType("osgeo")
gdal = types.SimpleNamespace(UseExceptions=lambda: None, GA_ReadOnly=0,
                             GDT_Float32=6, Open=None, GetDriverByName=None)
fake.gdal = gdal
sys.modules.setdefault("osgeo", fake)
sys.modules.setdefault("osgeo.gdal", gdal)

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("ri", os.path.join(HERE, "raster_index.py"))
ri = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ri)

EPS = 1e-6

class Formula(unittest.TestCase):
    def test_ndvi_is_the_normalised_difference(self):
        red = np.array([0.1, 0.3, 0.05], dtype=np.float32)
        nir = np.array([0.5, 0.3, 0.40], dtype=np.float32)
        v, valid = ri.formula(np, "ndvi", red, nir, None, 0.5, EPS)
        np.testing.assert_allclose(v, [(0.5-0.1)/0.6, 0.0, 0.35/0.45], rtol=1e-6)
        self.assertTrue(valid.all())

    def test_ndvi_is_bounded(self):
        rng = np.random.default_rng(0)
        red = rng.random(5000).astype(np.float32)
        nir = rng.random(5000).astype(np.float32)
        v, valid = ri.formula(np, "ndvi", red, nir, None, 0.5, EPS)
        self.assertTrue(np.all(v[valid] >= -1.0 - 1e-6))
        self.assertTrue(np.all(v[valid] <= 1.0 + 1e-6))

    def test_near_zero_denominator_is_masked_not_exploded(self):
        # This is the bug in the old script: `d != 0` lets 1e-20 through and
        # produces values of ~1e19.
        red = np.array([1e-20, 0.0, -1e-9], dtype=np.float32)
        nir = np.array([1e-20, 0.0,  1e-9], dtype=np.float32)
        v, valid = ri.formula(np, "ndvi", red, nir, None, 0.5, EPS)
        self.assertFalse(valid.any(), "near-zero denominators must be invalid")
        self.assertTrue(np.all(np.isfinite(v)), "no infinities may be written")

    def test_other_normalised_indices_use_the_same_shape(self):
        a = np.array([0.2], dtype=np.float32); b = np.array([0.6], dtype=np.float32)
        for name in ("ndvi", "ndwi", "ndbi", "nbr"):
            v, valid = ri.formula(np, name, a, b, None, 0.5, EPS)
            self.assertAlmostEqual(float(v[0]), 0.5, places=6, msg=name)
            self.assertTrue(valid.all())

    def test_savi_reduces_to_ndvi_when_l_is_zero(self):
        red = np.array([0.1], dtype=np.float32); nir = np.array([0.5], dtype=np.float32)
        ndvi, _ = ri.formula(np, "ndvi", red, nir, None, 0.0, EPS)
        savi, _ = ri.formula(np, "savi", red, nir, None, 0.0, EPS)
        self.assertAlmostEqual(float(ndvi[0]), float(savi[0]), places=6)

    def test_savi_damps_the_signal_at_the_standard_l(self):
        red = np.array([0.1], dtype=np.float32); nir = np.array([0.5], dtype=np.float32)
        ndvi, _ = ri.formula(np, "ndvi", red, nir, None, 0.5, EPS)
        savi, _ = ri.formula(np, "savi", red, nir, None, 0.5, EPS)
        expected = (0.4 / (0.6 + 0.5)) * 1.5
        self.assertAlmostEqual(float(savi[0]), expected, places=6)
        self.assertLess(float(savi[0]), float(ndvi[0]))

    def test_evi_matches_the_published_coefficients(self):
        red  = np.array([0.1], dtype=np.float32)
        nir  = np.array([0.5], dtype=np.float32)
        blue = np.array([0.05], dtype=np.float32)
        v, valid = ri.formula(np, "evi", red, nir, blue, 0.5, EPS)
        expected = 2.5 * (0.5 - 0.1) / (0.5 + 6.0*0.1 - 7.5*0.05 + 1.0)
        self.assertAlmostEqual(float(v[0]), expected, places=6)
        self.assertTrue(valid.all())

    def test_unknown_index_is_rejected(self):
        with self.assertRaises(ValueError):
            ri.formula(np, "nope", np.array([0.1]), np.array([0.2]), None, 0.5, EPS)


class Reflectance(unittest.TestCase):
    def test_sentinel_offset_and_scale(self):
        dn = np.array([2000.0], dtype=np.float32)
        r = ri.reflectance(np, dn, offset=-1000.0, scale=1/10000.0,
                           mult=None, add=None, sun=None)
        self.assertAlmostEqual(float(r[0]), 0.1, places=6)

    def test_ignoring_the_offset_doubles_the_answer(self):
        dn = np.array([2000.0], dtype=np.float32)
        with_offset = ri.reflectance(np, dn, -1000.0, 1/10000.0, None, None, None)
        without     = ri.reflectance(np, dn, 0.0,     1/10000.0, None, None, None)
        self.assertAlmostEqual(float(without[0]) / float(with_offset[0]), 2.0, places=5)

    def test_landsat_mult_add_wins_over_scale(self):
        dn = np.array([10000.0], dtype=np.float32)
        r = ri.reflectance(np, dn, offset=-1000.0, scale=1/10000.0,
                           mult=2.75e-05, add=-0.2, sun=None)
        self.assertAlmostEqual(float(r[0]), 0.075, places=6)

    def test_sun_correction_divides(self):
        dn = np.array([10000.0], dtype=np.float32)
        cos_z = math.cos(math.radians(34.0))
        r = ri.reflectance(np, dn, 0.0, None, 2.0e-05, -0.1, cos_z)
        self.assertAlmostEqual(float(r[0]), 0.1 / cos_z, places=6)

    def test_identity_when_nothing_is_specified(self):
        dn = np.array([1234.0], dtype=np.float32)
        r = ri.reflectance(np, dn, 0.0, None, None, None, None)
        self.assertAlmostEqual(float(r[0]), 1234.0, places=3)


class EndToEndBias(unittest.TestCase):
    def test_skipping_sentinel_offset_biases_ndvi(self):
        """The failure the scaling exists to prevent."""
        dn_red, dn_nir = np.float32([1500.0]), np.float32([3500.0])
        correct = ri.formula(np, "ndvi",
            ri.reflectance(np, dn_red, -1000.0, 1e-4, None, None, None),
            ri.reflectance(np, dn_nir, -1000.0, 1e-4, None, None, None),
            None, 0.5, EPS)[0]
        naive = ri.formula(np, "ndvi",
            ri.reflectance(np, dn_red, 0.0, 1e-4, None, None, None),
            ri.reflectance(np, dn_nir, 0.0, 1e-4, None, None, None),
            None, 0.5, EPS)[0]
        self.assertGreater(abs(float(correct[0]) - float(naive[0])), 0.1)


class Blocks(unittest.TestCase):
    def test_striped_tiff_block_height_is_raised(self):
        class B:
            def GetBlockSize(self): return [4096, 1]   # a striped TIFF
        bx, by = ri.block_size(B())
        self.assertGreaterEqual(by, 256, "row-by-row reads would be ruinous")
        self.assertLessEqual(bx, 2048, "block width is capped to bound memory")

    def test_override_wins(self):
        class B:
            def GetBlockSize(self): return [512, 512]
        self.assertEqual(ri.block_size(B(), 1024), (1024, 1024))

    def test_missing_block_size_falls_back(self):
        class B:
            def GetBlockSize(self): raise RuntimeError("no")
        bx, by = ri.block_size(B())
        self.assertTrue(256 <= bx <= 2048 and 256 <= by <= 2048)


class Args(unittest.TestCase):
    def test_minimal_invocation_parses(self):
        a = ri.parse_args(["--input","i.tif","--output","o.tif","--index","ndvi",
                           "--band-a","4","--band-b","5"])
        self.assertEqual((a.band_a, a.band_b, a.index), (4, 5, "ndvi"))
        self.assertEqual(a.offset_a, 0.0)
        self.assertIsNone(a.scale)

    def test_invalid_index_is_rejected(self):
        with self.assertRaises(SystemExit):
            ri.parse_args(["--input","i","--output","o","--index","bogus",
                           "--band-a","1","--band-b","2"])

    def test_three_band_set_matches_needs_blue(self):
        self.assertIn("evi", ri.THREE_BAND)
        self.assertNotIn("ndvi", ri.THREE_BAND)

if __name__ == "__main__":
    unittest.main(verbosity=1)
