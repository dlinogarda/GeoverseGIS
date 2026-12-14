//! Landsat Collection 1/2 metadata (`*_MTL.txt` and `*_MTL.xml`).
//!
//! The ODL text form is a flat `KEY = VALUE` list wrapped in `GROUP` /
//! `END_GROUP` blocks. GeoverseGIS reads it for two reasons: to show the scene's
//! provenance, and to pick up the per-band rescaling coefficients, without
//! which a spectral index computed from raw DNs is physically meaningless.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Per-band radiometric rescaling, as published in the MTL.
///
/// Landsat distributes quantised integers. Reflectance is
/// `MULT * DN + ADD`, then divided by `cos(solar zenith)` for the
/// sun-angle correction. Skipping this step is the single most common
/// error in home-grown Landsat index code: the resulting NDVI is not
/// wrong-looking, just wrong.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BandRescale {
    pub reflectance_mult: Option<f64>,
    pub reflectance_add: Option<f64>,
    pub radiance_mult: Option<f64>,
    pub radiance_add: Option<f64>,
}

impl BandRescale {
    pub fn has_reflectance(&self) -> bool {
        self.reflectance_mult.is_some() && self.reflectance_add.is_some()
    }
}

/// Thermal constants for brightness-temperature conversion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThermalConstants {
    pub k1: f64,
    pub k2: f64,
}

/// A parsed Landsat scene.
#[derive(Clone, Debug, Default)]
pub struct LandsatScene {
    pub scene_id: Option<String>,
    pub product_id: Option<String>,
    pub spacecraft: Option<String>,
    pub sensor: Option<String>,
    pub collection_number: Option<String>,
    pub collection_category: Option<String>,
    pub processing_level: Option<String>,
    pub wrs_path: Option<u32>,
    pub wrs_row: Option<u32>,
    pub acquisition_date: Option<String>,
    pub scene_center_time: Option<String>,
    pub cloud_cover: Option<f64>,
    pub cloud_cover_land: Option<f64>,
    pub sun_elevation: Option<f64>,
    pub sun_azimuth: Option<f64>,
    pub earth_sun_distance: Option<f64>,
    pub map_projection: Option<String>,
    pub utm_zone: Option<u8>,
    pub datum: Option<String>,
    /// Corner coordinates in degrees: (lon, lat) for UL, UR, LL, LR.
    pub corners_lon_lat: Vec<(f64, f64)>,
    /// Band number to rescaling coefficients.
    pub rescale: BTreeMap<u32, BandRescale>,
    /// Band number to thermal constants.
    pub thermal: BTreeMap<u32, ThermalConstants>,
    /// Band number to the GeoTIFF file named in the metadata.
    pub band_files: BTreeMap<u32, String>,
    /// Every key/value pair, for the full-metadata view.
    pub raw: BTreeMap<String, String>,
}

impl LandsatScene {
    /// Solar zenith angle in degrees, derived from the sun elevation.
    pub fn sun_zenith(&self) -> Option<f64> {
        self.sun_elevation.map(|e| 90.0 - e)
    }

    /// The sun-angle divisor applied to reflectance.
    pub fn sun_correction(&self) -> Option<f64> {
        let z = self.sun_zenith()?.to_radians().cos();
        (z > 1e-6).then_some(z)
    }

    /// A one-line description for the layer list.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(s) = &self.spacecraft {
            parts.push(s.replace('_', " "));
        }
        if let (Some(p), Some(r)) = (self.wrs_path, self.wrs_row) {
            parts.push(format!("path {p} row {r}"));
        }
        if let Some(d) = &self.acquisition_date {
            parts.push(d.clone());
        }
        if let Some(c) = self.cloud_cover {
            parts.push(format!("{c:.0}% cloud"));
        }
        if parts.is_empty() {
            "Landsat scene".into()
        } else {
            parts.join(" · ")
        }
    }

    /// Absolute path to a band's image, resolved against the MTL's directory.
    pub fn band_path(&self, band: u32, mtl_dir: &Path) -> Option<PathBuf> {
        self.band_files.get(&band).map(|f| mtl_dir.join(f))
    }

    /// The band numbers normally used for a given index on this sensor.
    ///
    /// Landsat 8/9 OLI shifted every band number by one relative to the
    /// TM/ETM+ series, which is why band maps copied between missions
    /// silently compute the wrong index.
    pub fn index_bands(&self, index: &str) -> Option<(u32, u32)> {
        let oli = matches!(
            self.spacecraft.as_deref().map(|s| s.to_ascii_uppercase()),
            Some(ref s) if s.contains("LANDSAT_8") || s.contains("LANDSAT_9")
        ) || matches!(self.sensor.as_deref(), Some("OLI_TIRS") | Some("OLI"));

        Some(match (index.to_ascii_uppercase().as_str(), oli) {
            // (red/SWIR-ish, NIR) ordering matches the index formula below.
            ("NDVI", true) => (4, 5),
            ("NDVI", false) => (3, 4),
            ("NDWI", true) => (3, 5),
            ("NDWI", false) => (2, 4),
            ("NDBI", true) => (5, 6),
            ("NDBI", false) => (4, 5),
            ("NBR", true) => (7, 5),
            ("NBR", false) => (7, 4),
            _ => return None,
        })
    }
}

/// Is this path a Landsat metadata file?
pub fn is_mtl(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_uppercase())
        .unwrap_or_default();
    name.ends_with("_MTL.TXT") || name.ends_with("_MTL.XML") || name == "MTL.TXT"
}

/// Find the MTL that accompanies a Landsat band image, if there is one.
pub fn sidecar_for(image: &Path) -> Option<PathBuf> {
    let dir = image.parent()?;
    let stem = image.file_stem()?.to_string_lossy().to_string();
    // LC08_L2SP_120065_20240101_20240110_02_T1_SR_B4 -> strip the band suffix.
    let base = stem
        .rsplit_once("_B")
        .map(|(head, _)| head.to_string())
        .unwrap_or(stem);
    let base = base
        .strip_suffix("_SR")
        .or_else(|| base.strip_suffix("_ST"))
        .unwrap_or(&base)
        .to_string();
    for suffix in ["_MTL.txt", "_MTL.TXT", "_MTL.xml", "_MTL.XML"] {
        let candidate = dir.join(format!("{base}{suffix}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Parse an MTL file, text or XML.
pub fn parse(text: &str) -> LandsatScene {
    let trimmed = text.trim_start();
    if trimmed.starts_with('<') {
        parse_xml(text)
    } else {
        parse_odl(text)
    }
}

/// Parse the ODL `KEY = VALUE` form.
fn parse_odl(text: &str) -> LandsatScene {
    let mut raw = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line == "END" {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_uppercase();
        if key == "GROUP" || key == "END_GROUP" {
            continue;
        }
        let value = value.trim().trim_matches('"').trim().to_string();
        if !value.is_empty() {
            raw.insert(key, value);
        }
    }
    from_pairs(raw)
}

/// Parse the XML form, which carries the same keys as element names.
fn parse_xml(text: &str) -> LandsatScene {
    let mut raw = BTreeMap::new();
    super::xml::for_each_element(text, |e| {
        if !e.text.is_empty() && !e.text.contains('<') {
            raw.entry(e.name.to_ascii_uppercase())
                .or_insert_with(|| e.text.clone());
        }
    });
    from_pairs(raw)
}

fn from_pairs(raw: BTreeMap<String, String>) -> LandsatScene {
    let s = |k: &str| raw.get(k).cloned();
    let f = |k: &str| raw.get(k).and_then(|v| v.parse::<f64>().ok());
    let u = |k: &str| raw.get(k).and_then(|v| v.parse::<u32>().ok());

    let mut scene = LandsatScene {
        scene_id: s("LANDSAT_SCENE_ID"),
        product_id: s("LANDSAT_PRODUCT_ID"),
        spacecraft: s("SPACECRAFT_ID"),
        sensor: s("SENSOR_ID"),
        collection_number: s("COLLECTION_NUMBER"),
        collection_category: s("COLLECTION_CATEGORY"),
        processing_level: s("PROCESSING_LEVEL").or_else(|| s("DATA_TYPE")),
        wrs_path: u("WRS_PATH"),
        wrs_row: u("WRS_ROW"),
        acquisition_date: s("DATE_ACQUIRED").or_else(|| s("ACQUISITION_DATE")),
        scene_center_time: s("SCENE_CENTER_TIME"),
        cloud_cover: f("CLOUD_COVER"),
        cloud_cover_land: f("CLOUD_COVER_LAND"),
        sun_elevation: f("SUN_ELEVATION"),
        sun_azimuth: f("SUN_AZIMUTH"),
        earth_sun_distance: f("EARTH_SUN_DISTANCE"),
        map_projection: s("MAP_PROJECTION"),
        utm_zone: u("UTM_ZONE").and_then(|z| u8::try_from(z).ok()),
        datum: s("DATUM"),
        corners_lon_lat: Vec::new(),
        rescale: BTreeMap::new(),
        thermal: BTreeMap::new(),
        band_files: BTreeMap::new(),
        raw: BTreeMap::new(),
    };

    for (corner_lat, corner_lon) in [
        ("CORNER_UL_LAT_PRODUCT", "CORNER_UL_LON_PRODUCT"),
        ("CORNER_UR_LAT_PRODUCT", "CORNER_UR_LON_PRODUCT"),
        ("CORNER_LL_LAT_PRODUCT", "CORNER_LL_LON_PRODUCT"),
        ("CORNER_LR_LAT_PRODUCT", "CORNER_LR_LON_PRODUCT"),
    ] {
        if let (Some(lat), Some(lon)) = (f(corner_lat), f(corner_lon)) {
            scene.corners_lon_lat.push((lon, lat));
        }
    }

    for (key, value) in &raw {
        if let Some(band) = suffix_band(key, "REFLECTANCE_MULT_BAND_") {
            if let Ok(v) = value.parse() {
                scene.rescale.entry(band).or_default().reflectance_mult = Some(v);
            }
        } else if let Some(band) = suffix_band(key, "REFLECTANCE_ADD_BAND_") {
            if let Ok(v) = value.parse() {
                scene.rescale.entry(band).or_default().reflectance_add = Some(v);
            }
        } else if let Some(band) = suffix_band(key, "RADIANCE_MULT_BAND_") {
            if let Ok(v) = value.parse() {
                scene.rescale.entry(band).or_default().radiance_mult = Some(v);
            }
        } else if let Some(band) = suffix_band(key, "RADIANCE_ADD_BAND_") {
            if let Ok(v) = value.parse() {
                scene.rescale.entry(band).or_default().radiance_add = Some(v);
            }
        } else if let Some(band) = suffix_band(key, "FILE_NAME_BAND_") {
            scene.band_files.insert(band, value.clone());
        }
    }

    // Thermal constants only make sense as a pair.
    for (key, value) in &raw {
        if let Some(band) = suffix_band(key, "K1_CONSTANT_BAND_") {
            let k2 = raw
                .get(&format!("K2_CONSTANT_BAND_{band}"))
                .and_then(|v| v.parse::<f64>().ok());
            if let (Ok(k1), Some(k2)) = (value.parse::<f64>(), k2) {
                scene.thermal.insert(band, ThermalConstants { k1, k2 });
            }
        }
    }

    scene.raw = raw;
    scene
}

/// `REFLECTANCE_MULT_BAND_4` -> `Some(4)`.
fn suffix_band(key: &str, prefix: &str) -> Option<u32> {
    key.strip_prefix(prefix)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An abridged but structurally faithful Landsat 9 Collection 2 Level-2
    /// MTL.
    const MTL: &str = r#"GROUP = LANDSAT_METADATA_FILE
  GROUP = PRODUCT_CONTENTS
    ORIGIN = "Image courtesy of the U.S. Geological Survey"
    LANDSAT_PRODUCT_ID = "LC09_L2SP_120065_20240115_20240117_02_T1"
    PROCESSING_LEVEL = "L2SP"
    COLLECTION_NUMBER = 02
    COLLECTION_CATEGORY = "T1"
    FILE_NAME_BAND_4 = "LC09_L2SP_120065_20240115_20240117_02_T1_SR_B4.TIF"
    FILE_NAME_BAND_5 = "LC09_L2SP_120065_20240115_20240117_02_T1_SR_B5.TIF"
    FILE_NAME_BAND_10 = "LC09_L2SP_120065_20240115_20240117_02_T1_ST_B10.TIF"
  END_GROUP = PRODUCT_CONTENTS
  GROUP = IMAGE_ATTRIBUTES
    SPACECRAFT_ID = "LANDSAT_9"
    SENSOR_ID = "OLI_TIRS"
    WRS_PATH = 120
    WRS_ROW = 65
    DATE_ACQUIRED = 2024-01-15
    SCENE_CENTER_TIME = "02:51:33.1234567Z"
    CLOUD_COVER = 12.34
    CLOUD_COVER_LAND = 9.80
    SUN_AZIMUTH = 109.45678901
    SUN_ELEVATION = 56.78901234
    EARTH_SUN_DISTANCE = 0.9836111
  END_GROUP = IMAGE_ATTRIBUTES
  GROUP = PROJECTION_ATTRIBUTES
    MAP_PROJECTION = "UTM"
    DATUM = "WGS84"
    UTM_ZONE = 48
    CORNER_UL_LAT_PRODUCT = -5.12345
    CORNER_UL_LON_PRODUCT = 106.12345
    CORNER_UR_LAT_PRODUCT = -5.13000
    CORNER_UR_LON_PRODUCT = 108.20000
    CORNER_LL_LAT_PRODUCT = -7.20000
    CORNER_LL_LON_PRODUCT = 106.10000
    CORNER_LR_LAT_PRODUCT = -7.21000
    CORNER_LR_LON_PRODUCT = 108.22000
  END_GROUP = PROJECTION_ATTRIBUTES
  GROUP = LEVEL2_SURFACE_REFLECTANCE_PARAMETERS
    REFLECTANCE_MULT_BAND_4 = 2.75e-05
    REFLECTANCE_ADD_BAND_4 = -0.2
    REFLECTANCE_MULT_BAND_5 = 2.75e-05
    REFLECTANCE_ADD_BAND_5 = -0.2
  END_GROUP = LEVEL2_SURFACE_REFLECTANCE_PARAMETERS
  GROUP = LEVEL1_THERMAL_CONSTANTS
    K1_CONSTANT_BAND_10 = 799.0284
    K2_CONSTANT_BAND_10 = 1329.2405
  END_GROUP = LEVEL1_THERMAL_CONSTANTS
END_GROUP = LANDSAT_METADATA_FILE
END"#;

    #[test]
    fn reads_scene_identity() {
        let s = parse(MTL);
        assert_eq!(
            s.product_id.as_deref(),
            Some("LC09_L2SP_120065_20240115_20240117_02_T1")
        );
        assert_eq!(s.spacecraft.as_deref(), Some("LANDSAT_9"));
        assert_eq!(s.sensor.as_deref(), Some("OLI_TIRS"));
        assert_eq!(s.wrs_path, Some(120));
        assert_eq!(s.wrs_row, Some(65));
        assert_eq!(s.acquisition_date.as_deref(), Some("2024-01-15"));
        assert_eq!(s.collection_category.as_deref(), Some("T1"));
        assert_eq!(s.utm_zone, Some(48));
    }

    #[test]
    fn strips_quotes_but_keeps_inner_punctuation() {
        let s = parse(MTL);
        assert_eq!(s.scene_center_time.as_deref(), Some("02:51:33.1234567Z"));
        assert!(!s.product_id.as_deref().unwrap().contains('"'));
    }

    #[test]
    fn reads_angles_and_cloud_cover() {
        let s = parse(MTL);
        assert!((s.cloud_cover.unwrap() - 12.34).abs() < 1e-9);
        assert!((s.cloud_cover_land.unwrap() - 9.80).abs() < 1e-9);
        assert!((s.sun_elevation.unwrap() - 56.789_012_34).abs() < 1e-9);
        assert!((s.sun_zenith().unwrap() - 33.210_987_66).abs() < 1e-9);
        let corr = s.sun_correction().unwrap();
        assert!((corr - 33.210_987_66_f64.to_radians().cos()).abs() < 1e-12);
    }

    #[test]
    fn reads_rescaling_including_scientific_notation() {
        let s = parse(MTL);
        let b4 = s.rescale.get(&4).expect("band 4 rescale");
        assert!((b4.reflectance_mult.unwrap() - 2.75e-05).abs() < 1e-12);
        assert!((b4.reflectance_add.unwrap() + 0.2).abs() < 1e-12);
        assert!(b4.has_reflectance());
        assert!(s.rescale.get(&5).unwrap().has_reflectance());
        // Band 10 is thermal and has no reflectance coefficients.
        assert!(!s
            .rescale
            .get(&10)
            .copied()
            .unwrap_or_default()
            .has_reflectance());
    }

    #[test]
    fn applying_rescaling_gives_physical_reflectance() {
        // The point of parsing these at all: a DN of 10000 is 0.075
        // reflectance, not 10000.
        let s = parse(MTL);
        let b = s.rescale[&4];
        let refl = b.reflectance_mult.unwrap() * 10_000.0 + b.reflectance_add.unwrap();
        assert!((refl - 0.075).abs() < 1e-9, "got {refl}");
        assert!((0.0..=1.0).contains(&refl));
    }

    #[test]
    fn reads_thermal_constants_only_as_pairs() {
        let s = parse(MTL);
        let t = s.thermal.get(&10).expect("band 10 thermal");
        assert!((t.k1 - 799.0284).abs() < 1e-6);
        assert!((t.k2 - 1329.2405).abs() < 1e-6);
        assert!(s.thermal.get(&4).is_none());

        // A K1 with no matching K2 must not produce a half-filled entry.
        let partial = parse("K1_CONSTANT_BAND_11 = 480.8883\n");
        assert!(partial.thermal.is_empty());
    }

    #[test]
    fn reads_band_files_and_resolves_paths() {
        let s = parse(MTL);
        assert_eq!(s.band_files.len(), 3);
        let p = s.band_path(5, Path::new("/data/LC09")).unwrap();
        assert!(p.ends_with("LC09_L2SP_120065_20240115_20240117_02_T1_SR_B5.TIF"));
        assert_eq!(p.parent().unwrap(), Path::new("/data/LC09"));
        assert!(s.band_path(99, Path::new("/data")).is_none());
    }

    #[test]
    fn reads_corner_coordinates_in_lon_lat_order() {
        let s = parse(MTL);
        assert_eq!(s.corners_lon_lat.len(), 4);
        let (lon, lat) = s.corners_lon_lat[0];
        assert!((lon - 106.12345).abs() < 1e-9, "longitude first");
        assert!((lat + 5.12345).abs() < 1e-9);
    }

    #[test]
    fn band_numbering_differs_between_oli_and_tm() {
        let oli = parse(MTL);
        assert_eq!(oli.index_bands("NDVI"), Some((4, 5)));
        assert_eq!(oli.index_bands("NDWI"), Some((3, 5)));
        assert_eq!(oli.index_bands("NDBI"), Some((5, 6)));

        let etm = parse("SPACECRAFT_ID = \"LANDSAT_7\"\nSENSOR_ID = \"ETM\"\n");
        assert_eq!(
            etm.index_bands("NDVI"),
            Some((3, 4)),
            "TM/ETM+ red and NIR are bands 3 and 4, not 4 and 5"
        );
        assert_eq!(oli.index_bands("NOT_AN_INDEX"), None);
    }

    #[test]
    fn summary_is_human_readable() {
        let s = parse(MTL);
        let text = s.summary();
        assert!(text.contains("LANDSAT 9"));
        assert!(text.contains("path 120 row 65"));
        assert!(text.contains("2024-01-15"));
        assert!(text.contains("12% cloud"));
    }

    #[test]
    fn empty_and_garbage_input_do_not_panic() {
        for text in ["", "   ", "no equals signs here", "=\n=\n="] {
            let s = parse(text);
            assert!(s.product_id.is_none());
            assert_eq!(s.summary(), "Landsat scene");
        }
    }

    #[test]
    fn xml_form_yields_the_same_fields() {
        let xml = r#"<?xml version="1.0"?>
        <LANDSAT_METADATA_FILE>
          <PRODUCT_CONTENTS>
            <LANDSAT_PRODUCT_ID>LC08_L1TP_117065_20200101_20200101_02_T1</LANDSAT_PRODUCT_ID>
          </PRODUCT_CONTENTS>
          <IMAGE_ATTRIBUTES>
            <SPACECRAFT_ID>LANDSAT_8</SPACECRAFT_ID>
            <SENSOR_ID>OLI_TIRS</SENSOR_ID>
            <WRS_PATH>117</WRS_PATH>
            <WRS_ROW>65</WRS_ROW>
            <CLOUD_COVER>3.21</CLOUD_COVER>
            <SUN_ELEVATION>55.5</SUN_ELEVATION>
          </IMAGE_ATTRIBUTES>
          <LEVEL1_RADIOMETRIC_RESCALING>
            <REFLECTANCE_MULT_BAND_4>2.0000E-05</REFLECTANCE_MULT_BAND_4>
            <REFLECTANCE_ADD_BAND_4>-0.100000</REFLECTANCE_ADD_BAND_4>
          </LEVEL1_RADIOMETRIC_RESCALING>
        </LANDSAT_METADATA_FILE>"#;
        let s = parse(xml);
        assert_eq!(s.spacecraft.as_deref(), Some("LANDSAT_8"));
        assert_eq!(s.wrs_path, Some(117));
        assert!((s.cloud_cover.unwrap() - 3.21).abs() < 1e-9);
        assert!((s.rescale[&4].reflectance_mult.unwrap() - 2.0e-05).abs() < 1e-12);
        assert_eq!(s.index_bands("NDVI"), Some((4, 5)));
    }

    #[test]
    fn recognises_mtl_filenames() {
        assert!(is_mtl(Path::new("/d/LC09_..._MTL.txt")));
        assert!(is_mtl(Path::new("/d/LC09_..._MTL.TXT")));
        assert!(is_mtl(Path::new("/d/LC09_..._MTL.xml")));
        assert!(!is_mtl(Path::new("/d/LC09_..._B4.TIF")));
        assert!(!is_mtl(Path::new("/d/MTD_MSIL2A.xml")));
    }
}
