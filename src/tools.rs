//! The processing toolbox: what each algorithm is, what it needs, and how it
//! is run.
//!
//! Tools are declared as data so the toolbox panel, the search box and the
//! dependency checks all read from one list. Execution turns a tool plus its
//! parameters into GDAL/OGR invocations on a worker thread.

use std::path::{Path, PathBuf};

use crate::crs::{self, Crs, CrsKind};
use crate::gdal::{self, GdalError};
use crate::geo::Extent;
use crate::job::{JobContext, JobOutput};
use crate::layer::LayerSource;

/// What a tool consumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accepts {
    Raster,
    Vector,
    /// Needs no selected layer; it brings its own input.
    Any,
}

/// External dependencies beyond the core GDAL utilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// gdalinfo, gdal_translate, gdalwarp, gdaldem.
    GdalCli,
    /// ogrinfo, ogr2ogr.
    OgrCli,
    /// python3 with the osgeo bindings.
    PythonGdal,
    /// python3 with osgeo *and* a GEOS-enabled build.
    Geos,
    /// Rscript with the sf package.
    RSpatial,
}

/// One algorithm.
#[derive(Clone, Copy, Debug)]
pub struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub accepts: Accepts,
    pub needs: Needs,
    pub description: &'static str,
    /// Default extension of the output file.
    pub output_ext: &'static str,
}

impl Tool {
    pub fn matches(&self, query: &str) -> bool {
        if query.trim().is_empty() {
            return true;
        }
        let q = query.to_lowercase();
        self.name.to_lowercase().contains(&q)
            || self.category.to_lowercase().contains(&q)
            || self.id.contains(&q)
            || self.description.to_lowercase().contains(&q)
    }

    pub fn produces(&self) -> LayerSource {
        match self.id {
            "polygonize" | "csv_to_layer" => LayerSource::Vector,
            "rasterize" => LayerSource::Raster,
            _ => match self.accepts {
                Accepts::Raster => LayerSource::Raster,
                Accepts::Vector | Accepts::Any => LayerSource::Vector,
            },
        }
    }

    /// A glyph for the ribbon and the toolbox tree.
    ///
    /// Defined once here rather than at each call site, so a tool cannot
    /// show one symbol on the ribbon and a different one in the tree.
    pub fn glyph(&self) -> &'static str {
        match self.id {
            "raster_reproject" | "vector_reproject" => "🗺",
            "raster_clip" | "vector_clip" => "✂",
            "raster_assign_crs" => "⊞",
            "vector_assign_crs" => "⊕",
            "raster_calculator" => "∑",
            "geometry_calculator" => "∠",
            "raster_convert" => "⇄",
            "spectral_index" => "🌿",
            "hillshade" => "⛰",
            "slope" => "◺",
            "aspect" => "➹",
            "roughness" => "⩙",
            "polygonize" => "◇",
            "rasterize" => "▦",
            "buffer" => "◎",
            "centroid" => "⊙",
            "convex_hull" => "⬡",
            "dissolve" => "⬢",
            "simplify" => "〰",
            "vector_filter" => "⚲",
            "vector_export" => "⇩",
            "csv_to_layer" => "🅒",
            _ => "▸",
        }
    }

    /// The chosen vector export driver determines its actual file extension.
    pub fn result_extension(&self, params: &Params) -> &'static str {
        if self.id == "vector_export" {
            EXPORT_FORMATS
                .iter()
                .find(|(driver, _)| *driver == params.export_format)
                .map(|(_, extension)| *extension)
                .unwrap_or(self.output_ext)
        } else {
            self.output_ext
        }
    }

    /// Does running this tool require a layer to be selected first?
    pub fn needs_selection(&self) -> bool {
        self.accepts != Accepts::Any
    }
}

/// Every tool GeoverseGIS offers.
pub const TOOLS: &[Tool] = &[
    Tool {
        id: "raster_assign_crs",
        name: "Assign raster CRS",
        category: "Projections",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Set a raster's CRS metadata without moving its coordinates",
        output_ext: "tif",
    },
    Tool {
        id: "vector_assign_crs",
        name: "Assign vector CRS",
        category: "Projections",
        accepts: Accepts::Vector,
        needs: Needs::OgrCli,
        description: "Set vector CRS metadata without moving coordinates",
        output_ext: "gpkg",
    },
    Tool {
        id: "raster_calculator",
        name: "Raster calculator",
        category: "Raster",
        accepts: Accepts::Raster,
        needs: Needs::PythonGdal,
        description: "Calculate a raster from band expressions such as (B2 - B1) / (B2 + B1)",
        output_ext: "tif",
    },
    Tool {
        id: "geometry_calculator",
        name: "Geometry calculator",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::Geos,
        description:
            "Write area, length, perimeter or centroid coordinates to an output attribute field",
        output_ext: "gpkg",
    },
    // ── Raster ──
    Tool {
        id: "raster_reproject",
        name: "Reproject raster",
        category: "Projections",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Warp a raster into another coordinate reference system",
        output_ext: "tif",
    },
    Tool {
        id: "raster_clip",
        name: "Clip raster to extent",
        category: "Raster",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Cut a raster down to the current map view or a given extent",
        output_ext: "tif",
    },
    Tool {
        id: "raster_convert",
        name: "Convert to GeoTIFF",
        category: "Raster",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Write a tiled, compressed GeoTIFF with overviews",
        output_ext: "tif",
    },
    Tool {
        id: "spectral_index",
        name: "Spectral index",
        category: "Remote sensing",
        accepts: Accepts::Raster,
        needs: Needs::PythonGdal,
        description: "NDVI, NDWI, NDBI, NBR, EVI or SAVI, with sensor rescaling applied",
        output_ext: "tif",
    },
    Tool {
        id: "hillshade",
        name: "Hillshade",
        category: "Terrain",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Shaded relief from an elevation model",
        output_ext: "tif",
    },
    Tool {
        id: "slope",
        name: "Slope",
        category: "Terrain",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Slope in degrees or percent from an elevation model",
        output_ext: "tif",
    },
    Tool {
        id: "aspect",
        name: "Aspect",
        category: "Terrain",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Downslope direction from an elevation model",
        output_ext: "tif",
    },
    Tool {
        id: "roughness",
        name: "Terrain ruggedness",
        category: "Terrain",
        accepts: Accepts::Raster,
        needs: Needs::GdalCli,
        description: "Terrain Ruggedness Index from an elevation model",
        output_ext: "tif",
    },
    Tool {
        id: "polygonize",
        name: "Raster to polygons",
        category: "Conversion",
        accepts: Accepts::Raster,
        needs: Needs::PythonGdal,
        description: "Trace equal-valued regions into polygon features",
        output_ext: "gpkg",
    },
    // ── Vector ──
    Tool {
        id: "vector_reproject",
        name: "Reproject vector",
        category: "Projections",
        accepts: Accepts::Vector,
        needs: Needs::OgrCli,
        description: "Transform features into another coordinate reference system",
        output_ext: "gpkg",
    },
    Tool {
        id: "buffer",
        name: "Buffer",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::Geos,
        description: "Grow or shrink features by a distance in metres",
        output_ext: "gpkg",
    },
    Tool {
        id: "centroid",
        name: "Centroids",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::Geos,
        description: "Reduce each feature to a point inside it",
        output_ext: "gpkg",
    },
    Tool {
        id: "convex_hull",
        name: "Convex hull",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::Geos,
        description: "Smallest convex polygon containing each feature",
        output_ext: "gpkg",
    },
    Tool {
        id: "dissolve",
        name: "Dissolve",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::Geos,
        description: "Merge features, optionally grouped by an attribute",
        output_ext: "gpkg",
    },
    Tool {
        id: "simplify",
        name: "Simplify",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::Geos,
        description: "Reduce vertex count while preserving shared boundaries",
        output_ext: "gpkg",
    },
    Tool {
        id: "vector_clip",
        name: "Clip vector to extent",
        category: "Geoprocessing",
        accepts: Accepts::Vector,
        needs: Needs::OgrCli,
        description: "Keep only the parts of features inside the current map view",
        output_ext: "gpkg",
    },
    Tool {
        id: "vector_filter",
        name: "Filter by attribute",
        category: "Vector",
        accepts: Accepts::Vector,
        needs: Needs::OgrCli,
        description: "Keep features matching an SQL WHERE clause",
        output_ext: "gpkg",
    },
    Tool {
        id: "vector_export",
        name: "Export vector",
        category: "Conversion",
        accepts: Accepts::Vector,
        needs: Needs::OgrCli,
        description: "Write to GeoPackage, GeoJSON, shapefile or CSV",
        output_ext: "gpkg",
    },
    Tool {
        id: "csv_to_layer",
        name: "CSV with coordinates",
        category: "Conversion",
        accepts: Accepts::Any,
        needs: Needs::RSpatial,
        description: "Read a CSV holding longitude/latitude or easting/northing columns \
                      into a point layer, via R and sf",
        output_ext: "gpkg",
    },
    Tool {
        id: "rasterize",
        name: "Vector to raster",
        category: "Conversion",
        accepts: Accepts::Vector,
        needs: Needs::GdalCli,
        description: "Burn features onto a regular grid",
        output_ext: "tif",
    },
];

pub fn find(id: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.id == id)
}

/// Categories in display order.
pub fn categories() -> Vec<&'static str> {
    let mut seen: Vec<&'static str> = Vec::new();
    for t in TOOLS {
        if !seen.contains(&t.category) {
            seen.push(t.category);
        }
    }
    seen
}

/// Which spectral index to compute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexKind {
    Ndvi,
    Ndwi,
    Ndbi,
    Nbr,
    Evi,
    Savi,
}

impl IndexKind {
    pub const ALL: [IndexKind; 6] = [
        IndexKind::Ndvi,
        IndexKind::Ndwi,
        IndexKind::Ndbi,
        IndexKind::Nbr,
        IndexKind::Evi,
        IndexKind::Savi,
    ];

    pub fn id(&self) -> &'static str {
        match self {
            IndexKind::Ndvi => "ndvi",
            IndexKind::Ndwi => "ndwi",
            IndexKind::Ndbi => "ndbi",
            IndexKind::Nbr => "nbr",
            IndexKind::Evi => "evi",
            IndexKind::Savi => "savi",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            IndexKind::Ndvi => "NDVI — vegetation",
            IndexKind::Ndwi => "NDWI — water",
            IndexKind::Ndbi => "NDBI — built-up",
            IndexKind::Nbr => "NBR — burn severity",
            IndexKind::Evi => "EVI — enhanced vegetation",
            IndexKind::Savi => "SAVI — soil-adjusted",
        }
    }

    /// Does this index need a third (blue) band?
    pub fn needs_blue(&self) -> bool {
        matches!(self, IndexKind::Evi)
    }

    /// Names of the two primary bands, for the parameter labels.
    pub fn band_labels(&self) -> (&'static str, &'static str) {
        match self {
            IndexKind::Ndvi | IndexKind::Evi | IndexKind::Savi => ("Red", "NIR"),
            IndexKind::Ndwi => ("NIR", "Green"),
            IndexKind::Ndbi => ("NIR", "SWIR"),
            IndexKind::Nbr => ("SWIR 2", "NIR"),
        }
    }
}

/// How a buffer distance is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistanceUnit {
    Meters,
    /// Whatever the layer's CRS uses, taken literally.
    CrsUnits,
}

/// Parameters for the whole toolbox. One struct rather than a per-tool type,
/// because the panel binds widgets directly to these fields.
#[derive(Clone, Debug)]
pub struct Params {
    pub raster_expression: String,
    pub geometry_measure: String,
    pub geometry_field: String,
    pub geometry_metric: bool,
    pub target_crs: String,
    pub assign_crs: String,
    pub index: IndexKind,
    pub band_a: usize,
    pub band_b: usize,
    pub band_blue: usize,
    pub savi_l: f64,
    pub apply_sensor_scaling: bool,
    pub buffer_distance: f64,
    pub buffer_unit: DistanceUnit,
    pub buffer_segments: u32,
    pub dissolve_field: String,
    pub simplify_tolerance: f64,
    pub where_clause: String,
    pub slope_percent: bool,
    pub z_factor: f64,
    pub azimuth: f64,
    pub altitude: f64,
    pub rasterize_resolution: f64,
    pub rasterize_field: String,
    pub export_format: &'static str,
    pub clip_extent: Option<Extent>,
    pub compress: bool,
    pub build_overviews: bool,
    /// CSV source for the csv_to_layer tool.
    pub csv_input: Option<PathBuf>,
    /// Column names; empty means "let R guess".
    pub csv_x: String,
    pub csv_y: String,
    /// EPSG code the CSV coordinates are in.
    pub csv_crs: String,
    /// Detected header, shown in the panel.
    pub csv_headers: Vec<String>,
    pub csv_delimiter: Option<char>,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            raster_expression: "(B2 - B1) / (B2 + B1)".into(),
            geometry_measure: "area".into(),
            geometry_field: "calc_value".into(),
            geometry_metric: true,
            target_crs: "EPSG:4326".into(),
            assign_crs: String::new(),
            index: IndexKind::Ndvi,
            band_a: 1,
            band_b: 2,
            band_blue: 1,
            savi_l: 0.5,
            apply_sensor_scaling: true,
            buffer_distance: 100.0,
            buffer_unit: DistanceUnit::Meters,
            buffer_segments: 16,
            dissolve_field: String::new(),
            simplify_tolerance: 10.0,
            where_clause: String::new(),
            slope_percent: false,
            z_factor: 1.0,
            azimuth: 315.0,
            altitude: 45.0,
            rasterize_resolution: 10.0,
            rasterize_field: String::new(),
            export_format: "GPKG",
            clip_extent: None,
            compress: true,
            build_overviews: true,
            csv_input: None,
            csv_x: String::new(),
            csv_y: String::new(),
            csv_crs: "EPSG:4326".into(),
            csv_headers: Vec::new(),
            csv_delimiter: None,
        }
    }
}

/// Output formats offered by the export tool, as (OGR driver, extension).
pub const EXPORT_FORMATS: &[(&str, &str)] = &[
    ("GPKG", "gpkg"),
    ("GeoJSON", "geojson"),
    ("ESRI Shapefile", "shp"),
    ("FlatGeobuf", "fgb"),
    ("CSV", "csv"),
    ("KML", "kml"),
];

/// Everything a tool run needs, assembled on the UI thread and moved to the
/// worker.
pub struct Request {
    pub tool: &'static Tool,
    pub input: PathBuf,
    pub input_layer: Option<String>,
    pub output: PathBuf,
    pub params: Params,
    /// The layer's own CRS, needed to interpret distances.
    pub source_crs: Option<Crs>,
    /// Directory holding the bundled Python helpers.
    pub script_dir: PathBuf,
    /// Satellite rescaling, when the layer has product metadata.
    pub sensor_args: Vec<String>,
}

/// Run a tool. Called on a worker thread.
pub fn execute(req: &Request, ctx: &JobContext) -> Result<JobOutput, String> {
    ctx.check()?;
    if req.input == req.output
        || req
            .input
            .canonicalize()
            .ok()
            .zip(req.output.canonicalize().ok())
            .is_some_and(|(input, output)| input == output)
    {
        return Err("Choose an output file different from the input".into());
    }
    if req.output.exists() {
        // The save dialog already confirmed the overwrite; honour it rather
        // than refusing, as the previous version did after the user had
        // already said yes.
        let _ = std::fs::remove_file(&req.output);
        // GeoPackage and shapefile sidecars must go too, or OGR appends to
        // the stale ones.
        let sidecars: &[&str] = match req
            .output
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("shp") => &["shx", "dbf", "prj", "cpg"],
            Some("gpkg") => &["gpkg-journal", "gpkg-wal"],
            _ => &[],
        };
        for ext in sidecars {
            let _ = std::fs::remove_file(req.output.with_extension(ext));
        }
    }
    if let Some(parent) = req.output.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            return Err(format!("The folder {} does not exist", parent.display()));
        }
    }

    let result = match req.tool.id {
        "raster_assign_crs" | "vector_assign_crs" => assign_crs(req),
        "raster_calculator" | "geometry_calculator" => calculator(req),
        "raster_reproject" => raster_reproject(req),
        "raster_clip" => raster_clip(req),
        "raster_convert" => raster_convert(req),
        "spectral_index" => spectral_index(req),
        "hillshade" | "slope" | "aspect" | "roughness" => terrain(req),
        "polygonize" => polygonize(req),
        "vector_reproject" => vector_reproject(req),
        "buffer" | "centroid" | "convex_hull" | "dissolve" | "simplify" => geometry_op(req),
        "vector_clip" => vector_clip(req),
        "vector_filter" => vector_filter(req),
        "vector_export" => vector_export(req),
        "rasterize" => rasterize(req),
        "csv_to_layer" => csv_to_layer(req),
        other => Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: format!("no such tool: {other}"),
        }),
    };

    ctx.check()?;
    let mut output = result.map_err(|e| e.to_string())?;

    if req.params.build_overviews
        && req.tool.produces() == LayerSource::Raster
        && req.output.exists()
    {
        // Overviews make the preview fast; failing to build them is not a
        // reason to discard a good result.
        if let Err(e) = build_overviews(&req.output) {
            output = output.with_warning(format!("Could not build overviews: {e}"));
        }
    }
    Ok(output)
}

fn out_str(req: &Request) -> gdal::Result<&str> {
    gdal::path_arg(&req.output)
}

fn in_str(req: &Request) -> gdal::Result<&str> {
    gdal::path_arg(&req.input)
}

fn done(req: &Request, detail: impl Into<String>) -> JobOutput {
    JobOutput {
        outputs: vec![(req.output.clone(), req.tool.produces())],
        message: format!("{}: {}", req.tool.name, detail.into()),
        warnings: Vec::new(),
        prepared: Vec::new(),
    }
}

/// Validate a CRS string and return it, with a clear message if it is wrong.
fn require_crs(text: &str) -> gdal::Result<Crs> {
    crs::parse(text).map_err(|e| GdalError::BadOutput {
        program: "geoversegis".into(),
        detail: e.to_string(),
    })
}

// ───────────────────────────── raster tools ─────────────────────────────

fn gtiff_creation(compress: bool) -> Vec<String> {
    let mut args = vec!["-co".into(), "TILED=YES".into()];
    if compress {
        // DEFLATE with horizontal differencing: lossless, widely readable,
        // and typically halves the size of continuous-field rasters.
        args.extend([
            "-co".into(),
            "COMPRESS=DEFLATE".into(),
            "-co".into(),
            "PREDICTOR=2".into(),
            "-co".into(),
            "ZLEVEL=6".into(),
        ]);
    }
    args.extend(["-co".into(), "BIGTIFF=IF_SAFER".into()]);
    args
}

fn assign_crs(req: &Request) -> gdal::Result<JobOutput> {
    let target = require_crs(&req.params.target_crs)?;
    if req.tool.accepts == Accepts::Raster {
        let mut args = vec![
            "-of".into(),
            "GTiff".into(),
            "-a_srs".into(),
            target.code.clone(),
        ];
        args.extend(gtiff_creation(req.params.compress));
        args.extend([in_str(req)?.into(), out_str(req)?.into()]);
        gdal::run("gdal_translate", &args)?;
    } else {
        let mut args = ogr_output_args(&req.output, None);
        args.extend([
            "-a_srs".into(),
            target.code.clone(),
            "-overwrite".into(),
            out_str(req)?.into(),
            in_str(req)?.into(),
        ]);
        if let Some(name) = &req.input_layer {
            args.push(name.clone());
        }
        gdal::run("ogr2ogr", &args)?;
    }
    Ok(done(
        req,
        format!("assigned {} without transforming coordinates", target.code),
    ))
}

fn calculator(req: &Request) -> gdal::Result<JobOutput> {
    let script = req.script_dir.join(if req.tool.id == "raster_calculator" {
        "raster_calculator.py"
    } else {
        "geometry_calculator.py"
    });
    let python = gdal::toolchain()
        .python
        .as_deref()
        .ok_or_else(|| GdalError::NotInstalled {
            program: "python3".into(),
        })?;
    let mut args: Vec<String> = vec![
        gdal::path_arg(&script)?.into(),
        "--input".into(),
        in_str(req)?.into(),
        "--output".into(),
        out_str(req)?.into(),
    ];
    if req.tool.id == "raster_calculator" {
        args.extend(["--expression".into(), req.params.raster_expression.clone()]);
        if req.params.compress {
            args.push("--compress".into());
        }
    } else {
        args.extend([
            "--measure".into(),
            req.params.geometry_measure.clone(),
            "--field".into(),
            req.params.geometry_field.clone(),
        ]);
        if req.params.geometry_metric {
            args.push("--metric".into());
        }
        if let Some(name) = &req.input_layer {
            args.extend(["--layer".into(), name.clone()]);
        }
    }
    let stdout = gdal::run(python, &args)?;
    Ok(done(req, stdout.trim()))
}

fn raster_reproject(req: &Request) -> gdal::Result<JobOutput> {
    let target = require_crs(&req.params.target_crs)?;
    let mut args: Vec<String> = vec![
        "-t_srs".into(),
        target.code.clone(),
        "-r".into(),
        "bilinear".into(),
        "-of".into(),
        "GTiff".into(),
        "-multi".into(),
        "-overwrite".into(),
    ];
    if req.source_crs.is_none() {
        let assign = require_crs(&req.params.assign_crs)?;
        args.push("-s_srs".into());
        args.push(assign.code);
    }
    args.extend(gtiff_creation(req.params.compress));
    args.push(in_str(req)?.into());
    args.push(out_str(req)?.into());
    gdal::run("gdalwarp", &args)?;
    Ok(done(req, format!("reprojected to {}", target.code)))
}

fn raster_clip(req: &Request) -> gdal::Result<JobOutput> {
    let extent = req.params.clip_extent.ok_or_else(|| GdalError::BadOutput {
        program: "geoversegis".into(),
        detail: "no clip extent: pan or zoom the map, or set one explicitly".into(),
    })?;
    if !extent.is_valid() {
        return Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: "the clip extent is empty".into(),
        });
    }
    let mut args: Vec<String> = vec![
        "-projwin".into(),
        extent.min_x.to_string(),
        extent.max_y.to_string(),
        extent.max_x.to_string(),
        extent.min_y.to_string(),
        "-of".into(),
        "GTiff".into(),
    ];
    args.extend(gtiff_creation(req.params.compress));
    args.push(in_str(req)?.into());
    args.push(out_str(req)?.into());
    gdal::run("gdal_translate", &args)?;
    Ok(done(
        req,
        format!(
            "clipped to {:.1} × {:.1} units",
            extent.width(),
            extent.height()
        ),
    ))
}

fn raster_convert(req: &Request) -> gdal::Result<JobOutput> {
    let mut args: Vec<String> = vec!["-of".into(), "GTiff".into()];
    args.extend(gtiff_creation(req.params.compress));
    args.push(in_str(req)?.into());
    args.push(out_str(req)?.into());
    gdal::run("gdal_translate", &args)?;
    Ok(done(req, "converted"))
}

fn terrain(req: &Request) -> gdal::Result<JobOutput> {
    let mode = match req.tool.id {
        "hillshade" => "hillshade",
        "slope" => "slope",
        "aspect" => "aspect",
        _ => "TRI",
    };
    let mut args: Vec<String> = vec![
        mode.into(),
        in_str(req)?.into(),
        out_str(req)?.into(),
        "-of".into(),
        "GTiff".into(),
        // Without this the outermost row and column are no-data, which shows
        // as a dark border on every tile of a mosaic.
        "-compute_edges".into(),
    ];
    if matches!(req.tool.id, "hillshade" | "slope")
        && (!req.params.z_factor.is_finite()
            || req.params.z_factor <= 0.0
            || !(1.0 / req.params.z_factor).is_finite())
    {
        return Err(GdalError::BadOutput {
            program: "gdaldem".into(),
            detail: "Z-factor must be a finite positive number".into(),
        });
    }
    if req.tool.id == "hillshade" {
        args.push("-z".into());
        args.push(req.params.z_factor.to_string());
    }
    if req.tool.id == "slope" {
        // gdaldem slope accepts a horizontal/vertical unit ratio, not -z.
        args.push("-s".into());
        args.push((1.0 / req.params.z_factor).to_string());
    }
    if req.tool.id == "slope" && req.params.slope_percent {
        args.push("-p".into());
    }
    if req.tool.id == "hillshade" {
        args.push("-az".into());
        args.push(req.params.azimuth.to_string());
        args.push("-alt".into());
        args.push(req.params.altitude.to_string());
    }
    args.extend(["-co".into(), "TILED=YES".into()]);
    if req.params.compress {
        args.extend(["-co".into(), "COMPRESS=DEFLATE".into()]);
    }
    gdal::run("gdaldem", &args)?;

    // Terrain tools in a geographic CRS are a standing trap: a z-factor of 1
    // mixes metres of elevation with degrees of horizontal distance and the
    // slope is wrong by a factor of about 111 000.
    let mut output = done(req, "computed");
    if let Some(src) = &req.source_crs {
        if src.kind == CrsKind::Geographic && (req.params.z_factor - 1.0).abs() < 1e-9 {
            output = output.with_warning(
                "The elevation model is in a geographic CRS (degrees). Slope, aspect and \
                 hillshade assume horizontal and vertical units match, so results will be \
                 wrong unless you reproject to a metric CRS or set a z-factor."
                    .to_string(),
            );
        }
    }
    Ok(output)
}

fn spectral_index(req: &Request) -> gdal::Result<JobOutput> {
    let script = req.script_dir.join("raster_index.py");
    if !script.is_file() {
        return Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: format!("helper script not found at {}", script.display()),
        });
    }
    let python = gdal::toolchain()
        .python
        .clone()
        .ok_or_else(|| GdalError::NotInstalled {
            program: "python3".into(),
        })?;

    let mut args: Vec<String> = vec![
        gdal::path_arg(&script)?.into(),
        "--input".into(),
        in_str(req)?.into(),
        "--output".into(),
        out_str(req)?.into(),
        "--index".into(),
        req.params.index.id().into(),
        "--band-a".into(),
        req.params.band_a.to_string(),
        "--band-b".into(),
        req.params.band_b.to_string(),
    ];
    if req.params.index.needs_blue() {
        args.push("--band-blue".into());
        args.push(req.params.band_blue.to_string());
    }
    if req.params.index == IndexKind::Savi {
        args.push("--savi-l".into());
        args.push(req.params.savi_l.to_string());
    }
    if req.params.compress {
        args.push("--compress".into());
    }
    if req.params.apply_sensor_scaling {
        args.extend(req.sensor_args.iter().cloned());
    }

    let stdout = gdal::run(&python, &args)?;
    let detail = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("written")
        .to_string();
    let mut output = done(req, detail);
    for line in stdout.lines() {
        if let Some(w) = line.strip_prefix("WARNING: ") {
            output = output.with_warning(w.to_string());
        }
    }
    Ok(output)
}

fn polygonize(req: &Request) -> gdal::Result<JobOutput> {
    let script = req.script_dir.join("vector_ops.py");
    let python = gdal::toolchain()
        .python
        .clone()
        .ok_or_else(|| GdalError::NotInstalled {
            program: "python3".into(),
        })?;
    let args: Vec<String> = vec![
        gdal::path_arg(&script)?.into(),
        "--operation".into(),
        "polygonize".into(),
        "--input".into(),
        in_str(req)?.into(),
        "--output".into(),
        out_str(req)?.into(),
        "--band".into(),
        req.params.band_a.to_string(),
    ];
    let stdout = gdal::run(&python, &args)?;
    Ok(done(req, stdout.trim().to_string()))
}

fn build_overviews(path: &Path) -> gdal::Result<()> {
    gdal::run(
        "gdaladdo",
        &["-r", "average", gdal::path_arg(path)?, "2", "4", "8", "16"],
    )
    .map(|_| ())
}

// ───────────────────────────── vector tools ─────────────────────────────

/// Driver and layer-creation flags for an output extension.
fn ogr_output_args(output: &Path, explicit: Option<&str>) -> Vec<String> {
    let ext = output
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let driver = explicit.unwrap_or(match ext.as_str() {
        "geojson" | "json" => "GeoJSON",
        "shp" => "ESRI Shapefile",
        "fgb" => "FlatGeobuf",
        "csv" => "CSV",
        "kml" => "KML",
        "sqlite" => "SQLite",
        _ => "GPKG",
    });
    let mut args = vec!["-f".into(), driver.to_string()];
    if driver == "ESRI Shapefile" {
        // Shapefiles default to a legacy codepage; UTF-8 avoids mangling
        // non-ASCII attribute values.
        args.extend(["-lco".into(), "ENCODING=UTF-8".into()]);
    }
    if driver == "CSV" {
        args.extend(["-lco".into(), "GEOMETRY=AS_WKT".into()]);
    }
    args
}

fn vector_reproject(req: &Request) -> gdal::Result<JobOutput> {
    let target = require_crs(&req.params.target_crs)?;
    let mut args = ogr_output_args(&req.output, None);
    args.push("-t_srs".into());
    args.push(target.code.clone());
    if req.source_crs.is_none() {
        let assign = require_crs(&req.params.assign_crs)?;
        args.push("-s_srs".into());
        args.push(assign.code);
    }
    args.push("-overwrite".into());
    args.push(out_str(req)?.into());
    args.push(in_str(req)?.into());
    if let Some(l) = &req.input_layer {
        args.push(l.clone());
    }
    gdal::run("ogr2ogr", &args)?;
    Ok(done(req, format!("reprojected to {}", target.code)))
}

fn vector_clip(req: &Request) -> gdal::Result<JobOutput> {
    let extent = req.params.clip_extent.ok_or_else(|| GdalError::BadOutput {
        program: "geoversegis".into(),
        detail: "no clip extent available from the map view".into(),
    })?;
    let mut args = ogr_output_args(&req.output, None);
    args.extend([
        "-clipsrc".into(),
        extent.min_x.to_string(),
        extent.min_y.to_string(),
        extent.max_x.to_string(),
        extent.max_y.to_string(),
        "-overwrite".into(),
        out_str(req)?.into(),
        in_str(req)?.into(),
    ]);
    if let Some(l) = &req.input_layer {
        args.push(l.clone());
    }
    gdal::run("ogr2ogr", &args)?;
    Ok(done(req, "clipped"))
}

fn vector_filter(req: &Request) -> gdal::Result<JobOutput> {
    let clause = req.params.where_clause.trim();
    if clause.is_empty() {
        return Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: "enter a WHERE clause, for example: population > 10000".into(),
        });
    }
    let mut args = ogr_output_args(&req.output, None);
    args.extend([
        "-where".into(),
        clause.to_string(),
        "-overwrite".into(),
        out_str(req)?.into(),
        in_str(req)?.into(),
    ]);
    if let Some(l) = &req.input_layer {
        args.push(l.clone());
    }
    gdal::run("ogr2ogr", &args)?;
    Ok(done(req, format!("filtered with {clause}")))
}

fn vector_export(req: &Request) -> gdal::Result<JobOutput> {
    let mut args = ogr_output_args(&req.output, Some(req.params.export_format));
    args.extend([
        "-overwrite".into(),
        out_str(req)?.into(),
        in_str(req)?.into(),
    ]);
    if let Some(l) = &req.input_layer {
        args.push(l.clone());
    }
    gdal::run("ogr2ogr", &args)?;
    Ok(done(
        req,
        format!("written as {}", req.params.export_format),
    ))
}

fn rasterize(req: &Request) -> gdal::Result<JobOutput> {
    let res = req.params.rasterize_resolution;
    if !(res > 0.0) {
        return Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: "pixel size must be greater than zero".into(),
        });
    }
    let mut args: Vec<String> = vec![
        "-tr".into(),
        res.to_string(),
        res.to_string(),
        "-of".into(),
        "GTiff".into(),
        "-co".into(),
        "TILED=YES".into(),
        "-co".into(),
        "COMPRESS=DEFLATE".into(),
        "-a_nodata".into(),
        "0".into(),
    ];
    let field = req.params.rasterize_field.trim();
    if field.is_empty() {
        args.push("-burn".into());
        args.push("1".into());
    } else {
        args.push("-a".into());
        args.push(field.to_string());
    }
    if let Some(l) = &req.input_layer {
        args.push("-l".into());
        args.push(l.clone());
    }
    args.push(in_str(req)?.into());
    args.push(out_str(req)?.into());
    gdal::run("gdal_rasterize", &args)?;
    Ok(done(req, format!("rasterized at {res} units/pixel")))
}

/// Read a CSV with coordinate columns into a point layer, through R and sf.
///
/// R rather than OGR's own CSV driver because the request was for R, and
/// because `read.csv` plus `sf::st_as_sf` handles the two things that break
/// a naive import of real survey data: a semicolon delimiter with decimal
/// commas, and rows whose coordinates do not parse at all. The helper drops
/// those rows and says how many, instead of failing the whole file.
fn csv_to_layer(req: &Request) -> gdal::Result<JobOutput> {
    let rscript = gdal::toolchain()
        .rscript
        .clone()
        .ok_or_else(|| GdalError::NotInstalled {
            program: "Rscript".into(),
        })?;
    let script = req.script_dir.join("csv_to_layer.R");
    if !script.is_file() {
        return Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: format!("helper script not found at {}", script.display()),
        });
    }
    let input = req
        .params
        .csv_input
        .clone()
        .unwrap_or_else(|| req.input.clone());
    let crs = require_crs(&req.params.csv_crs)?;
    let epsg = crs.epsg().ok_or_else(|| GdalError::BadOutput {
        program: "geoversegis".into(),
        detail: format!(
            "{} has no EPSG code; sf needs one for a CSV import",
            crs.code
        ),
    })?;

    let mut args: Vec<String> = vec![
        gdal::path_arg(&script)?.into(),
        "--input".into(),
        gdal::path_arg(&input)?.into(),
        "--output".into(),
        out_str(req)?.into(),
        "--crs".into(),
        epsg.to_string(),
    ];
    if !req.params.csv_x.trim().is_empty() {
        args.push("--x".into());
        args.push(req.params.csv_x.trim().to_string());
    }
    if !req.params.csv_y.trim().is_empty() {
        args.push("--y".into());
        args.push(req.params.csv_y.trim().to_string());
    }

    let stdout = gdal::run(&rscript, &args)?;
    // The helper reports failures on stdout with a zero exit in some R
    // builds, so the text is checked as well as the status.
    if let Some(line) = stdout.lines().find(|l| l.starts_with("ERROR: ")) {
        return Err(GdalError::BadOutput {
            program: "csv_to_layer.R".into(),
            detail: line.trim_start_matches("ERROR: ").to_string(),
        });
    }
    let detail = stdout
        .lines()
        .find(|l| l.starts_with("Wrote "))
        .unwrap_or("written")
        .to_string();
    let mut output = done(req, detail);
    for line in stdout.lines() {
        if let Some(w) = line.strip_prefix("WARNING: ") {
            output = output.with_warning(w.to_string());
        }
    }
    Ok(output)
}

/// Buffer, centroid, hull, dissolve and simplify, all via the OGR/GEOS
/// helper.
///
/// The interesting part is the buffer distance. GEOS works in the
/// coordinate system it is given, so buffering a layer in EPSG:4326 by "100"
/// produces a 100-*degree* buffer — roughly 11 000 km, which swallows a
/// continent. The old toolbox had no buffer at all; the trap is worth
/// handling properly rather than reproducing. When the layer is geographic
/// and the user asked for metres, the helper is told to project to the
/// appropriate UTM zone, buffer there, and come back.
fn geometry_op(req: &Request) -> gdal::Result<JobOutput> {
    let script = req.script_dir.join("vector_ops.py");
    if !script.is_file() {
        return Err(GdalError::BadOutput {
            program: "geoversegis".into(),
            detail: format!("helper script not found at {}", script.display()),
        });
    }
    let python = gdal::toolchain()
        .python
        .clone()
        .ok_or_else(|| GdalError::NotInstalled {
            program: "python3".into(),
        })?;

    let mut args: Vec<String> = vec![
        gdal::path_arg(&script)?.into(),
        "--operation".into(),
        req.tool.id.into(),
        "--input".into(),
        in_str(req)?.into(),
        "--output".into(),
        out_str(req)?.into(),
    ];
    if let Some(l) = &req.input_layer {
        args.push("--layer".into());
        args.push(l.clone());
    }

    let mut warnings: Vec<String> = Vec::new();

    match req.tool.id {
        "buffer" => {
            if req.params.buffer_distance == 0.0 {
                return Err(GdalError::BadOutput {
                    program: "geoversegis".into(),
                    detail: "a buffer distance of zero would leave the geometry unchanged".into(),
                });
            }
            args.push("--distance".into());
            args.push(req.params.buffer_distance.to_string());
            args.push("--segments".into());
            args.push(req.params.buffer_segments.max(2).to_string());
            apply_distance_unit(req, &mut args, &mut warnings)?;
        }
        "simplify" => {
            if !(req.params.simplify_tolerance > 0.0) {
                return Err(GdalError::BadOutput {
                    program: "geoversegis".into(),
                    detail: "the simplify tolerance must be greater than zero".into(),
                });
            }
            args.push("--distance".into());
            args.push(req.params.simplify_tolerance.to_string());
            apply_distance_unit(req, &mut args, &mut warnings)?;
        }
        "dissolve" => {
            let field = req.params.dissolve_field.trim();
            if !field.is_empty() {
                args.push("--field".into());
                args.push(field.to_string());
            }
        }
        _ => {}
    }

    let stdout = gdal::run(&python, &args)?;
    let detail = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !l.starts_with("WARNING: "))
        .unwrap_or("written")
        .to_string();
    let mut output = done(req, detail);
    for line in stdout.lines() {
        if let Some(w) = line.strip_prefix("WARNING: ") {
            output = output.with_warning(w.to_string());
        }
    }
    for w in warnings {
        output = output.with_warning(w);
    }
    Ok(output)
}

/// Decide how a distance in the parameters should reach GEOS.
fn apply_distance_unit(
    req: &Request,
    args: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> gdal::Result<()> {
    if req.params.buffer_unit == DistanceUnit::CrsUnits {
        return Ok(());
    }
    let Some(src) = &req.source_crs else {
        warnings.push(
            "The layer declares no CRS, so the distance was taken as raw coordinate units. \
             Assign a CRS for a distance in metres."
                .into(),
        );
        return Ok(());
    };
    match src.kind {
        CrsKind::Geographic => {
            // Let the helper choose the UTM zone from the data's own centre,
            // which it can compute exactly; GeoverseGIS only needs to ask for it.
            args.push("--metric-via-utm".into());
            warnings.push(format!(
                "{} is a geographic CRS, so the distance in metres was applied by projecting \
                 to the UTM zone covering the data, buffering, and projecting back.",
                src.code
            ));
        }
        CrsKind::Projected => {
            // Convert metres to the CRS's own linear unit, which is not
            // always metres: US survey feet differ by 2 parts in 10 000, and
            // state-plane data is full of them.
            if (src.meters_per_unit - 1.0).abs() > 1e-9 {
                args.push("--unit-scale".into());
                args.push((1.0 / src.meters_per_unit).to_string());
                warnings.push(format!(
                    "{} measures in {}, so the distance was converted from metres.",
                    src.code, src.unit
                ));
            }
        }
        CrsKind::Geocentric | CrsKind::Unknown => {
            warnings.push(format!(
                "GeoverseGIS cannot tell what units {} uses, so the distance was passed through \
                 unchanged. Check the result.",
                src.code
            ));
        }
    }
    Ok(())
}

/// Build the `--sensor-*` arguments that tell the index script how to turn
/// digital numbers into reflectance.
pub fn sensor_args(
    sensor: Option<&crate::sensors::SensorMetadata>,
    band_a: usize,
    band_b: usize,
) -> Vec<String> {
    use crate::sensors::SensorMetadata;
    let mut args = Vec::new();
    match sensor {
        Some(SensorMetadata::Sentinel2(p, _)) => {
            if let Some(q) = p.quantification {
                args.push("--scale".into());
                args.push((1.0 / q).to_string());
            }
            // Offsets are per band and keyed by the metadata's 0-based band
            // id, which is not the raster band index; the caller passes the
            // raster indices and we look up by position in the product's
            // band list when it is known.
            let offset_for = |raster_band: usize| -> Option<f64> {
                let name = p.bands.get(raster_band.saturating_sub(1))?;
                let id = crate::sensors::sentinel::band_name_to_id(name)?;
                p.add_offsets.get(&id).copied()
            };
            if let Some(a) = offset_for(band_a) {
                args.push("--offset-a".into());
                args.push(a.to_string());
            }
            if let Some(b) = offset_for(band_b) {
                args.push("--offset-b".into());
                args.push(b.to_string());
            }
        }
        Some(SensorMetadata::Landsat(s, _)) => {
            let push = |args: &mut Vec<String>, flag: &str, band: usize| {
                if let Some(r) = s.rescale.get(&(band as u32)) {
                    if let (Some(m), Some(a)) = (r.reflectance_mult, r.reflectance_add) {
                        args.push(format!("--{flag}-mult"));
                        args.push(m.to_string());
                        args.push(format!("--{flag}-add"));
                        args.push(a.to_string());
                    }
                }
            };
            push(&mut args, "a", band_a);
            push(&mut args, "b", band_b);
            if let Some(corr) = s.sun_correction() {
                // Collection 1 Level-1 reflectance needs the sun-angle
                // divisor; Collection 2 Level-2 products are already
                // corrected, so only apply it where the metadata says the
                // product is Level-1.
                let level1 = s
                    .processing_level
                    .as_deref()
                    .map(|l| l.to_ascii_uppercase().starts_with("L1"))
                    .unwrap_or(false);
                if level1 {
                    args.push("--sun-correction".into());
                    args.push(corr.to_string());
                }
            }
        }
        None => {}
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_export_extensions_follow_the_selected_driver() {
        let mut params = Params::default();
        for &(driver, extension) in EXPORT_FORMATS {
            params.export_format = driver;
            assert_eq!(
                find("vector_export").unwrap().result_extension(&params),
                extension
            );
            assert_eq!(
                find("raster_calculator").unwrap().result_extension(&params),
                "tif"
            );
        }
    }

    #[test]
    fn processing_tools_run_on_real_raster_vector_and_csv_inputs() {
        let t = gdal::toolchain();
        if !t.can_view_rasters() || !t.can_view_vectors() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("geoversegis-tool-smoke-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raster = dir.join("source.tif");
        gdal::run(
            "gdal_create",
            &[
                "-of",
                "GTiff",
                "-outsize",
                "8",
                "8",
                "-bands",
                "4",
                "-burn",
                "42",
                "-a_srs",
                "EPSG:3857",
                "-a_ullr",
                "0",
                "80",
                "80",
                "0",
                raster.to_str().unwrap(),
            ],
        )
        .unwrap();
        let geojson = dir.join("polygon.geojson");
        std::fs::write(&geojson,r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"test"},"geometry":{"type":"Polygon","coordinates":[[[10,10],[60,10],[60,60],[10,60],[10,10]]]}}]}"#).unwrap();
        let vector = dir.join("source.gpkg");
        gdal::run(
            "ogr2ogr",
            &[
                "-f",
                "GPKG",
                "-a_srs",
                "EPSG:3857",
                "-nln",
                "features",
                vector.to_str().unwrap(),
                geojson.to_str().unwrap(),
            ],
        )
        .unwrap();
        let csv = dir.join("sites.csv");
        std::fs::write(&csv, "name,lon,lat\nA,106.8,-6.2\n").unwrap();
        for tool in TOOLS {
            let available = match tool.needs {
                Needs::GdalCli | Needs::OgrCli => true,
                Needs::PythonGdal => t.python_gdal,
                Needs::Geos => t.can_run_geometry_ops(),
                Needs::RSpatial => t.can_run_r_spatial(),
            };
            if !available {
                continue;
            }
            let input = match tool.accepts {
                Accepts::Raster => raster.clone(),
                Accepts::Vector => vector.clone(),
                Accepts::Any => csv.clone(),
            };
            let output = dir.join(format!("{}.{}", tool.id, tool.output_ext));
            let mut params = Params::default();
            params.build_overviews = false;
            params.clip_extent = Some(Extent::new(15.0, 15.0, 55.0, 55.0));
            params.where_clause = "name = 'test'".into();
            params.csv_input = Some(csv.clone());
            params.csv_x = "lon".into();
            params.csv_y = "lat".into();
            let req = Request {
                tool,
                input,
                output: output.clone(),
                input_layer: if tool.accepts == Accepts::Vector {
                    Some("features".into())
                } else {
                    None
                },
                params,
                source_crs: Some(crs::parse("EPSG:3857").unwrap()),
                script_dir: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts")),
                sensor_args: vec![],
            };
            let mut jobs = crate::job::JobQueue::default();
            jobs.spawn(tool.name, move |ctx| execute(&req, &ctx));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                if let Some(finished) = jobs.poll().into_iter().next() {
                    assert!(
                        finished.result.is_ok(),
                        "{}: {:?}",
                        tool.id,
                        finished.result
                    );
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{} did not finish",
                    tool.id
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(output.exists(), "{} did not write its output", tool.id);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejecting_input_as_output_preserves_the_source() {
        let input = std::env::temp_dir().join(format!(
            "geoversegis-source-preservation-{}.tif",
            std::process::id()
        ));
        std::fs::write(&input, b"original source bytes").unwrap();
        let req = Request {
            tool: find("raster_convert").unwrap(),
            input: input.clone(),
            output: input.clone(),
            input_layer: None,
            params: Params::default(),
            source_crs: None,
            script_dir: PathBuf::new(),
            sensor_args: vec![],
        };
        let mut jobs = crate::job::JobQueue::default();
        jobs.spawn("check source preservation", move |ctx| execute(&req, &ctx));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(job) = jobs.poll().into_iter().next() {
                assert!(job.result.unwrap_err().contains("different from the input"));
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(std::fs::read(&input).unwrap(), b"original source bytes");
        std::fs::remove_file(input).unwrap();
    }

    #[test]
    fn every_tool_has_a_unique_id_and_a_description() {
        let mut ids: Vec<&str> = TOOLS.iter().map(|t| t.id).collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "tool ids must be unique");
        for t in TOOLS {
            assert!(!t.description.is_empty(), "{} has no description", t.id);
            assert!(!t.output_ext.is_empty(), "{} has no output extension", t.id);
            assert!(find(t.id).is_some());
        }
    }

    #[test]
    fn search_matches_name_category_and_description() {
        let buffer = find("buffer").unwrap();
        assert!(buffer.matches(""));
        assert!(buffer.matches("buf"));
        assert!(buffer.matches("BUFFER"));
        assert!(buffer.matches("geoprocessing"));
        assert!(buffer.matches("metres"));
        assert!(!buffer.matches("hillshade"));
    }

    #[test]
    fn conversion_tools_change_the_data_kind() {
        assert_eq!(find("polygonize").unwrap().produces(), LayerSource::Vector);
        assert_eq!(find("rasterize").unwrap().produces(), LayerSource::Raster);
        assert_eq!(find("buffer").unwrap().produces(), LayerSource::Vector);
        assert_eq!(find("slope").unwrap().produces(), LayerSource::Raster);
    }

    #[test]
    fn every_tool_has_a_glyph_and_most_are_distinct() {
        let mut glyphs = Vec::new();
        for t in TOOLS {
            let g = t.glyph();
            assert!(!g.is_empty(), "{} has no glyph", t.id);
            assert_ne!(g, "▸", "{} fell through to the default glyph", t.id);
            glyphs.push(g);
        }
        // A few are deliberately shared (both reprojections, both clips);
        // the rest should be their own.
        let mut unique = glyphs.clone();
        unique.sort_unstable();
        unique.dedup();
        assert!(
            unique.len() >= TOOLS.len() - 3,
            "too many tools share a glyph: {} distinct for {} tools",
            unique.len(),
            TOOLS.len()
        );
    }

    #[test]
    fn the_csv_tool_needs_no_selected_layer() {
        let t = find("csv_to_layer").unwrap();
        assert_eq!(t.accepts, Accepts::Any);
        assert!(!t.needs_selection(), "it brings its own input file");
        assert_eq!(t.produces(), LayerSource::Vector);
        assert_eq!(t.needs, Needs::RSpatial);
        // Every other tool does need one.
        for other in TOOLS.iter().filter(|o| o.id != "csv_to_layer") {
            assert!(other.needs_selection(), "{}", other.id);
        }
    }

    #[test]
    fn categories_are_listed_once_in_declaration_order() {
        let cats = categories();
        let mut sorted = cats.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(cats.len(), sorted.len());
        assert_eq!(cats[0], "Projections");
    }

    #[test]
    fn geos_tools_are_marked_as_needing_geos() {
        for id in ["buffer", "centroid", "convex_hull", "dissolve", "simplify"] {
            assert_eq!(find(id).unwrap().needs, Needs::Geos, "{id}");
        }
        assert_eq!(find("spectral_index").unwrap().needs, Needs::PythonGdal);
        assert_eq!(find("raster_reproject").unwrap().needs, Needs::GdalCli);
    }

    #[test]
    fn output_driver_follows_the_extension() {
        let args = ogr_output_args(Path::new("/x/out.geojson"), None);
        assert_eq!(args[1], "GeoJSON");
        assert_eq!(ogr_output_args(Path::new("/x/out.gpkg"), None)[1], "GPKG");
        assert_eq!(
            ogr_output_args(Path::new("/x/out.unknown"), None)[1],
            "GPKG",
            "an unrecognised extension falls back to GeoPackage"
        );
        // An explicit driver wins over the extension.
        assert_eq!(
            ogr_output_args(Path::new("/x/out.gpkg"), Some("FlatGeobuf"))[1],
            "FlatGeobuf"
        );
    }

    #[test]
    fn shapefile_output_forces_utf8() {
        let args = ogr_output_args(Path::new("/x/out.shp"), None);
        assert!(
            args.iter().any(|a| a == "ENCODING=UTF-8"),
            "shapefile attributes would otherwise be written in a legacy codepage"
        );
    }

    #[test]
    fn index_metadata_is_self_consistent() {
        for k in IndexKind::ALL {
            assert!(!k.id().is_empty());
            assert!(k.label().contains('—'));
            let (a, b) = k.band_labels();
            assert_ne!(a, b, "{:?} has the same label for both bands", k);
        }
        assert!(IndexKind::Evi.needs_blue());
        assert!(!IndexKind::Ndvi.needs_blue());
    }

    #[test]
    fn export_formats_pair_a_driver_with_an_extension() {
        for (driver, ext) in EXPORT_FORMATS {
            assert!(!driver.is_empty() && !ext.is_empty());
            let probe = PathBuf::from(format!("/x/out.{ext}"));
            let args = ogr_output_args(&probe, Some(driver));
            assert_eq!(&args[1], driver);
        }
    }

    #[test]
    fn gtiff_creation_options_respect_the_compress_flag() {
        let on = gtiff_creation(true);
        assert!(on.iter().any(|a| a == "COMPRESS=DEFLATE"));
        assert!(on.iter().any(|a| a == "PREDICTOR=2"));
        let off = gtiff_creation(false);
        assert!(!off.iter().any(|a| a == "COMPRESS=DEFLATE"));
        assert!(
            off.iter().any(|a| a == "BIGTIFF=IF_SAFER"),
            "uncompressed output is exactly where BigTIFF is needed"
        );
    }

    // ── the buffer-unit logic, which is where the real trap is ──

    fn req_with_crs(crs: Option<Crs>, unit: DistanceUnit) -> Request {
        Request {
            tool: find("buffer").unwrap(),
            input: PathBuf::from("/x/in.shp"),
            input_layer: None,
            output: PathBuf::from("/x/out.gpkg"),
            params: Params {
                buffer_unit: unit,
                ..Params::default()
            },
            source_crs: crs,
            script_dir: PathBuf::from("/x/scripts"),
            sensor_args: vec![],
        }
    }

    #[test]
    fn metres_on_a_geographic_layer_go_through_utm() {
        let req = req_with_crs(Some(Crs::wgs84()), DistanceUnit::Meters);
        let (mut args, mut warns) = (Vec::new(), Vec::new());
        apply_distance_unit(&req, &mut args, &mut warns).unwrap();
        assert!(
            args.iter().any(|a| a == "--metric-via-utm"),
            "buffering degrees by 100 would produce an 11 000 km buffer"
        );
        assert!(warns[0].contains("UTM"));
    }

    #[test]
    fn metres_on_a_metric_layer_need_no_conversion() {
        let req = req_with_crs(Some(Crs::utm(48, false)), DistanceUnit::Meters);
        let (mut args, mut warns) = (Vec::new(), Vec::new());
        apply_distance_unit(&req, &mut args, &mut warns).unwrap();
        assert!(args.is_empty(), "a metre is already a metre in UTM");
        assert!(warns.is_empty());
    }

    #[test]
    fn metres_on_a_survey_foot_layer_are_rescaled() {
        let req = req_with_crs(Some(crs::from_epsg(2227)), DistanceUnit::Meters);
        let (mut args, mut warns) = (Vec::new(), Vec::new());
        apply_distance_unit(&req, &mut args, &mut warns).unwrap();
        let i = args
            .iter()
            .position(|a| a == "--unit-scale")
            .expect("scale");
        let factor: f64 = args[i + 1].parse().unwrap();
        // 1 metre is about 3.2808 US survey feet.
        assert!((factor - 3.280_833_3).abs() < 1e-4, "got {factor}");
        assert!(warns[0].contains("ft"));
    }

    #[test]
    fn crs_units_mode_passes_the_distance_straight_through() {
        let req = req_with_crs(Some(Crs::wgs84()), DistanceUnit::CrsUnits);
        let (mut args, mut warns) = (Vec::new(), Vec::new());
        apply_distance_unit(&req, &mut args, &mut warns).unwrap();
        assert!(args.is_empty() && warns.is_empty());
    }

    #[test]
    fn a_layer_with_no_crs_gets_a_warning_not_a_silent_guess() {
        let req = req_with_crs(None, DistanceUnit::Meters);
        let (mut args, mut warns) = (Vec::new(), Vec::new());
        apply_distance_unit(&req, &mut args, &mut warns).unwrap();
        assert!(args.is_empty());
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("no CRS"));
    }

    #[test]
    fn an_unclassifiable_crs_is_flagged() {
        let req = req_with_crs(Some(crs::from_epsg(999_999)), DistanceUnit::Meters);
        let (mut args, mut warns) = (Vec::new(), Vec::new());
        apply_distance_unit(&req, &mut args, &mut warns).unwrap();
        assert!(args.is_empty());
        assert!(warns[0].contains("cannot tell"));
    }

    // ── sensor rescaling arguments ──

    #[test]
    fn sentinel_offsets_reach_the_index_script() {
        use crate::sensors::{sentinel, SensorMetadata};
        let mut p = sentinel::SentinelProduct {
            quantification: Some(10_000.0),
            bands: vec!["B04".into(), "B08".into()],
            ..Default::default()
        };
        p.add_offsets.insert(3, -1000.0); // B04
        p.add_offsets.insert(7, -1000.0); // B08
        let meta = SensorMetadata::Sentinel2(Box::new(p), PathBuf::from("/x/MTD.xml"));

        let args = sensor_args(Some(&meta), 1, 2);
        assert!(args.iter().any(|a| a == "--scale"));
        let i = args
            .iter()
            .position(|a| a == "--offset-a")
            .expect("offset a");
        assert_eq!(args[i + 1], "-1000");
        let j = args
            .iter()
            .position(|a| a == "--offset-b")
            .expect("offset b");
        assert_eq!(args[j + 1], "-1000");
    }

    #[test]
    fn landsat_level2_skips_the_sun_correction() {
        use crate::sensors::{landsat, SensorMetadata};
        let scene = landsat::parse(
            "SPACECRAFT_ID = \"LANDSAT_9\"\n\
             PROCESSING_LEVEL = \"L2SP\"\n\
             SUN_ELEVATION = 56.0\n\
             REFLECTANCE_MULT_BAND_4 = 2.75e-05\n\
             REFLECTANCE_ADD_BAND_4 = -0.2\n",
        );
        let meta = SensorMetadata::Landsat(Box::new(scene), PathBuf::from("/x/MTL.txt"));
        let args = sensor_args(Some(&meta), 4, 5);
        assert!(args.iter().any(|a| a == "--a-mult"));
        assert!(
            !args.iter().any(|a| a == "--sun-correction"),
            "Collection 2 Level-2 products are already sun-angle corrected; \
             applying it twice would bias the index"
        );
    }

    #[test]
    fn landsat_level1_applies_the_sun_correction() {
        use crate::sensors::{landsat, SensorMetadata};
        let scene = landsat::parse(
            "SPACECRAFT_ID = \"LANDSAT_8\"\n\
             PROCESSING_LEVEL = \"L1TP\"\n\
             SUN_ELEVATION = 56.0\n\
             REFLECTANCE_MULT_BAND_4 = 2.0e-05\n\
             REFLECTANCE_ADD_BAND_4 = -0.1\n",
        );
        let meta = SensorMetadata::Landsat(Box::new(scene), PathBuf::from("/x/MTL.txt"));
        let args = sensor_args(Some(&meta), 4, 5);
        let i = args
            .iter()
            .position(|a| a == "--sun-correction")
            .expect("sun correction");
        let v: f64 = args[i + 1].parse().unwrap();
        assert!((v - 34.0_f64.to_radians().cos()).abs() < 1e-9);
    }

    #[test]
    fn no_sensor_metadata_means_no_rescaling_arguments() {
        assert!(sensor_args(None, 1, 2).is_empty());
    }
}
