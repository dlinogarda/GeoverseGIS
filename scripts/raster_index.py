#!/usr/bin/env python3
"""Compute a spectral index from a multi-band raster.

Replaces the fixed NDVI script with a general two- or three-band index
engine. The parts that matter for correctness, in the order they bite:

1. **Radiometric scaling.** Satellite products store quantised integers, not
   reflectance. Sentinel-2 since processing baseline 04.00 also carries a
   per-band additive offset. An index computed from raw digital numbers is
   biased, and the bias varies with surface brightness, so differencing two
   dates produces change that is not there. ``--scale``, ``--offset-*``,
   ``--a-mult``/``--a-add`` and ``--sun-correction`` apply the conversion the
   product metadata specifies.

2. **No-data.** Propagated from the source bands and written as a single
   no-data value, so downstream statistics are not polluted by fill.

3. **Near-zero denominators.** ``(n - r) / (n + r)`` is unstable when both
   bands are near zero -- deep shadow, water, fill. Comparing the denominator
   against exactly zero, as the previous version did, lets 1e-12 through and
   yields values of 1e12. A relative epsilon is used instead.

4. **Block-aligned tiling.** Reads follow the file's own block size rather
   than an arbitrary 512, so a tiled GeoTIFF is not read several times over.

CuPy is used when it is present and a device is available, with a silent
fall back to NumPy.
"""

from __future__ import annotations

import argparse
import math
import sys

try:
    from osgeo import gdal
except ImportError:  # pragma: no cover - environment-dependent
    sys.stderr.write(
        "The GDAL Python bindings are not installed.\n"
        "On Debian or Ubuntu: sudo apt install python3-gdal python3-numpy\n"
    )
    raise SystemExit(2)

try:
    import numpy as np
except ImportError:  # pragma: no cover - environment-dependent
    sys.stderr.write("NumPy is not installed. Try: sudo apt install python3-numpy\n")
    raise SystemExit(2)

gdal.UseExceptions()

NODATA = -9999.0
#: Indices needing a third band.
THREE_BAND = {"evi"}
#: Indices whose output is not bounded by [-1, 1].
UNBOUNDED = {"evi", "savi"}


def parse_args(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--input", required=True)
    p.add_argument("--output", required=True)
    p.add_argument(
        "--index",
        required=True,
        choices=["ndvi", "ndwi", "ndbi", "nbr", "evi", "savi"],
    )
    p.add_argument("--band-a", type=int, required=True,
                   help="1-based index of the first band in the formula")
    p.add_argument("--band-b", type=int, required=True,
                   help="1-based index of the second band")
    p.add_argument("--band-blue", type=int, default=0,
                   help="1-based blue band, required by EVI")
    p.add_argument("--savi-l", type=float, default=0.5,
                   help="soil brightness correction factor for SAVI")
    # Radiometric conversion.
    p.add_argument("--scale", type=float, default=None,
                   help="multiply every band by this (e.g. 1/10000)")
    p.add_argument("--offset-a", type=float, default=0.0,
                   help="additive offset in DN for band A, applied before scaling")
    p.add_argument("--offset-b", type=float, default=0.0)
    p.add_argument("--offset-blue", type=float, default=0.0)
    p.add_argument("--a-mult", type=float, default=None,
                   help="Landsat REFLECTANCE_MULT for band A")
    p.add_argument("--a-add", type=float, default=None)
    p.add_argument("--b-mult", type=float, default=None)
    p.add_argument("--b-add", type=float, default=None)
    p.add_argument("--sun-correction", type=float, default=None,
                   help="divide reflectance by this cosine of the solar zenith angle")
    p.add_argument("--compress", action="store_true")
    p.add_argument("--block", type=int, default=0,
                   help="override the tile size used for reading")
    return p.parse_args(argv)


def pick_backend():
    """Return (array module, label). CuPy when usable, NumPy otherwise."""
    try:
        import cupy as cp

        if cp.cuda.runtime.getDeviceCount() > 0:
            # Force a real allocation and transfer; a present driver with no
            # usable device otherwise fails later, mid-tile.
            cp.asarray([1.0], dtype=cp.float32).sum().get()
            return cp, "CUDA"
    except Exception:
        pass
    return np, "CPU"


def to_host(xp, array):
    """Bring an array back to NumPy regardless of backend."""
    return array if xp is np else xp.asnumpy(array)


def block_size(band, override=0):
    """Read in the file's own blocks, clamped to something sensible."""
    if override > 0:
        return override, override
    try:
        bx, by = band.GetBlockSize()
    except Exception:
        bx, by = 512, 512
    # A striped TIFF reports a block height of 1; reading row by row would
    # mean millions of tiny reads.
    bx = max(256, min(2048, bx or 512))
    by = max(256, min(2048, by or 512))
    return bx, by


def formula(xp, index, a, b, blue, savi_l, eps):
    """Evaluate the index. ``a`` and ``b`` are already reflectance."""
    if index in ("ndvi", "ndwi", "ndbi", "nbr"):
        denom = b + a
        safe = xp.where(xp.abs(denom) > eps, denom, 1.0)
        value = (b - a) / safe
        valid = xp.abs(denom) > eps
        return value, valid
    if index == "savi":
        denom = b + a + savi_l
        safe = xp.where(xp.abs(denom) > eps, denom, 1.0)
        value = ((b - a) / safe) * (1.0 + savi_l)
        return value, xp.abs(denom) > eps
    if index == "evi":
        # EVI = G * (NIR - RED) / (NIR + C1*RED - C2*BLUE + L)
        g, c1, c2, l_factor = 2.5, 6.0, 7.5, 1.0
        denom = b + c1 * a - c2 * blue + l_factor
        safe = xp.where(xp.abs(denom) > eps, denom, 1.0)
        value = g * (b - a) / safe
        return value, xp.abs(denom) > eps
    raise ValueError(f"unknown index {index}")


def reflectance(xp, raw, offset, scale, mult, add, sun):
    """Convert digital numbers to reflectance.

    Landsat publishes ``MULT * DN + ADD``; Sentinel-2 publishes
    ``(DN + OFFSET) / QUANTIFICATION``. Both forms are supported, and the
    Landsat one wins where both are given.
    """
    value = raw
    if mult is not None and add is not None:
        value = value * mult + add
    else:
        if offset:
            value = value + offset
        if scale is not None:
            value = value * scale
    if sun:
        value = value / sun
    return value


def open_band(dataset, index, what):
    count = dataset.RasterCount
    if index < 1 or index > count:
        raise SystemExit(
            f"{what} band {index} is out of range: the raster has {count} band"
            f"{'' if count == 1 else 's'}"
        )
    return dataset.GetRasterBand(index)


def main(argv=None):
    args = parse_args(argv)
    if args.index in THREE_BAND and args.band_blue < 1:
        raise SystemExit(f"{args.index.upper()} needs a blue band; pass --band-blue")

    src = gdal.Open(args.input, gdal.GA_ReadOnly)
    if src is None:
        raise SystemExit(f"Could not open {args.input}")

    band_a = open_band(src, args.band_a, "first")
    band_b = open_band(src, args.band_b, "second")
    band_blue = (
        open_band(src, args.band_blue, "blue") if args.index in THREE_BAND else None
    )
    if args.band_a == args.band_b:
        raise SystemExit("the two bands must differ; the index would be zero everywhere")

    xp, backend = pick_backend()
    width, height = src.RasterXSize, src.RasterYSize

    options = ["TILED=YES"]
    if args.compress:
        options += ["COMPRESS=DEFLATE", "PREDICTOR=3", "ZLEVEL=6"]
    options.append("BIGTIFF=IF_SAFER")

    driver = gdal.GetDriverByName("GTiff")
    dst = driver.Create(args.output, width, height, 1, gdal.GDT_Float32, options=options)
    if dst is None:
        raise SystemExit(f"Could not create {args.output}")
    dst.SetGeoTransform(src.GetGeoTransform())
    dst.SetProjection(src.GetProjection())
    out_band = dst.GetRasterBand(1)
    out_band.SetNoDataValue(NODATA)
    out_band.SetDescription(args.index.upper())

    nodata_a = band_a.GetNoDataValue()
    nodata_b = band_b.GetNoDataValue()
    nodata_blue = band_blue.GetNoDataValue() if band_blue else None

    # Relative epsilon: reflectance lives in [0, 1], so 1e-6 is six orders of
    # magnitude below a meaningful signal yet far above float32 noise.
    eps = 1e-6

    bx, by = block_size(band_a, args.block)
    valid_pixels = 0
    total_pixels = 0
    vmin, vmax = math.inf, -math.inf

    for y in range(0, height, by):
        rows = min(by, height - y)
        for x in range(0, width, bx):
            cols = min(bx, width - x)

            raw_a = band_a.ReadAsArray(x, y, cols, rows)
            raw_b = band_b.ReadAsArray(x, y, cols, rows)
            if raw_a is None or raw_b is None:
                raise SystemExit(
                    f"Failed to read the block at ({x}, {y}); the file may be truncated"
                )
            raw_blue = (
                band_blue.ReadAsArray(x, y, cols, rows) if band_blue is not None else None
            )

            def compute(lib):
                a_raw = lib.asarray(raw_a, dtype=lib.float32)
                b_raw = lib.asarray(raw_b, dtype=lib.float32)

                valid = lib.isfinite(a_raw) & lib.isfinite(b_raw)
                if nodata_a is not None:
                    valid &= a_raw != lib.float32(nodata_a)
                if nodata_b is not None:
                    valid &= b_raw != lib.float32(nodata_b)

                a = reflectance(lib, a_raw, args.offset_a, args.scale,
                                args.a_mult, args.a_add, args.sun_correction)
                b = reflectance(lib, b_raw, args.offset_b, args.scale,
                                args.b_mult, args.b_add, args.sun_correction)

                blue = None
                if raw_blue is not None:
                    blue_raw = lib.asarray(raw_blue, dtype=lib.float32)
                    valid &= lib.isfinite(blue_raw)
                    if nodata_blue is not None:
                        valid &= blue_raw != lib.float32(nodata_blue)
                    blue = reflectance(lib, blue_raw, args.offset_blue, args.scale,
                                       None, None, args.sun_correction)

                value, finite = formula(lib, args.index, a, b, blue, args.savi_l, eps)
                valid &= finite
                value = lib.where(valid, value, lib.float32(NODATA))
                return value.astype(lib.float32), valid

            try:
                tile, valid = compute(xp)
            except Exception:
                if xp is np:
                    raise
                # A mid-run GPU failure must not lose the whole job.
                sys.stdout.write("WARNING: the CUDA backend failed; continuing on CPU\n")
                xp, backend = np, "CPU (CUDA fallback)"
                tile, valid = compute(xp)

            host_tile = to_host(xp, tile)
            host_valid = to_host(xp, valid)
            out_band.WriteArray(host_tile, x, y)

            n_valid = int(host_valid.sum())
            valid_pixels += n_valid
            total_pixels += host_tile.size
            if n_valid:
                good = host_tile[host_valid]
                vmin = min(vmin, float(good.min()))
                vmax = max(vmax, float(good.max()))

    out_band.FlushCache()
    dst.FlushCache()
    dst = None
    src = None

    if valid_pixels == 0:
        sys.stdout.write(
            "WARNING: every pixel was no-data. Check the band numbers and the "
            "no-data values of the source.\n"
        )
        vmin = vmax = float("nan")

    if args.index not in UNBOUNDED and valid_pixels and (vmin < -1.01 or vmax > 1.01):
        sys.stdout.write(
            f"WARNING: {args.index.upper()} ranges {vmin:.3f} to {vmax:.3f}, outside "
            "the expected -1 to 1. The bands are probably digital numbers that still "
            "need radiometric scaling, or the band numbers are wrong.\n"
        )

    coverage = 100.0 * valid_pixels / total_pixels if total_pixels else 0.0
    sys.stdout.write(
        f"{args.index.upper()} written on {backend}: {valid_pixels:,} valid pixels "
        f"({coverage:.1f}%), range {vmin:.4f} to {vmax:.4f}\n"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
