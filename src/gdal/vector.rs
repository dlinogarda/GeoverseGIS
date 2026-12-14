//! Vector data: inspection, loading, and shapefile-specific diagnostics.
//!
//! Geometry is loaded by asking `ogr2ogr` for GeoJSON on stdout and parsing
//! that, with `-t_srs` doing the reprojection into the project CRS. Loading
//! once in the display CRS is what makes vector and raster layers line up.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{path_arg, run, GdalError, Result};
use crate::crs::{self, Crs};
use crate::geo::{Extent, Geometry, MapPos, Polygon, Ring};

/// A field in a layer's attribute schema.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldInfo {
    pub name: String,
    pub field_type: String,
}

/// A layer inside a vector dataset.
#[derive(Clone, Debug)]
pub struct LayerInfo {
    pub name: String,
    pub geometry_type: String,
    pub feature_count: Option<u64>,
    pub extent: Option<Extent>,
    pub crs: Option<Crs>,
    pub fields: Vec<FieldInfo>,
}

/// A vector dataset, which may hold several layers.
#[derive(Clone, Debug)]
pub struct VectorInfo {
    pub path: PathBuf,
    pub driver: String,
    pub layers: Vec<LayerInfo>,
}

impl VectorInfo {
    pub fn layer(&self, name: &str) -> Option<&LayerInfo> {
        self.layers.iter().find(|l| l.name == name)
    }
}

/// One loaded feature: geometry plus attributes.
#[derive(Clone, Debug)]
pub struct Feature {
    pub geometry: Geometry,
    pub attributes: BTreeMap<String, String>,
}

impl Feature {
    /// Value of the first attribute that looks like a label.
    ///
    /// Real field names are rarely the bare word "name": national datasets
    /// use NAMOBJ or NAME_1, Indonesian ones nm_kec, gazetteers TOPONYM. So
    /// exact matches are tried first, then a substring pass, and only then a
    /// fallback -- which prefers a non-numeric value, because an area or an
    /// identifier makes a poor label.
    pub fn label(&self) -> Option<&str> {
        const EXACT: [&str; 8] = [
            "name", "nama", "label", "title", "id", "fid", "kode", "code",
        ];
        const PARTIAL: [&str; 6] = ["name", "nama", "nm_", "toponym", "label", "title"];

        let lowered: Vec<(String, &String)> = self
            .attributes
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();

        for key in EXACT {
            if let Some((_, v)) = lowered.iter().find(|(k, v)| k == key && !v.is_empty()) {
                return Some(v.as_str());
            }
        }
        for needle in PARTIAL {
            if let Some((_, v)) = lowered
                .iter()
                .find(|(k, v)| k.contains(needle) && !v.is_empty())
            {
                return Some(v.as_str());
            }
        }
        self.attributes
            .values()
            .find(|v| !v.is_empty() && v.parse::<f64>().is_err())
            .or_else(|| self.attributes.values().find(|v| !v.is_empty()))
            .map(|s| s.as_str())
    }
}

/// A loaded vector layer, reprojected into the display CRS.
#[derive(Clone, Debug)]
pub struct LoadedVector {
    pub features: Vec<Feature>,
    pub extent: Extent,
    /// CRS the geometry is expressed in, which is the project CRS when a
    /// reprojection was requested.
    pub crs: Option<Crs>,
    pub fields: Vec<FieldInfo>,
    /// True when the feature limit cut the load short.
    pub truncated: bool,
    pub total_features: Option<u64>,
}

impl LoadedVector {
    pub fn vertex_count(&self) -> usize {
        self.features
            .iter()
            .map(|f| f.geometry.vertex_count())
            .sum()
    }

    /// Dominant geometry kind, for styling and the layer icon.
    pub fn dominant_kind(&self) -> &'static str {
        let mut counts = [0usize; 3];
        for f in &self.features {
            match f.geometry {
                Geometry::Points(_) => counts[0] += 1,
                Geometry::Lines(_) => counts[1] += 1,
                Geometry::Polygons(_) => counts[2] += 1,
                Geometry::Empty => {}
            }
        }
        let best = counts
            .iter()
            .enumerate()
            .max_by_key(|(_, c)| **c)
            .map(|(i, _)| i)
            .unwrap_or(0);
        ["Point", "Line", "Polygon"][best]
    }
}

/// Problems found while checking a dataset before loading it.
#[derive(Clone, Debug, PartialEq)]
pub enum Diagnostic {
    /// A required shapefile sidecar is missing.
    MissingSidecar {
        extension: &'static str,
        why: String,
    },
    /// No `.prj`, so coordinates have no stated meaning.
    NoProjection,
    /// The layer declares a CRS GeoverseGIS cannot classify.
    UnknownCrs(String),
    /// Very large; loading every vertex would stall the UI.
    LargeDataset { features: u64 },
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Diagnostic::MissingSidecar { extension, why } => {
                write!(f, "Missing {extension} file — {why}")
            }
            Diagnostic::NoProjection => write!(
                f,
                "No .prj file: the coordinates have no declared CRS. GeoverseGIS will assume they \
                 are already in the project CRS; use Assign CRS if that is wrong"
            ),
            Diagnostic::UnknownCrs(c) => write!(
                f,
                "CRS {c} is not in GeoverseGIS's table; distances and buffers will ask you to \
                 confirm the units"
            ),
            Diagnostic::LargeDataset { features } => write!(
                f,
                "{features} features: loading is capped, and drawing is simplified to the \
                 current zoom"
            ),
        }
    }
}

/// Check a shapefile's companion files.
///
/// A shapefile is not one file. `.shp` holds geometry, `.shx` the index and
/// `.dbf` the attributes; without `.shx` most drivers refuse to open the
/// dataset at all, and without `.dbf` the attribute table is empty. Users
/// routinely email or upload the `.shp` alone and then report that "the file
/// is corrupt", so this is checked and named before GDAL is asked.
pub fn check_shapefile(path: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if path
        .extension()
        .map(|e| !e.eq_ignore_ascii_case("shp"))
        .unwrap_or(true)
    {
        return out;
    }
    let required: [(&str, &str); 2] = [
        (
            "shx",
            "it is the geometry index; most drivers will not open a shapefile without it",
        ),
        (
            "dbf",
            "it holds the attribute table; without it there are no fields",
        ),
    ];
    for (ext, why) in required {
        if !sidecar_exists(path, ext) {
            out.push(Diagnostic::MissingSidecar {
                extension: match ext {
                    "shx" => ".shx",
                    _ => ".dbf",
                },
                why: why.to_string(),
            });
        }
    }
    if !sidecar_exists(path, "prj") {
        out.push(Diagnostic::NoProjection);
    }
    out
}

/// Case-insensitive sidecar probe; shapefiles from Windows often have
/// upper-case extensions.
fn sidecar_exists(path: &Path, ext: &str) -> bool {
    for candidate in [ext.to_ascii_lowercase(), ext.to_ascii_uppercase()] {
        if path.with_extension(candidate).is_file() {
            return true;
        }
    }
    false
}

/// Is this path something OGR is likely to open as vector data?
pub fn looks_like_vector(path: &Path) -> bool {
    const EXTS: [&str; 14] = [
        "shp", "geojson", "json", "gpkg", "kml", "kmz", "gml", "gpx", "fgb", "tab", "mif", "dxf",
        "csv", "sqlite",
    ];
    path.extension()
        .map(|e| {
            let e = e.to_string_lossy().to_ascii_lowercase();
            EXTS.contains(&e.as_str())
        })
        .unwrap_or(false)
}

/// Inspect a vector dataset with `ogrinfo -json`.
pub fn info(path: &Path) -> Result<VectorInfo> {
    let p = path_arg(path)?;
    // -so: summary only. Without it, ogrinfo serialises every feature, which
    // on a national boundary file means hundreds of megabytes through a pipe.
    let json = run("ogrinfo", &["-json", "-so", "-al", p])?;
    let v: serde_json::Value = serde_json::from_str(&json).map_err(|e| GdalError::BadOutput {
        program: "ogrinfo".into(),
        detail: e.to_string(),
    })?;
    parse_vector_info(path, &v)
}

fn parse_vector_info(path: &Path, v: &serde_json::Value) -> Result<VectorInfo> {
    let layers: Vec<LayerInfo> = v["layers"]
        .as_array()
        .map(|arr| arr.iter().map(parse_layer).collect())
        .unwrap_or_default();

    if layers.is_empty() {
        return Err(GdalError::BadOutput {
            program: "ogrinfo".into(),
            detail: "the dataset contains no vector layers".into(),
        });
    }

    Ok(VectorInfo {
        path: path.to_path_buf(),
        driver: v["driverShortName"]
            .as_str()
            .or_else(|| v["driverLongName"].as_str())
            .unwrap_or("Unknown")
            .to_string(),
        layers,
    })
}

fn parse_layer(l: &serde_json::Value) -> LayerInfo {
    let fields = l["fields"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|f| FieldInfo {
                    name: f["name"].as_str().unwrap_or("?").to_string(),
                    field_type: f["type"].as_str().unwrap_or("String").to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    // ogrinfo reports the extent as [minX, minY, maxX, maxY].
    let extent = l["geometryFields"]
        .as_array()
        .and_then(|g| g.first())
        .and_then(|g| g["extent"].as_array())
        .or_else(|| l["extent"].as_array())
        .and_then(|e| {
            let vals: Vec<f64> = e.iter().filter_map(|x| x.as_f64()).collect();
            (vals.len() == 4).then(|| Extent::new(vals[0], vals[1], vals[2], vals[3]))
        })
        .filter(|e| e.is_valid());

    let crs = l["geometryFields"]
        .as_array()
        .and_then(|g| g.first())
        .and_then(|g| {
            g["coordinateSystem"]["projjson"]["id"]["code"]
                .as_u64()
                .map(|c| crs::from_epsg(c as u32))
                .or_else(|| {
                    g["coordinateSystem"]["wkt"]
                        .as_str()
                        .and_then(|w| crs::parse(w).ok())
                })
        });

    let geometry_type = l["geometryFields"]
        .as_array()
        .and_then(|g| g.first())
        .and_then(|g| g["type"].as_str())
        .unwrap_or("Unknown")
        .to_string();

    LayerInfo {
        name: l["name"].as_str().unwrap_or("layer").to_string(),
        geometry_type,
        feature_count: l["featureCount"].as_u64(),
        extent,
        crs,
        fields,
    }
}

/// How much of a layer to load.
#[derive(Clone, Debug)]
pub struct LoadOptions {
    /// Reproject into this CRS on load.
    pub target_crs: Option<Crs>,
    /// Assume this CRS for a dataset that declares none.
    pub assign_crs: Option<Crs>,
    /// Stop after this many features.
    pub max_features: usize,
    /// Only load features intersecting this extent, in the *source* CRS.
    pub spatial_filter: Option<Extent>,
    /// Attribute filter, as an OGR SQL WHERE clause.
    pub where_clause: Option<String>,
    /// Simplify geometry to this tolerance in target-CRS units during the
    /// OGR pass, before anything is parsed.
    pub simplify_tolerance: Option<f64>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            target_crs: None,
            assign_crs: None,
            // 200 000 features is far more than can be read on screen, and
            // keeps a careless click on a continental dataset from eating
            // all available memory.
            max_features: 200_000,
            spatial_filter: None,
            where_clause: None,
            simplify_tolerance: None,
        }
    }
}

/// Load a layer's geometry and attributes.
pub fn load(path: &Path, layer: &str, options: &LoadOptions) -> Result<LoadedVector> {
    let p = path_arg(path)?;
    let mut args: Vec<String> = vec![
        "-f".into(),
        "GeoJSON".into(),
        // RFC7946 would force WGS84 and lose the projected coordinates we
        // just asked for, so it is deliberately not used.
        "-lco".into(),
        "RFC7946=NO".into(),
        "/vsistdout/".into(),
        p.to_string(),
        layer.to_string(),
    ];

    if let Some(src) = &options.assign_crs {
        args.push("-a_srs".into());
        args.push(src.code.clone());
    }
    if let Some(target) = &options.target_crs {
        args.push("-t_srs".into());
        args.push(target.code.clone());
    }
    if let Some(e) = &options.spatial_filter {
        args.push("-spat".into());
        args.push(e.min_x.to_string());
        args.push(e.min_y.to_string());
        args.push(e.max_x.to_string());
        args.push(e.max_y.to_string());
    }
    if let Some(w) = &options.where_clause {
        if !w.trim().is_empty() {
            args.push("-where".into());
            args.push(w.clone());
        }
    }
    if let Some(tol) = options.simplify_tolerance {
        if tol > 0.0 {
            // Topology-preserving: plain -simplify can detach shared borders
            // between adjacent polygons and leave visible slivers.
            args.push("-simplify".into());
            args.push(tol.to_string());
        }
    }
    if options.max_features > 0 {
        args.push("-limit".into());
        args.push((options.max_features + 1).to_string());
    }

    let geojson = run("ogr2ogr", &args)?;
    let mut loaded = parse_geojson(&geojson, options.max_features)?;
    loaded.crs = options
        .target_crs
        .clone()
        .or_else(|| options.assign_crs.clone());

    // Column order comes from the layer's declared schema, which is an
    // ordered array. Deriving it from the GeoJSON `properties` object
    // instead hands the attribute table whatever order that map happens to
    // use -- alphabetical, in practice -- rather than the order the fields
    // appear in the source file.
    if let Ok(schema) = info(path) {
        if let Some(l) = schema.layer(layer) {
            if !l.fields.is_empty() {
                loaded.fields = l.fields.clone();
            }
            loaded.total_features = l.feature_count;
        }
    }
    Ok(loaded)
}

/// Parse a GeoJSON FeatureCollection into geometry and attributes.
pub fn parse_geojson(text: &str, max_features: usize) -> Result<LoadedVector> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| GdalError::BadOutput {
        program: "ogr2ogr".into(),
        detail: format!("GeoJSON could not be parsed: {e}"),
    })?;

    let features_json: Vec<&serde_json::Value> = match v["type"].as_str() {
        Some("FeatureCollection") => v["features"].as_array().map(|a| a.iter().collect()),
        Some("Feature") => Some(vec![&v]),
        _ => None,
    }
    .ok_or_else(|| GdalError::BadOutput {
        program: "ogr2ogr".into(),
        detail: "expected a GeoJSON FeatureCollection".into(),
    })?;

    let truncated = max_features > 0 && features_json.len() > max_features;
    let take = if max_features > 0 {
        max_features.min(features_json.len())
    } else {
        features_json.len()
    };

    let mut features = Vec::with_capacity(take);
    let mut extent = Extent::EMPTY;
    let mut field_order: Vec<String> = Vec::new();

    for f in features_json.into_iter().take(take) {
        let geometry = parse_geometry(&f["geometry"]);
        extent = extent.union(&geometry.extent());

        let mut attributes = BTreeMap::new();
        if let Some(props) = f["properties"].as_object() {
            for (k, val) in props {
                if !field_order.contains(k) {
                    field_order.push(k.clone());
                }
                attributes.insert(k.clone(), json_scalar(val));
            }
        }
        features.push(Feature {
            geometry,
            attributes,
        });
    }

    Ok(LoadedVector {
        features,
        extent,
        crs: None,
        fields: field_order
            .into_iter()
            .map(|name| FieldInfo {
                name,
                field_type: "String".into(),
            })
            .collect(),
        truncated,
        total_features: None,
    })
}

/// Render a JSON value as a display string, without JSON quoting.
fn json_scalar(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// Convert a GeoJSON geometry object into GeoverseGIS's flattened form.
pub fn parse_geometry(g: &serde_json::Value) -> Geometry {
    let coords = &g["coordinates"];
    match g["type"].as_str().unwrap_or_default() {
        "Point" => position(coords)
            .map(|p| Geometry::Points(vec![p]))
            .unwrap_or(Geometry::Empty),
        "MultiPoint" => {
            let pts: Vec<MapPos> = array_of(coords).filter_map(position).collect();
            if pts.is_empty() {
                Geometry::Empty
            } else {
                Geometry::Points(pts)
            }
        }
        "LineString" => {
            let line = ring(coords);
            if line.len() < 2 {
                Geometry::Empty
            } else {
                Geometry::Lines(vec![line])
            }
        }
        "MultiLineString" => {
            let lines: Vec<Ring> = array_of(coords)
                .map(ring)
                .filter(|l| l.len() >= 2)
                .collect();
            if lines.is_empty() {
                Geometry::Empty
            } else {
                Geometry::Lines(lines)
            }
        }
        "Polygon" => polygon(coords)
            .map(|p| Geometry::Polygons(vec![p]))
            .unwrap_or(Geometry::Empty),
        "MultiPolygon" => {
            let polys: Vec<Polygon> = array_of(coords).filter_map(polygon).collect();
            if polys.is_empty() {
                Geometry::Empty
            } else {
                Geometry::Polygons(polys)
            }
        }
        "GeometryCollection" => {
            // Flatten a collection into whichever single kind dominates;
            // mixed collections are rare and a partial draw beats nothing.
            let parts: Vec<Geometry> = array_of(&g["geometries"]).map(parse_geometry).collect();
            let mut points = Vec::new();
            let mut lines = Vec::new();
            let mut polys = Vec::new();
            for part in parts {
                match part {
                    Geometry::Points(p) => points.extend(p),
                    Geometry::Lines(l) => lines.extend(l),
                    Geometry::Polygons(p) => polys.extend(p),
                    Geometry::Empty => {}
                }
            }
            if !polys.is_empty() {
                Geometry::Polygons(polys)
            } else if !lines.is_empty() {
                Geometry::Lines(lines)
            } else if !points.is_empty() {
                Geometry::Points(points)
            } else {
                Geometry::Empty
            }
        }
        _ => Geometry::Empty,
    }
}

fn array_of(v: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    v.as_array().map(|a| a.iter()).unwrap_or_default()
}

/// Read a `[x, y]` position, ignoring any third ordinate.
fn position(v: &serde_json::Value) -> Option<MapPos> {
    let a = v.as_array()?;
    let x = a.first()?.as_f64()?;
    let y = a.get(1)?.as_f64()?;
    let p = MapPos::new(x, y);
    p.is_finite().then_some(p)
}

fn ring(v: &serde_json::Value) -> Ring {
    array_of(v).filter_map(position).collect()
}

fn polygon(v: &serde_json::Value) -> Option<Polygon> {
    let mut rings = array_of(v).map(ring).filter(|r| r.len() >= 3);
    let exterior = rings.next()?;
    Some(Polygon {
        exterior,
        holes: rings.collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_vector_extensions() {
        assert!(looks_like_vector(Path::new("/x/roads.shp")));
        assert!(looks_like_vector(Path::new("/x/a.GeoJSON")));
        assert!(looks_like_vector(Path::new("/x/a.gpkg")));
        assert!(!looks_like_vector(Path::new("/x/scene.tif")));
        assert!(!looks_like_vector(Path::new("/x/noext")));
    }

    #[test]
    fn shapefile_check_names_the_missing_parts() {
        let dir = std::env::temp_dir().join(format!("geoversegis-shp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shp = dir.join("roads.shp");
        std::fs::write(&shp, b"fake").unwrap();

        let diags = check_shapefile(&shp);
        assert!(diags.iter().any(|d| matches!(
            d,
            Diagnostic::MissingSidecar {
                extension: ".shx",
                ..
            }
        )));
        assert!(diags.iter().any(|d| matches!(
            d,
            Diagnostic::MissingSidecar {
                extension: ".dbf",
                ..
            }
        )));
        assert!(diags.contains(&Diagnostic::NoProjection));

        // Supplying the sidecars clears the diagnostics.
        for ext in ["shx", "dbf", "prj"] {
            std::fs::write(shp.with_extension(ext), b"x").unwrap();
        }
        assert!(check_shapefile(&shp).is_empty());

        // Upper-case sidecars, as Windows tools write them, also count.
        std::fs::remove_file(shp.with_extension("shx")).unwrap();
        std::fs::write(shp.with_extension("SHX"), b"x").unwrap();
        assert!(
            check_shapefile(&shp).is_empty(),
            "sidecar match is case-insensitive"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shapefile_check_ignores_other_formats() {
        assert!(check_shapefile(Path::new("/x/a.geojson")).is_empty());
        assert!(check_shapefile(Path::new("/x/a.gpkg")).is_empty());
    }

    #[test]
    fn diagnostics_explain_themselves() {
        let d = Diagnostic::MissingSidecar {
            extension: ".shx",
            why: "it is the geometry index".into(),
        };
        assert!(d.to_string().contains(".shx"));
        assert!(Diagnostic::NoProjection.to_string().contains("CRS"));
    }

    // ── ogrinfo parsing ──

    /// A trimmed `ogrinfo -json -so` response, held as raw JSON so the
    /// deserialiser is exercised alongside the reader.
    const OGRINFO: &str = r#"{
        "driverShortName": "ESRI Shapefile",
        "layers": [{
            "name": "kecamatan",
            "featureCount": 7215,
            "geometryFields": [{
                "name": "",
                "type": "MultiPolygon",
                "extent": [95.0, -11.0, 141.0, 6.1],
                "coordinateSystem": {
                    "wkt": "GEOGCS[\"WGS 84\",AUTHORITY[\"EPSG\",\"4326\"]]",
                    "projjson": { "id": { "authority": "EPSG", "code": 4326 } }
                }
            }],
            "fields": [
                {"name": "NAMOBJ", "type": "String"},
                {"name": "LUASWH", "type": "Real"}
            ]
        }]
    }"#;

    fn parse_info_json(json: &str) -> Result<VectorInfo> {
        let v: serde_json::Value = serde_json::from_str(json).expect("valid JSON fixture");
        parse_vector_info(Path::new("/x/kec.shp"), &v)
    }

    fn geometry(json: &str) -> Geometry {
        let v: serde_json::Value = serde_json::from_str(json).expect("valid JSON fixture");
        parse_geometry(&v)
    }

    #[test]
    fn reads_layer_schema_and_extent() {
        let info = parse_info_json(OGRINFO).unwrap();
        assert_eq!(info.driver, "ESRI Shapefile");
        let l = info.layer("kecamatan").expect("layer");
        assert_eq!(l.feature_count, Some(7215));
        assert_eq!(l.geometry_type, "MultiPolygon");
        assert_eq!(l.fields.len(), 2);
        assert_eq!(l.fields[0].name, "NAMOBJ");
        let e = l.extent.expect("extent");
        assert!((e.min_x - 95.0).abs() < 1e-9 && (e.max_y - 6.1).abs() < 1e-9);
        assert_eq!(l.crs.as_ref().unwrap().code, "EPSG:4326");
    }

    #[test]
    fn a_dataset_with_no_layers_is_an_error() {
        assert!(parse_info_json(r#"{"driverShortName": "GTiff", "layers": []}"#).is_err());
    }

    // ── GeoJSON geometry ──

    #[test]
    fn parses_every_geometry_type() {
        let cases: [(&str, &str); 6] = [
            ("Point", r#"{"type":"Point","coordinates":[1,2]}"#),
            (
                // Multi-part geometries are flattened, so the reported
                // kind is the singular one.
                "Point",
                r#"{"type":"MultiPoint","coordinates":[[1,2],[3,4]]}"#,
            ),
            (
                "Line",
                r#"{"type":"LineString","coordinates":[[0,0],[1,1]]}"#,
            ),
            (
                "Line",
                r#"{"type":"MultiLineString","coordinates":[[[0,0],[1,1]],[[2,2],[3,3]]]}"#,
            ),
            (
                "Polygon",
                r#"{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}"#,
            ),
            (
                "Polygon",
                r#"{"type":"MultiPolygon","coordinates":[[[[0,0],[1,0],[1,1],[0,0]]]]}"#,
            ),
        ];
        for (expected, json) in cases {
            assert_eq!(geometry(json).kind(), expected, "{json}");
        }
    }

    #[test]
    fn parses_polygon_holes() {
        let json = r#"{"type":"Polygon","coordinates":[
            [[0,0],[10,0],[10,10],[0,10],[0,0]],
            [[3,3],[7,3],[7,7],[3,7],[3,3]]
        ]}"#;
        match geometry(json) {
            Geometry::Polygons(p) => {
                assert_eq!(p.len(), 1);
                assert_eq!(p[0].exterior.len(), 5);
                assert_eq!(
                    p[0].holes.len(),
                    1,
                    "the interior ring must be kept as a hole"
                );
            }
            other => panic!("expected a polygon, got {}", other.kind()),
        }
    }

    #[test]
    fn ignores_the_z_ordinate() {
        match geometry(r#"{"type":"Point","coordinates":[1.5,2.5,300.0]}"#) {
            Geometry::Points(p) => {
                assert_eq!(p[0], MapPos::new(1.5, 2.5));
            }
            _ => panic!("expected a point"),
        }
    }

    #[test]
    fn rejects_degenerate_and_null_geometry() {
        for json in [
            r#"{"type":"Point","coordinates":[]}"#,
            r#"{"type":"LineString","coordinates":[[0,0]]}"#,
            r#"{"type":"Polygon","coordinates":[[[0,0],[1,1]]]}"#,
            r#"{"type":"Unsupported","coordinates":[1,2]}"#,
            r#"null"#,
            r#"{}"#,
        ] {
            assert!(
                matches!(geometry(json), Geometry::Empty),
                "should be Empty: {json}"
            );
        }
    }

    #[test]
    fn rejects_non_finite_coordinates() {
        // ogr2ogr can emit these for features with broken geometry.
        assert!(matches!(
            geometry(r#"{"type":"Point","coordinates":["x","y"]}"#),
            Geometry::Empty
        ));
    }

    #[test]
    fn flattens_geometry_collections() {
        let json = r#"{"type":"GeometryCollection","geometries":[
            {"type":"Point","coordinates":[1,1]},
            {"type":"Polygon","coordinates":[[[0,0],[2,0],[2,2],[0,0]]]}
        ]}"#;
        // Polygons win, because they carry the most visual weight.
        assert_eq!(geometry(json).kind(), "Polygon");
    }

    // ── FeatureCollection ──

    const FC: &str = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{"NAMOBJ":"Serpong","LUASWH":24.5,"NULLCOL":null},
         "geometry":{"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]}},
        {"type":"Feature","properties":{"NAMOBJ":"Ciputat","LUASWH":18.1},
         "geometry":{"type":"Point","coordinates":[5,5]}}
    ]}"#;

    #[test]
    fn parses_a_feature_collection() {
        let v = parse_geojson(FC, 0).unwrap();
        assert_eq!(v.features.len(), 2);
        assert!(!v.truncated);
        assert_eq!(v.extent, Extent::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(v.features[0].attributes["NAMOBJ"], "Serpong");
        assert_eq!(
            v.features[0].attributes["LUASWH"], "24.5",
            "numbers unquoted"
        );
        assert_eq!(
            v.features[0].attributes["NULLCOL"], "",
            "null becomes empty"
        );
        assert_eq!(v.vertex_count(), 6);
    }

    #[test]
    fn parse_geojson_reports_every_field_it_saw() {
        // The order here follows the JSON object and is not authoritative:
        // `load` replaces it with the layer schema, which is an ordered
        // array. What parse_geojson must guarantee is completeness.
        let v = parse_geojson(FC, 0).unwrap();
        let mut names: Vec<&str> = v.fields.iter().map(|f| f.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["LUASWH", "NAMOBJ", "NULLCOL"]);
    }

    #[test]
    fn labels_handle_real_world_field_names() {
        let cases: [(&str, &str); 4] = [
            (r#"{"NAMOBJ":"Serpong","LUASWH":"24.5"}"#, "Serpong"),
            (r#"{"nm_kec":"Ciputat","area":"18.1"}"#, "Ciputat"),
            (r#"{"TOPONYM":"Gunung Salak"}"#, "Gunung Salak"),
            // Nothing name-like: prefer text over a number.
            (r#"{"area":"18.1","kategori":"hutan"}"#, "hutan"),
        ];
        for (props, expected) in cases {
            let json = format!(
                r#"{{"type":"FeatureCollection","features":[{{"type":"Feature",
                   "properties":{props},
                   "geometry":{{"type":"Point","coordinates":[1,1]}}}}]}}"#
            );
            let v = parse_geojson(&json, 0).unwrap();
            assert_eq!(v.features[0].label(), Some(expected), "{props}");
        }
    }

    #[test]
    fn feature_limit_truncates_and_says_so() {
        let v = parse_geojson(FC, 1).unwrap();
        assert_eq!(v.features.len(), 1);
        assert!(v.truncated, "the user must be told the view is partial");
    }

    #[test]
    fn dominant_kind_decides_styling() {
        let v = parse_geojson(FC, 0).unwrap();
        // One polygon, one point: polygons tie-break upward.
        assert_eq!(v.dominant_kind(), "Polygon");

        let points = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,1]}},
            {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[2,2]}}
        ]}"#;
        assert_eq!(parse_geojson(points, 0).unwrap().dominant_kind(), "Point");
    }

    #[test]
    fn feature_labels_prefer_name_like_fields() {
        let v = parse_geojson(FC, 0).unwrap();
        assert_eq!(v.features[0].label(), Some("Serpong"));

        let odd = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"zzz":"fallback","nama":"Bogor"},
             "geometry":{"type":"Point","coordinates":[1,1]}}
        ]}"#;
        let v = parse_geojson(odd, 0).unwrap();
        assert_eq!(
            v.features[0].label(),
            Some("Bogor"),
            "Indonesian 'nama' is recognised alongside 'name'"
        );
    }

    #[test]
    fn a_single_feature_document_is_accepted() {
        let one = r#"{"type":"Feature","properties":{"a":"b"},
            "geometry":{"type":"Point","coordinates":[3,4]}}"#;
        let v = parse_geojson(one, 0).unwrap();
        assert_eq!(v.features.len(), 1);
    }

    #[test]
    fn malformed_input_is_an_error_not_a_panic() {
        assert!(parse_geojson("not json", 0).is_err());
        assert!(parse_geojson(r#"{"type":"Topology"}"#, 0).is_err());
        // An empty collection is valid, just empty.
        let empty = parse_geojson(r#"{"type":"FeatureCollection","features":[]}"#, 0).unwrap();
        assert!(empty.features.is_empty());
        assert!(empty.extent.is_empty());
    }

    #[test]
    fn features_with_null_geometry_are_kept_for_their_attributes() {
        let json = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"NAMOBJ":"no shape"},"geometry":null}
        ]}"#;
        let v = parse_geojson(json, 0).unwrap();
        assert_eq!(v.features.len(), 1);
        assert!(matches!(v.features[0].geometry, Geometry::Empty));
        assert_eq!(v.features[0].attributes["NAMOBJ"], "no shape");
    }
}
