//! Raster inspection and preview rendering.

use std::path::{Path, PathBuf};

use super::{path_arg, run, GdalError, Result, TempFile};
use crate::crs::{self, Crs};
use crate::geo::{Extent, MapPos};

/// One band of a raster, as reported by `gdalinfo -json`.
#[derive(Clone, Debug)]
pub struct BandInfo {
    pub index: usize,
    pub data_type: String,
    pub color_interpretation: Option<String>,
    pub no_data: Option<f64>,
    pub description: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub scale: Option<f64>,
    pub offset: Option<f64>,
}

impl BandInfo {
    pub fn label(&self) -> String {
        match (&self.description, &self.color_interpretation) {
            (Some(d), _) if !d.is_empty() => format!("{}: {d}", self.index),
            (_, Some(c)) if c != "Undefined" => format!("{}: {c}", self.index),
            _ => format!("Band {}", self.index),
        }
    }
}

/// Everything GeoverseGIS needs to know about a raster file.
#[derive(Clone, Debug)]
pub struct RasterInfo {
    pub path: PathBuf,
    pub driver: String,
    pub width: u64,
    pub height: u64,
    pub bands: Vec<BandInfo>,
    /// Pixel size (x, y) in CRS units; y is normally negative in the
    /// geotransform but is reported here as a magnitude.
    pub pixel_size: (f64, f64),
    /// Extent in the raster's own CRS.
    pub extent: Extent,
    pub crs: Option<Crs>,
    /// Extent in longitude/latitude, when GDAL reported corner coordinates.
    pub lon_lat_extent: Option<Extent>,
    /// True when the file has no geotransform and no GCPs — the pixels are
    /// not located on the Earth at all.
    pub georeferenced: bool,
    pub subdatasets: Vec<(String, String)>,
    pub metadata: Vec<(String, String)>,
}

impl RasterInfo {
    pub fn band_count(&self) -> usize {
        self.bands.len()
    }

    /// A one-line description for the status bar.
    pub fn summary(&self) -> String {
        let crs = self
            .crs
            .as_ref()
            .map(|c| c.code.clone())
            .unwrap_or_else(|| "no CRS".into());
        format!(
            "{} · {} × {} px · {} band{} · {crs}",
            self.driver,
            self.width,
            self.height,
            self.bands.len(),
            if self.bands.len() == 1 { "" } else { "s" },
        )
    }

    /// Ground sample distance in metres, where it can be determined.
    pub fn resolution_meters(&self) -> Option<f64> {
        let crs = self.crs.as_ref()?;
        let size = self.pixel_size.0.abs().max(self.pixel_size.1.abs());
        (size > 0.0).then(|| size * crs.meters_per_unit)
    }

    /// Guess sensible red and NIR band indices from colour interpretation and
    /// band descriptions.
    ///
    /// The previous version defaulted to bands 3 and 4 unconditionally, which
    /// is right for a TM-era stack and wrong for Landsat 8/9 and for any
    /// file whose bands are labelled.
    pub fn guess_index_bands(&self) -> Option<(usize, usize)> {
        let find = |needles: &[&str]| -> Option<usize> {
            self.bands.iter().find_map(|b| {
                let hay = format!(
                    "{} {}",
                    b.description.clone().unwrap_or_default(),
                    b.color_interpretation.clone().unwrap_or_default()
                )
                .to_ascii_lowercase();
                needles.iter().any(|n| hay.contains(n)).then_some(b.index)
            })
        };
        let red = find(&["red", "b4", "b04"]);
        let nir = find(&[
            "nir",
            "near-infrared",
            "near infrared",
            "b5",
            "b05",
            "b8",
            "b08",
        ]);
        match (red, nir) {
            (Some(r), Some(n)) if r != n => Some((r, n)),
            _ => None,
        }
    }
}

/// Inspect a raster with `gdalinfo -json`.
pub fn info(path: &Path) -> Result<RasterInfo> {
    let p = path_arg(path)?;
    let json = run("gdalinfo", &["-json", "-norat", p])?;
    let v: serde_json::Value = serde_json::from_str(&json).map_err(|e| GdalError::BadOutput {
        program: "gdalinfo".into(),
        detail: e.to_string(),
    })?;
    parse_info(path, &v)
}

fn parse_info(path: &Path, v: &serde_json::Value) -> Result<RasterInfo> {
    let bad = |detail: &str| GdalError::BadOutput {
        program: "gdalinfo".into(),
        detail: detail.to_string(),
    };

    let width = v["size"][0].as_u64().ok_or_else(|| bad("missing width"))?;
    let height = v["size"][1].as_u64().ok_or_else(|| bad("missing height"))?;

    let bands: Vec<BandInfo> = v["bands"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, b)| BandInfo {
                    index: b["band"].as_u64().unwrap_or(i as u64 + 1) as usize,
                    data_type: b["type"].as_str().unwrap_or("Unknown").to_string(),
                    color_interpretation: b["colorInterpretation"].as_str().map(str::to_string),
                    no_data: b["noDataValue"].as_f64(),
                    description: b["description"].as_str().map(str::to_string),
                    min: b["minimum"].as_f64(),
                    max: b["maximum"].as_f64(),
                    scale: b["scale"].as_f64(),
                    offset: b["offset"].as_f64(),
                })
                .collect()
        })
        .unwrap_or_default();

    // A file with no bands is not a raster, whatever its extension says.
    if bands.is_empty() && v["subdatasets"].is_null() {
        return Err(bad(
            "the file reports no raster bands; if it is a vector dataset, add it as a vector layer",
        ));
    }

    // geoTransform is [originX, pxW, rowRotation, originY, colRotation, pxH]
    let gt: Vec<f64> = v["geoTransform"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
        .unwrap_or_default();
    let georeferenced = gt.len() == 6 && (gt[1] != 0.0 || gt[5] != 0.0);

    let (pixel_size, extent) = if georeferenced {
        let (ox, oy) = (gt[0], gt[3]);
        let (px, py) = (gt[1], gt[5]);
        let corners = [
            MapPos::new(ox, oy),
            MapPos::new(ox + width as f64 * px, oy),
            MapPos::new(ox, oy + height as f64 * py),
            MapPos::new(
                ox + width as f64 * px + height as f64 * gt[2],
                oy + height as f64 * py + width as f64 * gt[4],
            ),
        ];
        let mut e = Extent::EMPTY;
        corners.iter().for_each(|c| e.expand(*c));
        ((px.abs(), py.abs()), e)
    } else {
        // Ungeoreferenced: treat pixel space as the coordinate space so the
        // image can still be displayed, with north up and the origin at the
        // top-left, matching how an image viewer would show it.
        (
            (1.0, 1.0),
            Extent::new(0.0, -(height as f64), width as f64, 0.0),
        )
    };

    let crs = read_crs(v);

    let lon_lat_extent = v["wgs84Extent"]["coordinates"]
        .as_array()
        .and_then(|rings| rings.first())
        .and_then(|ring| ring.as_array())
        .map(|pts| {
            let mut e = Extent::EMPTY;
            for pt in pts {
                if let (Some(lon), Some(lat)) = (pt[0].as_f64(), pt[1].as_f64()) {
                    e.expand(MapPos::new(lon, lat));
                }
            }
            e
        })
        .filter(|e| e.is_valid());

    let subdatasets = v["metadata"]["SUBDATASETS"]
        .as_object()
        .map(|o| {
            let mut out: Vec<(String, String)> = Vec::new();
            for (k, val) in o {
                if k.ends_with("_NAME") {
                    let desc_key = k.replace("_NAME", "_DESC");
                    let desc = o
                        .get(&desc_key)
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .to_string();
                    out.push((val.as_str().unwrap_or("").to_string(), desc));
                }
            }
            out.sort();
            out
        })
        .unwrap_or_default();

    let metadata = v["metadata"][""]
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, val)| {
                    (
                        k.clone(),
                        val.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| val.to_string()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(RasterInfo {
        path: path.to_path_buf(),
        driver: v["driverShortName"]
            .as_str()
            .unwrap_or("Unknown")
            .to_string(),
        width,
        height,
        bands,
        pixel_size,
        extent,
        crs,
        lon_lat_extent,
        georeferenced,
        subdatasets,
        metadata,
    })
}

/// Pull a CRS out of `gdalinfo` JSON, preferring the authority code.
fn read_crs(v: &serde_json::Value) -> Option<Crs> {
    // GDAL 3.x puts the authority in coordinateSystem.wkt and, on newer
    // builds, a convenient id block.
    let id = &v["stac"]["proj:epsg"];
    if let Some(code) = id.as_u64() {
        return Some(crs::from_epsg(code as u32));
    }
    let wkt = v["coordinateSystem"]["wkt"].as_str()?;
    if wkt.trim().is_empty() {
        return None;
    }
    // The last AUTHORITY / ID node in a WKT is the CRS's own.
    if let Some(code) = last_authority_code(wkt) {
        return Some(crs::from_epsg(code));
    }
    crs::parse(wkt).ok()
}

/// Extract the trailing `AUTHORITY["EPSG","32748"]` or `ID["EPSG",32748]`.
fn last_authority_code(wkt: &str) -> Option<u32> {
    let upper = wkt.to_ascii_uppercase();
    let idx = upper
        .rfind("AUTHORITY[\"EPSG\"")
        .or_else(|| upper.rfind("ID[\"EPSG\""))?;
    let tail = &wkt[idx..];
    let digits: String = tail
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Which bands to draw, and how to stretch them.
#[derive(Clone, Debug)]
pub struct PreviewOptions {
    /// Longest side of the generated preview, in pixels.
    pub max_size: u32,
    /// 1-based band indices: three for RGB, one for greyscale.
    pub bands: Vec<usize>,
    /// Percentile clip, e.g. 2.0 for a 2–98% stretch.
    pub stretch_percent: f64,
    /// Reproject the preview into this CRS before rendering.
    pub target_crs: Option<Crs>,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            max_size: 2048,
            bands: Vec::new(),
            stretch_percent: 2.0,
            target_crs: None,
        }
    }
}

/// A rendered preview: RGBA pixels plus the map extent they cover.
pub struct Preview {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    /// Extent of the preview in `crs`, which may differ from the source
    /// raster's CRS if the preview was reprojected.
    pub extent: Extent,
    pub crs: Option<Crs>,
}

/// Render a raster to an RGBA preview, reprojecting if asked.
///
/// Two things the previous implementation got wrong are fixed here.
///
/// First, band selection: it passed `-b 1` and then appended `-b 2 -b 3` when
/// the file had three or more bands, so a four-band Landsat stack was drawn
/// as bands 1-2-3 — coastal, blue, green — a blue-grey image that looks
/// broken. Colour interpretation is consulted instead, and the caller can
/// override.
///
/// Second, the stretch: `-scale` with no arguments maps each band's absolute
/// minimum and maximum to 0-255 independently. One cold cloud top or one
/// nodata pixel that survived then compresses the whole scene into a few grey
/// levels, and per-band independence shifts the colour balance. A percentile
/// stretch computed from real statistics avoids both.
pub fn preview(path: &Path, info: &RasterInfo, options: &PreviewOptions) -> Result<Preview> {
    let source = path_arg(path)?;
    if !options.bands.is_empty()
        && (!matches!(options.bands.len(), 1 | 3)
            || options
                .bands
                .iter()
                .any(|b| *b == 0 || *b > info.band_count()))
    {
        return Err(GdalError::BadOutput {
            program: "raster preview".into(),
            detail: "Choose one grayscale band or three valid RGB bands".into(),
        });
    }

    // Step 1: reproject when the project CRS differs from the layer's.
    let warped = match (&options.target_crs, &info.crs) {
        (Some(target), Some(src)) if target.code != src.code && info.georeferenced => {
            let tmp = TempFile::new("tif");
            let out = tmp.as_str()?.to_string();
            run(
                "gdalwarp",
                &[
                    "-t_srs",
                    target.code.as_str(),
                    "-r",
                    "near",
                    "-of",
                    "GTiff",
                    "-co",
                    "TILED=YES",
                    // Without an alpha band the triangular no-data wedges a
                    // rotation leaves behind are drawn as opaque black,
                    // hiding every layer underneath.
                    "-dstalpha",
                    "-overwrite",
                    source,
                    out.as_str(),
                ],
            )?;
            Some(tmp)
        }
        _ => None,
    };
    let render_source = match &warped {
        Some(t) => t.as_str()?,
        None => source,
    };

    // Re-read the geometry of whatever we are actually rendering, because
    // warping changes both the extent and the pixel grid.
    let render_info = if warped.is_some() {
        info_from(render_source)?
    } else {
        info.clone()
    };

    // Step 2: choose bands.
    let bands = if !options.bands.is_empty() {
        options
            .bands
            .iter()
            .copied()
            .filter(|b| *b >= 1 && *b <= render_info.bands.len())
            .collect::<Vec<_>>()
    } else {
        default_bands(info)
    };
    if bands.is_empty() {
        return Err(GdalError::BadOutput {
            program: "gdal_translate".into(),
            detail: "no displayable bands".into(),
        });
    }

    // Step 3: percentile stretch per band.
    let scales = stretch_ranges(render_source, &render_info, &bands, options.stretch_percent);

    let factor = (options.max_size as f64 / render_info.width.max(render_info.height) as f64)
        .min(1.0)
        .max(f64::MIN_POSITIVE);
    let out_w = ((render_info.width as f64 * factor).round() as u64)
        .max(1)
        .to_string();
    let out_h = ((render_info.height as f64 * factor).round() as u64)
        .max(1)
        .to_string();

    let png = TempFile::new("png");
    let png_path = png.as_str()?.to_string();

    let mut args: Vec<String> = vec![
        "-of".into(),
        "PNG".into(),
        "-ot".into(),
        "Byte".into(),
        "-outsize".into(),
        out_w,
        out_h,
        "-r".into(),
        "average".into(),
    ];
    for (i, band) in bands.iter().enumerate() {
        args.push("-b".into());
        args.push(band.to_string());
        if let Some((lo, hi)) = scales.get(i).copied().flatten() {
            args.push(format!("-scale_{}", i + 1));
            args.push(lo.to_string());
            args.push(hi.to_string());
            args.push("0".into());
            args.push("255".into());
        }
    }
    // Carry transparency through to the PNG.
    //
    // `-a_nodata none`, which an earlier draft of this used, only edits the
    // output's metadata; it creates no alpha channel, so no-data still
    // renders as opaque black. The alpha has to be an actual extra output
    // band: either the alpha the warp produced, or GDAL's mask band, which is
    // derived from the no-data value. It is appended after the data bands and
    // deliberately gets no `-scale_n`, so it passes through unmodified.
    let alpha_band = render_info.bands.iter().find(|b| {
        b.color_interpretation
            .as_deref()
            .map(|c| c.eq_ignore_ascii_case("Alpha"))
            .unwrap_or(false)
    });
    match alpha_band {
        Some(a) if !bands.contains(&a.index) => {
            args.push("-b".into());
            args.push(a.index.to_string());
        }
        None if render_info.bands.iter().any(|b| b.no_data.is_some()) => {
            args.push("-b".into());
            args.push("mask".into());
        }
        _ => {}
    }
    args.push(render_source.to_string());
    args.push(png_path.clone());

    run("gdal_translate", &args)?;

    let image = image::open(&png.path)
        .map_err(|e| GdalError::BadOutput {
            program: "gdal_translate".into(),
            detail: format!("preview PNG could not be decoded: {e}"),
        })?
        .to_rgba8();

    Ok(Preview {
        width: image.width() as usize,
        height: image.height() as usize,
        rgba: image.into_raw(),
        extent: render_info.extent,
        crs: render_info.crs.clone(),
    })
}

fn info_from(path_str: &str) -> Result<RasterInfo> {
    info(Path::new(path_str))
}

/// Pick display bands from colour interpretation, falling back to 1-2-3.
pub fn default_bands(info: &RasterInfo) -> Vec<usize> {
    let by_interp = |want: &str| {
        info.bands
            .iter()
            .find(|b| {
                b.color_interpretation
                    .as_deref()
                    .map(|c| c.eq_ignore_ascii_case(want))
                    .unwrap_or(false)
            })
            .map(|b| b.index)
    };
    if let (Some(r), Some(g), Some(b)) = (by_interp("Red"), by_interp("Green"), by_interp("Blue")) {
        return vec![r, g, b];
    }
    let data: Vec<_> = info
        .bands
        .iter()
        .filter(|b| {
            !b.color_interpretation
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("Alpha"))
        })
        .map(|b| b.index)
        .collect();
    // GeoTIFF commonly marks band 1 Gray even for an unlabelled multispectral
    // stack. A Gray tag must not discard the other data bands.
    if data.len() >= 3 {
        return data[..3].to_vec();
    }
    by_interp("Palette")
        .or_else(|| by_interp("Gray"))
        .or_else(|| data.first().copied())
        .map(|b| vec![b])
        .unwrap_or_default()
}

/// Compute a percentile clip per band.
///
/// `gdalinfo -stats` is asked for approximate statistics, which samples
/// rather than reading every pixel — a full pass over a 10 000-square scene
/// to draw a thumbnail would be indefensible. Where statistics are
/// unavailable the band is left unscaled rather than guessed at.
fn stretch_ranges(
    source: &str,
    info: &RasterInfo,
    bands: &[usize],
    percent: f64,
) -> Vec<Option<(f64, f64)>> {
    // Byte data is already in display range; stretching it fights the user's
    // own contrast choices in prepared imagery.
    if info
        .bands
        .iter()
        .all(|b| b.data_type.eq_ignore_ascii_case("Byte"))
        && percent <= 0.0
    {
        return bands.iter().map(|_| None).collect();
    }

    let stats = run("gdalinfo", &["-json", "-approx_stats", "-norat", source])
        .ok()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok());

    bands
        .iter()
        .map(|band| {
            let b = stats.as_ref()?["bands"]
                .as_array()?
                .iter()
                .find(|b| b["band"].as_u64().map(|n| n as usize) == Some(*band))?;
            let mean = b["mean"].as_f64()?;
            let stddev = b["stdDev"].as_f64()?;
            let min = b["minimum"].as_f64().unwrap_or(f64::NEG_INFINITY);
            let max = b["maximum"].as_f64().unwrap_or(f64::INFINITY);
            if !(stddev > 0.0) {
                return None;
            }
            // A 2% clip on a roughly normal distribution is about 2.05 sigma.
            // Using sigma rather than a true histogram percentile keeps this
            // to one metadata read instead of a full histogram pass, and the
            // difference is invisible in a thumbnail.
            let k = if percent <= 0.0 {
                3.0
            } else {
                (2.05 * (2.0 / percent).sqrt()).clamp(1.0, 4.0)
            };
            let lo = (mean - k * stddev).max(min);
            let hi = (mean + k * stddev).min(max);
            (hi > lo).then_some((lo, hi))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trimmed `gdalinfo -json` response for a Sentinel-2 style scene.
    ///
    /// Held as raw JSON rather than built with `json!`, because that is the
    /// shape the code actually receives and it exercises the deserialiser
    /// too.
    const SAMPLE: &str = r#"{
        "driverShortName": "GTiff",
        "size": [1830, 1830],
        "geoTransform": [699960.0, 60.0, 0.0, 9400020.0, 0.0, -60.0],
        "coordinateSystem": {
            "wkt": "PROJCS[\"WGS 84 / UTM zone 48S\",GEOGCS[\"WGS 84\",AUTHORITY[\"EPSG\",\"4326\"]],AUTHORITY[\"EPSG\",\"32748\"]]"
        },
        "wgs84Extent": {
            "type": "Polygon",
            "coordinates": [[[106.0, -5.4], [107.1, -5.4], [107.1, -6.4], [106.0, -6.4], [106.0, -5.4]]]
        },
        "bands": [
            {"band": 1, "type": "UInt16", "colorInterpretation": "Red",
             "noDataValue": 0.0, "description": "B04", "minimum": 0.0, "maximum": 14000.0},
            {"band": 2, "type": "UInt16", "colorInterpretation": "Green", "description": "B03"},
            {"band": 3, "type": "UInt16", "colorInterpretation": "Blue", "description": "B02"},
            {"band": 4, "type": "UInt16", "colorInterpretation": "Undefined", "description": "B08 NIR"}
        ]
    }"#;

    fn parse(json: &str) -> RasterInfo {
        let v: serde_json::Value = serde_json::from_str(json).expect("valid JSON fixture");
        parse_info(Path::new("/x/scene.tif"), &v).expect("parsed")
    }

    fn try_parse(json: &str) -> Result<RasterInfo> {
        let v: serde_json::Value = serde_json::from_str(json).expect("valid JSON fixture");
        parse_info(Path::new("/x/scene.tif"), &v)
    }

    fn sample() -> RasterInfo {
        parse(SAMPLE)
    }

    #[test]
    fn reads_size_bands_and_driver() {
        let info = sample();
        assert_eq!((info.width, info.height), (1830, 1830));
        assert_eq!(info.band_count(), 4);
        assert_eq!(info.driver, "GTiff");
        assert_eq!(info.bands[0].data_type, "UInt16");
        assert_eq!(info.bands[0].no_data, Some(0.0));
        assert_eq!(info.bands[3].description.as_deref(), Some("B08 NIR"));
    }

    #[test]
    fn computes_extent_from_the_geotransform() {
        let info = sample();
        assert!(info.georeferenced);
        assert_eq!(info.pixel_size, (60.0, 60.0));
        // 1830 px at 60 m = 109 800 m across.
        assert!((info.extent.min_x - 699_960.0).abs() < 1e-6);
        assert!((info.extent.max_x - 809_760.0).abs() < 1e-6);
        assert!((info.extent.max_y - 9_400_020.0).abs() < 1e-6);
        assert!((info.extent.min_y - 9_290_220.0).abs() < 1e-6);
        assert!((info.extent.width() - 109_800.0).abs() < 1e-6);
    }

    #[test]
    fn takes_the_crs_from_the_outermost_authority() {
        // The nested GEOGCS also carries an AUTHORITY; picking the first
        // match would label a UTM raster as EPSG:4326 and put it in the
        // Gulf of Guinea.
        let info = sample();
        let crs = info.crs.as_ref().expect("a CRS");
        assert_eq!(crs.code, "EPSG:32748");
        assert_eq!(crs.utm_zone(), Some((48, false)));
    }

    #[test]
    fn prefers_the_stac_epsg_when_present() {
        let json = SAMPLE.replace(
            "\"driverShortName\"",
            "\"stac\": {\"proj:epsg\": 3857}, \"driverShortName\"",
        );
        assert_eq!(parse(&json).crs.unwrap().code, "EPSG:3857");
    }

    #[test]
    fn reads_the_wgs84_extent() {
        let info = sample();
        let ll = info.lon_lat_extent.expect("lon/lat extent");
        assert!((ll.min_x - 106.0).abs() < 1e-9);
        assert!((ll.max_x - 107.1).abs() < 1e-9);
        assert!((ll.min_y + 6.4).abs() < 1e-9);
    }

    #[test]
    fn ungeoreferenced_rasters_still_get_a_usable_extent() {
        let info = parse(
            r#"{"driverShortName": "PNG", "size": [640, 480],
                "bands": [{"band": 1, "type": "Byte", "colorInterpretation": "Gray"}]}"#,
        );
        assert!(!info.georeferenced);
        assert!(info.crs.is_none());
        assert!(info.extent.is_valid(), "must still be displayable");
        assert_eq!(info.extent.width(), 640.0);
        assert_eq!(info.extent.height(), 480.0);
    }

    #[test]
    fn a_rotated_geotransform_still_bounds_correctly() {
        let info = parse(&SAMPLE.replace(
            "[699960.0, 60.0, 0.0, 9400020.0, 0.0, -60.0]",
            "[1000.0, 10.0, 2.0, 2000.0, 3.0, -10.0]",
        ));
        assert!(info.extent.is_valid());
        assert!(info.extent.width() > 0.0 && info.extent.height() > 0.0);
    }

    #[test]
    fn a_file_with_no_bands_is_rejected_with_advice() {
        let err =
            try_parse(r#"{"driverShortName": "ESRI Shapefile", "size": [0, 0], "bands": []}"#)
                .unwrap_err();
        assert!(err.to_string().contains("vector"), "{err}");
    }

    #[test]
    fn subdatasets_are_paired_with_descriptions() {
        let json = SAMPLE.replace(
            "\"driverShortName\"",
            r#""metadata": {"SUBDATASETS": {
                "SUBDATASET_1_NAME": "SENTINEL2_L2A:/x/MTD.xml:10m:EPSG_32748",
                "SUBDATASET_1_DESC": "Bands B2, B3, B4, B8 with 10m resolution",
                "SUBDATASET_2_NAME": "SENTINEL2_L2A:/x/MTD.xml:20m:EPSG_32748",
                "SUBDATASET_2_DESC": "Bands B5, B6, B7, B8A, B11, B12 with 20m resolution"
            }}, "driverShortName""#,
        );
        let info = parse(&json);
        assert_eq!(info.subdatasets.len(), 2);
        assert!(info.subdatasets[0].0.contains("10m"));
        assert!(info.subdatasets[0].1.contains("B2"));
    }

    #[test]
    fn display_bands_follow_colour_interpretation_not_position() {
        // This is the bug the old viewer had: a stack whose RGB bands are not
        // 1-2-3 was drawn as 1-2-3 regardless.
        let info = parse(
            r#"{"driverShortName": "GTiff", "size": [10, 10], "bands": [
                {"band": 1, "type": "UInt16", "colorInterpretation": "Undefined"},
                {"band": 2, "type": "UInt16", "colorInterpretation": "Blue"},
                {"band": 3, "type": "UInt16", "colorInterpretation": "Green"},
                {"band": 4, "type": "UInt16", "colorInterpretation": "Red"}]}"#,
        );
        assert_eq!(default_bands(&info), vec![4, 3, 2]);
    }

    #[test]
    fn display_bands_fall_back_sensibly() {
        let info = parse(
            r#"{"driverShortName": "GTiff", "size": [10, 10],
                "bands": [{"band": 1, "type": "Float32", "colorInterpretation": "Undefined"}]}"#,
        );
        assert_eq!(default_bands(&info), vec![1]);

        // Two bands (data + alpha, or data + mask) must not be drawn as RGB.
        let info = parse(
            r#"{"driverShortName": "GTiff", "size": [10, 10], "bands": [
                {"band": 1, "type": "Byte", "colorInterpretation": "Undefined"},
                {"band": 2, "type": "Byte", "colorInterpretation": "Undefined"}]}"#,
        );
        assert_eq!(default_bands(&info), vec![1]);
    }

    #[test]
    fn index_bands_are_guessed_from_labels() {
        let info = sample();
        // Band 1 is labelled B04/Red, band 4 is labelled "B08 NIR".
        assert_eq!(info.guess_index_bands(), Some((1, 4)));

        let plain = parse(
            r#"{"driverShortName": "GTiff", "size": [10, 10], "bands": [
                {"band": 1, "type": "UInt16", "colorInterpretation": "Undefined"},
                {"band": 2, "type": "UInt16", "colorInterpretation": "Undefined"}]}"#,
        );
        assert_eq!(
            plain.guess_index_bands(),
            None,
            "unlabelled bands must not be guessed at"
        );
    }

    #[test]
    fn resolution_in_metres_accounts_for_crs_units() {
        let info = sample();
        assert!((info.resolution_meters().unwrap() - 60.0).abs() < 1e-9);

        // The same pixel size in degrees is a very different ground distance.
        let geo = parse(
            r#"{"driverShortName": "GTiff", "size": [10, 10],
                "geoTransform": [106.0, 0.0005, 0.0, -5.4, 0.0, -0.0005],
                "coordinateSystem": {"wkt": "GEOGCS[\"WGS 84\",AUTHORITY[\"EPSG\",\"4326\"]]"},
                "bands": [{"band": 1, "type": "Byte"}]}"#,
        );
        assert_eq!(geo.crs.as_ref().unwrap().code, "EPSG:4326");
        let m = geo.resolution_meters().unwrap();
        assert!(
            (m - 55.66).abs() < 1.0,
            "0.0005 degrees is about 56 m, got {m}"
        );
    }

    #[test]
    fn authority_extraction_handles_both_wkt_dialects() {
        assert_eq!(
            last_authority_code(r#"PROJCS["x",AUTHORITY["EPSG","32748"]]"#),
            Some(32748)
        );
        assert_eq!(
            last_authority_code(r#"PROJCRS["x",ID["EPSG",3857]]"#),
            Some(3857)
        );
        assert_eq!(last_authority_code("LOCAL_CS[\"none\"]"), None);
    }

    #[test]
    fn summary_mentions_size_bands_and_crs() {
        let info = sample();
        let s = info.summary();
        assert!(s.contains("1830 × 1830"));
        assert!(s.contains("4 bands"));
        assert!(s.contains("EPSG:32748"));
    }
}
