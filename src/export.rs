//! Save a source layer in another format without changing its input.
use std::path::{Path, PathBuf};

use crate::{gdal, job::JobOutput};

pub const RASTER_FORMATS: &[(&str, &str, &str)] = &[
    ("GeoTIFF", "GTiff", "tif"),
    ("PNG image", "PNG", "png"),
    ("JPEG image", "JPEG", "jpg"),
];

pub fn save(
    input: &Path,
    output: &Path,
    driver: &str,
    raster_bands: Option<usize>,
    vector_layer: Option<&str>,
) -> Result<JobOutput, String> {
    // Check before invoking a writer: an alias or symlink must not overwrite
    // the source dataset either.
    let absolute = |path: &Path| -> PathBuf {
        path.canonicalize()
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(path))
    };
    if absolute(input) == absolute(output) {
        return Err("Choose a different filename to preserve the source layer.".into());
    }
    let source = gdal::path_arg(input).map_err(|e| e.to_string())?;
    let target = gdal::path_arg(output).map_err(|e| e.to_string())?;
    if let Some(bands) = raster_bands {
        let mut args: Vec<String> = vec!["-of".into(), driver.into()];
        match driver {
            "GTiff" => args.extend([
                "-co".into(),
                "TILED=YES".into(),
                "-co".into(),
                "COMPRESS=DEFLATE".into(),
            ]),
            "PNG" | "JPEG" => {
                // Image formats need displayable byte values. Save one gray
                // band or the first three color bands, independent of sensor
                // band count. GeoTIFF keeps all original bands and values.
                args.extend([
                    "-ot".into(),
                    "Byte".into(),
                    "-scale".into(),
                    "-co".into(),
                    "WORLDFILE=YES".into(),
                ]);
                let count = if bands >= 3 { 3 } else { 1 };
                for band in 1..=count {
                    args.extend(["-b".into(), band.to_string()]);
                }
            }
            _ => return Err(format!("Unsupported raster format: {driver}")),
        }
        args.extend([source.into(), target.into()]);
        gdal::run("gdal_translate", &args).map_err(|e| e.to_string())?;
    } else {
        if !crate::tools::EXPORT_FORMATS
            .iter()
            .any(|(format, _)| *format == driver)
        {
            return Err(format!("Unsupported vector format: {driver}"));
        }
        let mut args: Vec<String> = vec![
            "-f".into(),
            driver.into(),
            "-overwrite".into(),
            target.into(),
            source.into(),
        ];
        if driver == "CSV" {
            args.extend(["-lco".into(), "GEOMETRY=AS_WKT".into()]);
        }
        if driver == "ESRI Shapefile" {
            args.extend(["-lco".into(), "ENCODING=UTF-8".into()]);
        }
        if let Some(name) = vector_layer {
            args.push(name.into());
        }
        gdal::run("ogr2ogr", &args).map_err(|e| e.to_string())?;
    }
    Ok(JobOutput::message(format!("Saved {}", output.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_preserves_source_and_exports_raster_images_and_vectors() {
        if !gdal::toolchain().can_view_rasters() || !gdal::toolchain().can_view_vectors() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("geoversegis-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("source.tif");
        gdal::run(
            "gdal_create",
            &[
                "-of",
                "GTiff",
                "-outsize",
                "4",
                "4",
                "-bands",
                "4",
                "-burn",
                "42",
                "-a_srs",
                "EPSG:4326",
                "-a_ullr",
                "0",
                "4",
                "4",
                "0",
                input.to_str().unwrap(),
            ],
        )
        .unwrap();
        let before = std::fs::read(&input).unwrap();
        assert!(save(&input, &input, "GTiff", Some(4), None).is_err());
        for &(_, driver, extension) in RASTER_FORMATS {
            let output = dir.join(format!("copy.{extension}"));
            save(&input, &output, driver, Some(4), None).unwrap();
            let info = gdal::run("gdalinfo", &["-json", output.to_str().unwrap()]).unwrap();
            let info: serde_json::Value = serde_json::from_str(&info).unwrap();
            assert_eq!(info["driverShortName"], driver);
            assert_eq!(
                info["bands"].as_array().unwrap().len(),
                if driver == "GTiff" { 4 } else { 3 }
            );
        }
        assert_eq!(std::fs::read(&input).unwrap(), before);
        let vector = dir.join("points.geojson");
        std::fs::write(&vector, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"test"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
        let output = dir.join("points.gpkg");
        save(&vector, &output, "GPKG", None, None).unwrap();
        let info = gdal::run("ogrinfo", &["-so", "-al", output.to_str().unwrap()]).unwrap();
        assert!(info.contains("Feature Count: 1"), "{info}");
        let csv = dir.join("points.csv");
        save(&vector, &csv, "CSV", None, None).unwrap();
        assert!(std::fs::read_to_string(csv)
            .unwrap()
            .contains("POINT (1 2)"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
