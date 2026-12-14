//! Versioned project files reference data; they never copy or overwrite it.
use crate::{
    crs,
    layer::{Layer, LayerSet, LayerSource, VectorStyle},
    transform::MapView,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    format: String,
    version: u32,
    pub crs: String,
    pub center: [f64; 2],
    pub units_per_px: f64,
    pub selected: Option<usize>,
    pub layers: Vec<SavedLayer>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLayer {
    pub path: PathBuf,
    pub source: LayerSource,
    pub sub_layer: Option<String>,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    pub vector_style: Option<VectorStyle>,
    pub raster_bands: Vec<usize>,
    pub stretch_percent: f64,
}

impl Document {
    pub fn capture(layers: &LayerSet, view: &MapView, crs: &str) -> Self {
        let selected = layers.iter().position(|l| Some(l.id) == layers.selected);
        Self {
            format: "geoversegis-project".into(),
            version: 1,
            crs: crs.into(),
            center: [view.center.x, view.center.y],
            units_per_px: view.units_per_px,
            selected,
            layers: layers
                .iter()
                .map(|l| SavedLayer {
                    path: l.path.canonicalize().unwrap_or_else(|_| absolute(&l.path)),
                    source: l.source(),
                    sub_layer: l.as_vector().map(|v| v.layer_name.clone()),
                    name: l.name.clone(),
                    visible: l.visible,
                    opacity: l.opacity,
                    vector_style: l.as_vector().map(|v| v.style.clone()),
                    raster_bands: l
                        .as_raster()
                        .map(|r| r.display_bands.clone())
                        .unwrap_or_default(),
                    stretch_percent: l.as_raster().map(|r| r.stretch_percent).unwrap_or(2.0),
                })
                .collect(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.format != "geoversegis-project" || self.version != 1 {
            return Err("Unsupported GeoverseGIS project format or version.".into());
        }
        crs::parse(&self.crs).map_err(|e| e.to_string())?;
        if !self.center.iter().all(|v| v.is_finite())
            || !self.units_per_px.is_finite()
            || self.units_per_px <= 0.0
        {
            return Err("Project contains an invalid map view.".into());
        }
        if self.selected.is_some_and(|i| i >= self.layers.len()) {
            return Err("Project contains an invalid selected layer.".into());
        }
        for layer in &self.layers {
            if !layer.opacity.is_finite()
                || !(0.0..=1.0).contains(&layer.opacity)
                || !layer.stretch_percent.is_finite()
                || !(0.0..50.0).contains(&layer.stretch_percent)
                || !matches!(layer.raster_bands.len(), 0 | 1 | 3)
                || layer.raster_bands.contains(&0)
            {
                return Err(format!("Invalid display settings for {}", layer.name));
            }
            if let Some(style) = &layer.vector_style {
                if !style.stroke_width.is_finite()
                    || style.stroke_width < 0.0
                    || !style.point_radius.is_finite()
                    || style.point_radius < 0.0
                {
                    return Err(format!("Invalid vector style for {}", layer.name));
                }
            }
        }
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let bytes =
            std::fs::read(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let mut doc: Self =
            serde_json::from_slice(&bytes).map_err(|e| format!("Invalid project: {e}"))?;
        doc.validate()?;
        let base = absolute(path)
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf();
        for layer in &mut doc.layers {
            if layer.path.is_relative() {
                layer.path = base.join(&layer.path);
            }
            if !layer.path.is_file() {
                return Err(format!(
                    "Project layer is missing: {}. The current project was kept.",
                    layer.path.display()
                ));
            }
        }
        Ok(doc)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let path = absolute(path);
        if self.layers.iter().any(|l| {
            l.path.canonicalize().unwrap_or_else(|_| absolute(&l.path))
                == path.canonicalize().unwrap_or_else(|_| path.clone())
        }) {
            return Err("A project file cannot overwrite a source layer.".into());
        }
        let parent = path.parent().ok_or("Invalid project filename")?;
        let mut portable = self.clone();
        for layer in &mut portable.layers {
            if let Ok(relative) = layer.path.strip_prefix(parent) {
                layer.path = relative.to_path_buf();
            }
        }
        let bytes = serde_json::to_vec_pretty(&portable).map_err(|e| e.to_string())?;
        // Stage beside the target so rename is atomic on the same filesystem.
        let temp = parent.join(format!(
            ".geoversegis-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let result = (|| {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|e| e.to_string())?;
            file.write_all(&bytes)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            std::fs::rename(&temp, &path).map_err(|e| e.to_string())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    }
}

impl SavedLayer {
    pub fn apply(&self, layer: &mut Layer) {
        layer.name = self.name.clone();
        layer.visible = self.visible;
        layer.opacity = self.opacity;
        if let (Some(vector), Some(style)) = (layer.as_vector_mut(), &self.vector_style) {
            vector.style = style.clone();
        }
        if let Some(raster) = layer.as_raster_mut() {
            raster.display_bands = self.raster_bands.clone();
            raster.stretch_percent = self.stretch_percent;
        }
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn empty() -> Document {
        Document::capture(&LayerSet::default(), &MapView::default(), "EPSG:4326")
    }

    #[test]
    fn malformed_and_future_projects_are_rejected() {
        let mut doc = empty();
        doc.version = 99;
        assert!(doc.validate().is_err());
        doc = empty();
        doc.units_per_px = 0.0;
        assert!(doc.validate().is_err());
        doc = empty();
        doc.center[0] = f64::NAN;
        assert!(doc.validate().is_err());
        doc = empty();
        doc.selected = Some(0);
        assert!(doc.validate().is_err());
        doc = empty();
        doc.crs = "invalid CRS".into();
        assert!(doc.validate().is_err());
    }

    #[test]
    fn project_paths_are_portable_and_cannot_overwrite_source_data() {
        let dir =
            std::env::temp_dir().join(format!("geoversegis-project-paths-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let source = dir.join("data/source.tif");
        std::fs::write(&source, b"source").unwrap();
        let mut doc = empty();
        doc.layers.push(SavedLayer {
            path: source.clone(),
            source: LayerSource::Raster,
            sub_layer: None,
            name: "raster".into(),
            visible: false,
            opacity: 0.4,
            vector_style: None,
            raster_bands: vec![1],
            stretch_percent: 2.0,
        });
        let path = dir.join("map.gvg");
        doc.write(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("data/source.tif"));
        assert!(!saved.contains(&dir.to_string_lossy().into_owned()));
        assert_eq!(Document::read(&path).unwrap(), doc);
        assert!(doc.write(&source).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"source");
        // A moved directory still resolves its relative source paths.
        let moved = dir.with_extension("moved");
        std::fs::rename(&dir, &moved).unwrap();
        let restored = Document::read(&moved.join("map.gvg")).unwrap();
        assert_eq!(restored.layers[0].path, moved.join("data/source.tif"));
        std::fs::remove_file(moved.join("data/source.tif")).unwrap();
        assert!(Document::read(&moved.join("map.gvg"))
            .unwrap_err()
            .contains("missing"));
        std::fs::remove_dir_all(moved).unwrap();
    }
}
