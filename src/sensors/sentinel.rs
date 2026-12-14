//! Sentinel-2 MSI product metadata (`MTD_MSIL1C.xml`, `MTD_MSIL2A.xml`).
//!
//! The reason this module exists rather than a few `gdalinfo` greps: since
//! Processing Baseline 04.00, deployed on 25 January 2022, Sentinel-2 L1C and
//! L2A products carry a band-dependent radiometric offset, initially -1000
//! for every band. Reflectance is
//!
//! ```text
//! rho = (DN + ADD_OFFSET) / QUANTIFICATION_VALUE
//! ```
//!
//! Pipelines written before that change divide by 10000 and ignore the
//! offset. The resulting NDVI is not obviously broken — it is still bounded,
//! still green over vegetation — it is just biased, by an amount that varies
//! with surface brightness. Comparing a 2021 scene with a 2023 scene then
//! produces a change signal that is pure artefact.
//!
//! Crucially the offset must be keyed off `PROCESSING_BASELINE`, not the
//! acquisition date: ESA's Collection-1 reprocessing reissued older
//! acquisitions under baseline 05.00, so a 2017 scene downloaded today very
//! likely carries the offset too.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::xml;

/// Processing level of a Sentinel-2 product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    L1C,
    L2A,
    Other,
}

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::L1C => "Level-1C (TOA)",
            Level::L2A => "Level-2A (BOA)",
            Level::Other => "Unknown level",
        }
    }
}

/// Radiometric conversion for one band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandRadiometry {
    /// Band index as used in the metadata (0-based: 0 = B01).
    pub band_id: u32,
    /// Additive offset in digital counts; zero before baseline 04.00.
    pub add_offset: f64,
    /// Divisor converting offset DNs to reflectance.
    pub quantification: f64,
}

impl BandRadiometry {
    /// Convert a digital number to reflectance.
    pub fn to_reflectance(&self, dn: f64) -> f64 {
        (dn + self.add_offset) / self.quantification
    }
}

/// A parsed Sentinel-2 user product.
#[derive(Clone, Debug, Default)]
pub struct SentinelProduct {
    pub product_uri: Option<String>,
    pub product_type: Option<String>,
    pub level: Option<Level>,
    pub processing_baseline: Option<String>,
    pub spacecraft: Option<String>,
    pub datatake_type: Option<String>,
    pub sensing_orbit: Option<u32>,
    pub sensing_orbit_direction: Option<String>,
    pub generation_time: Option<String>,
    pub datatake_sensing_start: Option<String>,
    pub cloud_cover: Option<f64>,
    pub quantification: Option<f64>,
    /// Band index (0-based) to additive offset.
    pub add_offsets: BTreeMap<u32, f64>,
    pub mean_sun_zenith: Option<f64>,
    pub mean_sun_azimuth: Option<f64>,
    /// Tile IDs referenced by the product, e.g. `T48MXU`.
    pub tiles: Vec<String>,
    /// Band names present, e.g. `B04`.
    pub bands: Vec<String>,
    pub nodata_value: Option<f64>,
    pub saturated_value: Option<f64>,
    pub raw: BTreeMap<String, String>,
}

impl SentinelProduct {
    /// Is this product affected by the baseline 04.00 radiometric offset?
    ///
    /// True when the metadata actually carries a non-zero offset, which is
    /// the only trustworthy signal. The baseline number alone is a fallback.
    pub fn has_radiometric_offset(&self) -> bool {
        self.add_offsets.values().any(|v| *v != 0.0)
    }

    /// Baseline as a comparable number: "04.00" becomes 4.0.
    pub fn baseline_number(&self) -> Option<f64> {
        self.processing_baseline.as_ref()?.trim().parse().ok()
    }

    /// Radiometry for a band given its 0-based metadata index.
    ///
    /// Falls back to the product-wide quantification value and a zero offset,
    /// which is correct for pre-04.00 products.
    pub fn radiometry(&self, band_id: u32) -> BandRadiometry {
        BandRadiometry {
            band_id,
            add_offset: self.add_offsets.get(&band_id).copied().unwrap_or(0.0),
            quantification: self.quantification.unwrap_or(10_000.0),
        }
    }

    /// Radiometry for a band named `B04`, `B8A`, and so on.
    pub fn radiometry_for_name(&self, name: &str) -> Option<BandRadiometry> {
        Some(self.radiometry(band_name_to_id(name)?))
    }

    /// A warning to surface in the UI when the offset would otherwise be
    /// applied silently or forgotten.
    pub fn radiometry_note(&self) -> Option<String> {
        if !self.has_radiometric_offset() {
            return None;
        }
        let offset = self.add_offsets.values().next().copied().unwrap_or(0.0);
        Some(format!(
            "Processing baseline {} applies a radiometric offset of {:+.0} DN. \
             Reflectance is (DN {:+.0}) / {:.0}; GeoverseGIS applies this automatically \
             in spectral indices.",
            self.processing_baseline.as_deref().unwrap_or("≥ 04.00"),
            offset,
            offset,
            self.quantification.unwrap_or(10_000.0),
        ))
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(s) = &self.spacecraft {
            parts.push(s.clone());
        }
        if let Some(l) = self.level {
            parts.push(l.as_str().to_string());
        }
        if let Some(t) = self.tiles.first() {
            parts.push(t.clone());
        }
        if let Some(d) = &self.datatake_sensing_start {
            parts.push(d.chars().take(10).collect());
        }
        if let Some(c) = self.cloud_cover {
            parts.push(format!("{c:.0}% cloud"));
        }
        if parts.is_empty() {
            "Sentinel-2 product".into()
        } else {
            parts.join(" · ")
        }
    }

    /// The bands normally used for an index on MSI.
    ///
    /// Returned as the pair the normalised-difference formula expects:
    /// `(subtrahend, minuend)` so the index is `(b - a) / (b + a)`.
    pub fn index_bands(index: &str) -> Option<(&'static str, &'static str)> {
        Some(match index.to_ascii_uppercase().as_str() {
            "NDVI" => ("B04", "B08"),
            "NDWI" => ("B08", "B03"),
            "NDMI" | "NDWI_GAO" => ("B11", "B08"),
            "NDBI" => ("B08", "B11"),
            "NBR" => ("B12", "B08"),
            "NDSI" => ("B11", "B03"),
            _ => return None,
        })
    }
}

/// `B04` -> 3, `B8A` -> 8, `B12` -> 12.
///
/// Sentinel-2's band list runs B01, B02 … B08, B8A, B09 … B12, so the
/// 0-based metadata index is *not* simply the band number minus one past
/// B8A. Getting this wrong picks up the wrong offset for the SWIR bands.
pub fn band_name_to_id(name: &str) -> Option<u32> {
    const ORDER: [&str; 13] = [
        "B01", "B02", "B03", "B04", "B05", "B06", "B07", "B08", "B8A", "B09", "B10", "B11", "B12",
    ];
    let upper = name.trim().to_ascii_uppercase();
    let upper = match upper.len() {
        2 => format!("B0{}", &upper[1..]),
        _ => upper,
    };
    ORDER.iter().position(|b| *b == upper).map(|i| i as u32)
}

/// Inverse of [`band_name_to_id`].
pub fn band_id_to_name(id: u32) -> Option<&'static str> {
    const ORDER: [&str; 13] = [
        "B01", "B02", "B03", "B04", "B05", "B06", "B07", "B08", "B8A", "B09", "B10", "B11", "B12",
    ];
    ORDER.get(id as usize).copied()
}

/// Native ground sample distance of a band, in metres.
pub fn band_resolution(name: &str) -> Option<u32> {
    Some(match band_name_to_id(name)? {
        1..=3 | 7 => 10, // B02, B03, B04, B08
        4..=6 | 8 | 11 | 12 => 20,
        0 | 9 | 10 => 60,
        _ => return None,
    })
}

/// Is this a Sentinel-2 user-product metadata file?
pub fn is_product_metadata(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_uppercase())
        .unwrap_or_default();
    name.starts_with("MTD_MSIL") && name.ends_with(".XML")
}

/// Is this a `.SAFE` product directory?
pub fn is_safe_dir(path: &Path) -> bool {
    path.to_string_lossy()
        .to_ascii_uppercase()
        .ends_with(".SAFE")
}

/// The product metadata inside a `.SAFE` directory.
pub fn metadata_in_safe(safe_dir: &Path) -> Option<PathBuf> {
    for name in ["MTD_MSIL2A.xml", "MTD_MSIL1C.xml"] {
        let p = safe_dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    std::fs::read_dir(safe_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| is_product_metadata(p))
}

/// Parse product metadata XML.
pub fn parse(xml_text: &str) -> SentinelProduct {
    let mut p = SentinelProduct::default();
    let mut raw: BTreeMap<String, String> = BTreeMap::new();

    xml::for_each_element(xml_text, |e| {
        // Record scalar leaves for the full-metadata view.
        if !e.text.is_empty() && e.text.len() < 512 {
            raw.entry(e.name.clone()).or_insert_with(|| e.text.clone());
        }

        match e.name.as_str() {
            "PRODUCT_URI" | "PRODUCT_URI_2A" => {
                p.product_uri.get_or_insert_with(|| e.text.clone());
            }
            "PRODUCT_TYPE" => {
                p.product_type.get_or_insert_with(|| e.text.clone());
                let up = e.text.to_ascii_uppercase();
                p.level.get_or_insert(if up.contains("2A") {
                    Level::L2A
                } else if up.contains("1C") {
                    Level::L1C
                } else {
                    Level::Other
                });
            }
            "PROCESSING_BASELINE" => {
                p.processing_baseline.get_or_insert_with(|| e.text.clone());
            }
            "SPACECRAFT_NAME" => {
                p.spacecraft.get_or_insert_with(|| e.text.clone());
            }
            "DATATAKE_TYPE" => {
                p.datatake_type.get_or_insert_with(|| e.text.clone());
            }
            "SENSING_ORBIT_NUMBER" => {
                p.sensing_orbit = p.sensing_orbit.or_else(|| e.text.trim().parse().ok());
            }
            "SENSING_ORBIT_DIRECTION" => {
                p.sensing_orbit_direction
                    .get_or_insert_with(|| e.text.clone());
            }
            "GENERATION_TIME" => {
                p.generation_time.get_or_insert_with(|| e.text.clone());
            }
            "DATATAKE_SENSING_START" | "PRODUCT_START_TIME" => {
                p.datatake_sensing_start
                    .get_or_insert_with(|| e.text.clone());
            }
            "Cloud_Coverage_Assessment" | "CLOUDY_PIXEL_PERCENTAGE" => {
                p.cloud_cover = p.cloud_cover.or_else(|| e.text.trim().parse().ok());
            }
            "QUANTIFICATION_VALUE" | "BOA_QUANTIFICATION_VALUE" => {
                p.quantification = p.quantification.or_else(|| e.text.trim().parse().ok());
            }
            // Both L1C (RADIO_ADD_OFFSET) and L2A (BOA_ADD_OFFSET) forms.
            "BOA_ADD_OFFSET" | "RADIO_ADD_OFFSET" => {
                if let (Some(id), Ok(v)) = (
                    e.attr("band_id").and_then(|s| s.trim().parse::<u32>().ok()),
                    e.text.trim().parse::<f64>(),
                ) {
                    p.add_offsets.insert(id, v);
                }
            }
            "SPECIAL_VALUE_TEXT" => { /* paired with INDEX below */ }
            "IMAGE_FILE" | "IMAGE_FILE_2A" => {
                if let Some(band) = band_from_image_path(&e.text) {
                    if !p.bands.contains(&band) {
                        p.bands.push(band);
                    }
                }
                if let Some(tile) = tile_from_image_path(&e.text) {
                    if !p.tiles.contains(&tile) {
                        p.tiles.push(tile);
                    }
                }
            }
            "Granule" | "Granules" => {
                if let Some(id) = e.attr("granuleIdentifier") {
                    if let Some(tile) = tile_from_granule_id(id) {
                        if !p.tiles.contains(&tile) {
                            p.tiles.push(tile);
                        }
                    }
                }
            }
            "ZENITH_ANGLE" if e.path.contains("Mean_Sun_Angle") => {
                p.mean_sun_zenith = p.mean_sun_zenith.or_else(|| e.text.trim().parse().ok());
            }
            "AZIMUTH_ANGLE" if e.path.contains("Mean_Sun_Angle") => {
                p.mean_sun_azimuth = p.mean_sun_azimuth.or_else(|| e.text.trim().parse().ok());
            }
            _ => {}
        }
    });

    // NODATA / SATURATED are given as <SPECIAL_VALUE_TEXT>/<SPECIAL_VALUE_INDEX>
    // sibling pairs, so they need a second pass over the pair structure.
    let texts = xml::find_all(xml_text, "SPECIAL_VALUE_TEXT");
    let indices = xml::find_all(xml_text, "SPECIAL_VALUE_INDEX");
    for (t, i) in texts.iter().zip(indices.iter()) {
        let value: Option<f64> = i.text.trim().parse().ok();
        match t.text.to_ascii_uppercase().as_str() {
            "NODATA" => p.nodata_value = value,
            "SATURATED" => p.saturated_value = value,
            _ => {}
        }
    }

    // Derive the level from the URI when PRODUCT_TYPE was absent.
    if p.level.is_none() {
        let uri = p
            .product_uri
            .clone()
            .unwrap_or_default()
            .to_ascii_uppercase();
        p.level = Some(if uri.contains("MSIL2A") {
            Level::L2A
        } else if uri.contains("MSIL1C") {
            Level::L1C
        } else {
            Level::Other
        });
    }

    p.bands.sort();
    p.tiles.sort();
    p.raw = raw;
    p
}

/// `GRANULE/L2A_T48MXU_.../IMG_DATA/R10m/T48MXU_20240115T030000_B04_10m` -> `B04`.
fn band_from_image_path(path: &str) -> Option<String> {
    let file = path.rsplit('/').next()?;
    file.split('_')
        .find(|part| {
            let u = part.to_ascii_uppercase();
            u.len() == 3 && u.starts_with('B') && band_name_to_id(&u).is_some()
        })
        .map(|s| s.to_ascii_uppercase())
}

/// Pull the `Tnnccc` MGRS tile out of an image path.
fn tile_from_image_path(path: &str) -> Option<String> {
    path.split(['/', '_'])
        .find(|part| is_tile_id(part))
        .map(|s| s.to_ascii_uppercase())
}

/// `L2A_T48MXU_A044089_20240115T030000` -> `T48MXU`.
fn tile_from_granule_id(id: &str) -> Option<String> {
    id.split('_')
        .find(|part| is_tile_id(part))
        .map(|s| s.to_ascii_uppercase())
}

/// An MGRS tile id as Sentinel-2 writes it: `T` + 2 digits + 3 letters.
fn is_tile_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 6
        && (b[0] == b'T' || b[0] == b't')
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3..6].iter().all(|c| c.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Abridged but structurally faithful L2A product metadata under
    /// baseline 05.00 (the Collection-1 reprocessing baseline).
    const L2A: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<n1:Level-2A_User_Product xmlns:n1="https://psd-14.sentinel2.eo.esa.int/PSD/User_Product_Level-2A.xsd">
  <n1:General_Info>
    <Product_Info>
      <PRODUCT_START_TIME>2024-01-15T03:00:00.024Z</PRODUCT_START_TIME>
      <PRODUCT_URI>S2A_MSIL2A_20240115T030000_N0500_R075_T48MXU_20240115T054321.SAFE</PRODUCT_URI>
      <PROCESSING_LEVEL>Level-2A</PROCESSING_LEVEL>
      <PRODUCT_TYPE>S2MSI2A</PRODUCT_TYPE>
      <PROCESSING_BASELINE>05.00</PROCESSING_BASELINE>
      <GENERATION_TIME>2024-01-15T05:43:21.000000Z</GENERATION_TIME>
      <Datatake datatakeIdentifier="GS2A_20240115T030000_044089_N05.00">
        <SPACECRAFT_NAME>Sentinel-2A</SPACECRAFT_NAME>
        <DATATAKE_TYPE>INS-NOBS</DATATAKE_TYPE>
        <DATATAKE_SENSING_START>2024-01-15T03:00:00.024Z</DATATAKE_SENSING_START>
        <SENSING_ORBIT_NUMBER>75</SENSING_ORBIT_NUMBER>
        <SENSING_ORBIT_DIRECTION>DESCENDING</SENSING_ORBIT_DIRECTION>
      </Datatake>
      <Product_Organisation>
        <Granule_List>
          <Granule granuleIdentifier="L2A_T48MXU_A044089_20240115T030000" imageFormat="JPEG2000">
            <IMAGE_FILE>GRANULE/L2A_T48MXU_A044089_20240115T030000/IMG_DATA/R10m/T48MXU_20240115T030000_B04_10m</IMAGE_FILE>
            <IMAGE_FILE>GRANULE/L2A_T48MXU_A044089_20240115T030000/IMG_DATA/R10m/T48MXU_20240115T030000_B08_10m</IMAGE_FILE>
            <IMAGE_FILE>GRANULE/L2A_T48MXU_A044089_20240115T030000/IMG_DATA/R20m/T48MXU_20240115T030000_B11_20m</IMAGE_FILE>
          </Granule>
        </Granule_List>
      </Product_Organisation>
    </Product_Info>
    <Product_Image_Characteristics>
      <Special_Values>
        <SPECIAL_VALUE_TEXT>NODATA</SPECIAL_VALUE_TEXT>
        <SPECIAL_VALUE_INDEX>0</SPECIAL_VALUE_INDEX>
      </Special_Values>
      <Special_Values>
        <SPECIAL_VALUE_TEXT>SATURATED</SPECIAL_VALUE_TEXT>
        <SPECIAL_VALUE_INDEX>65535</SPECIAL_VALUE_INDEX>
      </Special_Values>
      <QUANTIFICATION_VALUES_LIST>
        <BOA_QUANTIFICATION_VALUE unit="none">10000</BOA_QUANTIFICATION_VALUE>
      </QUANTIFICATION_VALUES_LIST>
      <BOA_ADD_OFFSET_VALUES_LIST>
        <BOA_ADD_OFFSET band_id="0">-1000</BOA_ADD_OFFSET>
        <BOA_ADD_OFFSET band_id="3">-1000</BOA_ADD_OFFSET>
        <BOA_ADD_OFFSET band_id="7">-1000</BOA_ADD_OFFSET>
        <BOA_ADD_OFFSET band_id="11">-1000</BOA_ADD_OFFSET>
      </BOA_ADD_OFFSET_VALUES_LIST>
    </Product_Image_Characteristics>
  </n1:General_Info>
  <n1:Quality_Indicators_Info>
    <Cloud_Coverage_Assessment>7.42</Cloud_Coverage_Assessment>
  </n1:Quality_Indicators_Info>
  <n1:Geometric_Info>
    <Tile_Angles>
      <Mean_Sun_Angle>
        <ZENITH_ANGLE unit="deg">27.1234</ZENITH_ANGLE>
        <AZIMUTH_ANGLE unit="deg">103.4567</AZIMUTH_ANGLE>
      </Mean_Sun_Angle>
    </Tile_Angles>
  </n1:Geometric_Info>
</n1:Level-2A_User_Product>"#;

    /// A pre-04.00 product: no offset list at all.
    const L1C_OLD: &str = r#"<n1:Level-1C_User_Product>
      <n1:General_Info><Product_Info>
        <PRODUCT_URI>S2B_MSIL1C_20200101T030000_N0208_R075_T48MXU_20200101T054321.SAFE</PRODUCT_URI>
        <PRODUCT_TYPE>S2MSI1C</PRODUCT_TYPE>
        <PROCESSING_BASELINE>02.08</PROCESSING_BASELINE>
        <Datatake><SPACECRAFT_NAME>Sentinel-2B</SPACECRAFT_NAME></Datatake>
      </Product_Info>
      <Product_Image_Characteristics>
        <QUANTIFICATION_VALUE unit="none">10000</QUANTIFICATION_VALUE>
      </Product_Image_Characteristics></n1:General_Info>
    </n1:Level-1C_User_Product>"#;

    #[test]
    fn reads_product_identity() {
        let p = parse(L2A);
        assert_eq!(p.level, Some(Level::L2A));
        assert_eq!(p.product_type.as_deref(), Some("S2MSI2A"));
        assert_eq!(p.processing_baseline.as_deref(), Some("05.00"));
        assert_eq!(p.spacecraft.as_deref(), Some("Sentinel-2A"));
        assert_eq!(p.sensing_orbit, Some(75));
        assert_eq!(p.sensing_orbit_direction.as_deref(), Some("DESCENDING"));
        assert_eq!(p.datatake_type.as_deref(), Some("INS-NOBS"));
        assert!(p.product_uri.as_deref().unwrap().contains("T48MXU"));
    }

    #[test]
    fn reads_cloud_cover_and_sun_angles() {
        let p = parse(L2A);
        assert!((p.cloud_cover.unwrap() - 7.42).abs() < 1e-9);
        assert!((p.mean_sun_zenith.unwrap() - 27.1234).abs() < 1e-9);
        assert!((p.mean_sun_azimuth.unwrap() - 103.4567).abs() < 1e-9);
    }

    #[test]
    fn reads_special_values_as_pairs() {
        let p = parse(L2A);
        assert_eq!(p.nodata_value, Some(0.0));
        assert_eq!(p.saturated_value, Some(65535.0));
    }

    #[test]
    fn reads_tiles_and_bands_from_image_paths() {
        let p = parse(L2A);
        assert_eq!(p.tiles, vec!["T48MXU"]);
        assert_eq!(p.bands, vec!["B04", "B08", "B11"]);
    }

    // ── the radiometric offset, which is the whole point ──

    #[test]
    fn detects_the_baseline_offset() {
        let p = parse(L2A);
        assert!(p.has_radiometric_offset());
        assert_eq!(p.baseline_number(), Some(5.0));
        assert_eq!(p.quantification, Some(10_000.0));
        assert_eq!(p.add_offsets.get(&3), Some(&-1000.0), "B04 is band_id 3");
        assert_eq!(p.add_offsets.get(&7), Some(&-1000.0), "B08 is band_id 7");
    }

    #[test]
    fn offset_is_applied_to_reflectance() {
        let p = parse(L2A);
        let b04 = p.radiometry_for_name("B04").unwrap();
        // A DN of 2000 is 0.10 reflectance with the offset, 0.20 without it.
        assert!((b04.to_reflectance(2000.0) - 0.1).abs() < 1e-12);
        assert!(
            (b04.to_reflectance(2000.0) - 0.2).abs() > 0.05,
            "the offset must actually change the answer"
        );
    }

    #[test]
    fn ignoring_the_offset_biases_ndvi_measurably() {
        // This is the failure mode the module exists to prevent. Same DNs,
        // same scene; the only difference is whether the offset is applied.
        let p = parse(L2A);
        let red = p.radiometry_for_name("B04").unwrap();
        let nir = p.radiometry_for_name("B08").unwrap();
        let (dn_red, dn_nir) = (1500.0, 3500.0);

        let correct = {
            let (r, n) = (red.to_reflectance(dn_red), nir.to_reflectance(dn_nir));
            (n - r) / (n + r)
        };
        let naive = {
            let (r, n) = (dn_red / 10_000.0, dn_nir / 10_000.0);
            (n - r) / (n + r)
        };
        assert!(
            (correct - naive).abs() > 0.1,
            "expected a large NDVI bias, got correct={correct:.4} naive={naive:.4}"
        );
        assert!((-1.0..=1.0).contains(&correct));
    }

    #[test]
    fn pre_baseline_products_have_no_offset() {
        let p = parse(L1C_OLD);
        assert!(!p.has_radiometric_offset());
        assert_eq!(p.baseline_number(), Some(2.08));
        assert_eq!(p.level, Some(Level::L1C));
        assert_eq!(p.quantification, Some(10_000.0));
        // Radiometry still works, with a zero offset.
        let b = p.radiometry_for_name("B04").unwrap();
        assert_eq!(b.add_offset, 0.0);
        assert!((b.to_reflectance(2000.0) - 0.2).abs() < 1e-12);
        assert!(p.radiometry_note().is_none());
    }

    #[test]
    fn offset_is_keyed_off_the_metadata_not_the_date() {
        // A 2017 acquisition reprocessed under baseline 05.00 still carries
        // the offset. Deciding by acquisition date would get this wrong.
        let reprocessed = L2A
            .replace("2024-01-15", "2017-06-02")
            .replace("20240115", "20170602");
        let p = parse(&reprocessed);
        assert!(p
            .datatake_sensing_start
            .as_deref()
            .unwrap()
            .starts_with("2017"));
        assert!(
            p.has_radiometric_offset(),
            "offset must follow PROCESSING_BASELINE, not the acquisition year"
        );
    }

    #[test]
    fn radiometry_note_is_actionable() {
        let note = parse(L2A).radiometry_note().expect("a note");
        assert!(note.contains("05.00"));
        assert!(note.contains("-1000"));
        assert!(note.contains("10000"));
    }

    #[test]
    fn l1c_radio_add_offset_form_is_also_read() {
        let xml = r#"<n1:Level-1C_User_Product><n1:General_Info>
          <Product_Info><PRODUCT_TYPE>S2MSI1C</PRODUCT_TYPE>
            <PROCESSING_BASELINE>04.00</PROCESSING_BASELINE></Product_Info>
          <Product_Image_Characteristics>
            <QUANTIFICATION_VALUE unit="none">10000</QUANTIFICATION_VALUE>
            <Radiometric_Offset_List>
              <RADIO_ADD_OFFSET band_id="3">-1000</RADIO_ADD_OFFSET>
            </Radiometric_Offset_List>
          </Product_Image_Characteristics></n1:General_Info></n1:Level-1C_User_Product>"#;
        let p = parse(xml);
        assert_eq!(p.level, Some(Level::L1C));
        assert!(p.has_radiometric_offset());
        assert_eq!(p.add_offsets.get(&3), Some(&-1000.0));
    }

    // ── band naming, where B8A breaks naive arithmetic ──

    #[test]
    fn band_names_map_to_metadata_indices() {
        assert_eq!(band_name_to_id("B01"), Some(0));
        assert_eq!(band_name_to_id("B04"), Some(3));
        assert_eq!(band_name_to_id("B08"), Some(7));
        assert_eq!(
            band_name_to_id("B8A"),
            Some(8),
            "B8A sits between B08 and B09"
        );
        assert_eq!(band_name_to_id("B09"), Some(9));
        assert_eq!(
            band_name_to_id("B11"),
            Some(11),
            "B11 is index 11, not 10 -- B8A shifts everything after it"
        );
        assert_eq!(band_name_to_id("B12"), Some(12));
        assert_eq!(band_name_to_id("b4"), Some(3), "short and lowercase forms");
        assert_eq!(band_name_to_id("B13"), None);
        assert_eq!(band_name_to_id("nonsense"), None);
    }

    #[test]
    fn band_ids_round_trip() {
        for id in 0..13u32 {
            let name = band_id_to_name(id).unwrap();
            assert_eq!(band_name_to_id(name), Some(id), "{name}");
        }
        assert_eq!(band_id_to_name(13), None);
    }

    #[test]
    fn band_resolutions_are_correct() {
        for (b, r) in [
            ("B01", 60),
            ("B02", 10),
            ("B03", 10),
            ("B04", 10),
            ("B05", 20),
            ("B08", 10),
            ("B8A", 20),
            ("B09", 60),
            ("B10", 60),
            ("B11", 20),
            ("B12", 20),
        ] {
            assert_eq!(band_resolution(b), Some(r), "{b}");
        }
    }

    #[test]
    fn index_band_pairs_are_right_way_round() {
        let (a, b) = SentinelProduct::index_bands("NDVI").unwrap();
        assert_eq!((a, b), ("B04", "B08"), "NDVI = (NIR - red)/(NIR + red)");
        assert_eq!(SentinelProduct::index_bands("NDWI"), Some(("B08", "B03")));
        assert_eq!(SentinelProduct::index_bands("NBR"), Some(("B12", "B08")));
        assert_eq!(SentinelProduct::index_bands("XYZ"), None);
    }

    #[test]
    fn recognises_product_files_and_safe_dirs() {
        assert!(is_product_metadata(Path::new("/x/MTD_MSIL2A.xml")));
        assert!(is_product_metadata(Path::new("/x/MTD_MSIL1C.XML")));
        assert!(!is_product_metadata(Path::new("/x/MTD_TL.xml")));
        assert!(is_safe_dir(Path::new("/x/S2A_MSIL2A_20240115.SAFE")));
        assert!(!is_safe_dir(Path::new("/x/scene.tif")));
    }

    #[test]
    fn tile_id_recogniser_is_strict() {
        assert!(is_tile_id("T48MXU"));
        assert!(is_tile_id("T01ABC"));
        assert!(!is_tile_id("T48MX"));
        assert!(!is_tile_id("X48MXU"));
        assert!(!is_tile_id("T4AMXU"));
        assert!(!is_tile_id("B04"));
    }

    #[test]
    fn summary_is_human_readable() {
        let s = parse(L2A).summary();
        assert!(s.contains("Sentinel-2A"));
        assert!(s.contains("Level-2A"));
        assert!(s.contains("T48MXU"));
        assert!(s.contains("2024-01-15"));
    }

    #[test]
    fn garbage_input_does_not_panic() {
        for t in ["", "<broken", "<a></a>", "not xml at all"] {
            let p = parse(t);
            assert!(!p.has_radiometric_offset());
            // Radiometry falls back to the documented default.
            assert_eq!(p.radiometry(3).quantification, 10_000.0);
        }
    }
}
