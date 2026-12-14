//! Readers for satellite product metadata.
//!
//! These answer questions a plain `gdalinfo` cannot: which bands are which,
//! what the digital numbers mean physically, and whether the product needs a
//! radiometric correction before any index is computed.

pub mod landsat;
pub mod sentinel;
pub mod xml;

use std::path::{Path, PathBuf};

/// Metadata discovered alongside a raster.
#[derive(Clone, Debug)]
pub enum SensorMetadata {
    Landsat(Box<landsat::LandsatScene>, PathBuf),
    Sentinel2(Box<sentinel::SentinelProduct>, PathBuf),
}

impl SensorMetadata {
    pub fn summary(&self) -> String {
        match self {
            SensorMetadata::Landsat(s, _) => s.summary(),
            SensorMetadata::Sentinel2(p, _) => p.summary(),
        }
    }

    pub fn source(&self) -> &Path {
        match self {
            SensorMetadata::Landsat(_, p) | SensorMetadata::Sentinel2(_, p) => p,
        }
    }

    pub fn platform(&self) -> &'static str {
        match self {
            SensorMetadata::Landsat(..) => "Landsat",
            SensorMetadata::Sentinel2(..) => "Sentinel-2",
        }
    }

    /// A caution to show the user, where the data needs one.
    pub fn note(&self) -> Option<String> {
        match self {
            SensorMetadata::Sentinel2(p, _) => p.radiometry_note(),
            SensorMetadata::Landsat(s, _) => {
                let has = s.rescale.values().any(|r| r.has_reflectance());
                has.then(|| {
                    format!(
                        "Rescaling coefficients found for {} band(s). GeoverseGIS converts \
                         digital numbers to reflectance before computing indices.",
                        s.rescale.values().filter(|r| r.has_reflectance()).count()
                    )
                })
            }
        }
    }

    /// Flattened key/value pairs for the metadata viewer.
    pub fn fields(&self) -> Vec<(String, String)> {
        match self {
            SensorMetadata::Landsat(s, _) => {
                s.raw.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }
            SensorMetadata::Sentinel2(p, _) => {
                p.raw.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }
        }
    }
}

/// Look for satellite metadata describing `path`.
///
/// `path` may be the metadata file itself, a `.SAFE` directory, or a band
/// image sitting next to its MTL.
pub fn discover(path: &Path) -> Option<SensorMetadata> {
    // The file itself is metadata.
    if landsat::is_mtl(path) {
        let text = read_capped(path)?;
        return Some(SensorMetadata::Landsat(
            Box::new(landsat::parse(&text)),
            path.to_path_buf(),
        ));
    }
    if sentinel::is_product_metadata(path) {
        let text = read_capped(path)?;
        return Some(SensorMetadata::Sentinel2(
            Box::new(sentinel::parse(&text)),
            path.to_path_buf(),
        ));
    }
    // A .SAFE directory.
    if sentinel::is_safe_dir(path) {
        let meta = sentinel::metadata_in_safe(path)?;
        let text = read_capped(&meta)?;
        return Some(SensorMetadata::Sentinel2(
            Box::new(sentinel::parse(&text)),
            meta,
        ));
    }
    // A band image with an MTL beside it.
    if let Some(mtl) = landsat::sidecar_for(path) {
        let text = read_capped(&mtl)?;
        return Some(SensorMetadata::Landsat(
            Box::new(landsat::parse(&text)),
            mtl,
        ));
    }
    // A band image inside a .SAFE tree: walk up to the product root.
    let mut dir = path.parent();
    for _ in 0..5 {
        let d = dir?;
        if sentinel::is_safe_dir(d) {
            let meta = sentinel::metadata_in_safe(d)?;
            let text = read_capped(&meta)?;
            return Some(SensorMetadata::Sentinel2(
                Box::new(sentinel::parse(&text)),
                meta,
            ));
        }
        dir = d.parent();
    }
    None
}

/// Read a metadata file, refusing anything implausibly large.
///
/// Product metadata is tens of kilobytes. A multi-megabyte file under one of
/// these names is not metadata, and reading it into memory to run a string
/// scan over would be a mistake.
fn read_capped(path: &Path) -> Option<String> {
    const MAX: u64 = 32 * 1024 * 1024;
    let len = std::fs::metadata(path).ok()?.len();
    if len > MAX {
        return None;
    }
    std::fs::read_to_string(path).ok()
}
