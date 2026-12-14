//! The layer model.
//!
//! A layer owns its data, its style, and — crucially — its extent in the
//! project CRS. The previous version stored only a texture and drew every
//! layer centred on the canvas, which meant two layers of the same area never
//! lined up unless they happened to have identical pixel dimensions. Here
//! every layer reports a map extent and the renderer places it through the
//! shared [`crate::transform::MapView`].

use std::path::{Path, PathBuf};

use crate::crs::Crs;
use crate::gdal::raster::RasterInfo;
use crate::gdal::vector::{LoadedVector, VectorInfo};
use crate::geo::Extent;
use crate::sensors::SensorMetadata;

/// What kind of data a file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LayerSource {
    Raster,
    Vector,
}

/// RGBA, 0-255, stored rather than `egui::Color32` so the layer model does
/// not depend on the UI toolkit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(r, g, b, a)
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self(self.0, self.1, self.2, a)
    }
}

/// How a vector layer is drawn.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VectorStyle {
    pub fill: Rgba,
    pub stroke: Rgba,
    pub stroke_width: f32,
    pub point_radius: f32,
    pub show_labels: bool,
    pub label_field: Option<String>,
}

impl VectorStyle {
    /// Pick a readable default from the geometry kind and a per-layer hue, so
    /// successive layers are visually distinguishable without the user
    /// having to style each one.
    pub fn for_kind(kind: &str, index: usize) -> Self {
        // Evenly spaced hues, skipping the yellow-green band that reads
        // poorly on both light and dark canvases.
        const PALETTE: [Rgba; 8] = [
            Rgba::new(80, 160, 230, 255),
            Rgba::new(235, 120, 90, 255),
            Rgba::new(120, 200, 150, 255),
            Rgba::new(200, 120, 200, 255),
            Rgba::new(240, 180, 80, 255),
            Rgba::new(110, 190, 210, 255),
            Rgba::new(210, 110, 150, 255),
            Rgba::new(150, 150, 220, 255),
        ];
        let base = PALETTE[index % PALETTE.len()];
        match kind {
            "Point" => Self {
                fill: base,
                stroke: Rgba::new(20, 20, 25, 220),
                stroke_width: 1.0,
                point_radius: 4.0,
                show_labels: false,
                label_field: None,
            },
            "Line" => Self {
                fill: base.with_alpha(0),
                stroke: base,
                stroke_width: 1.6,
                point_radius: 3.0,
                show_labels: false,
                label_field: None,
            },
            _ => Self {
                // Polygons are translucent so layers below stay legible.
                fill: base.with_alpha(70),
                stroke: base,
                stroke_width: 1.2,
                point_radius: 3.0,
                show_labels: false,
                label_field: None,
            },
        }
    }
}

/// Raster-specific layer data.
pub struct RasterLayer {
    pub info: RasterInfo,
    /// Preview pixels, uploaded to the GPU by the UI.
    pub texture: Option<eframe::egui::TextureHandle>,
    /// Extent the texture covers, in the project CRS.
    pub texture_extent: Extent,
    /// Bands shown, 1-based. Empty means "decide automatically".
    pub display_bands: Vec<usize>,
    pub stretch_percent: f64,
    /// Set when the preview was built for a different project CRS and needs
    /// regenerating.
    pub preview_crs: Option<Crs>,
}

/// Vector-specific layer data.
pub struct VectorLayer {
    pub info: VectorInfo,
    pub layer_name: String,
    pub data: LoadedVector,
    pub style: VectorStyle,
    /// CRS the loaded geometry is in.
    pub geometry_crs: Option<Crs>,
    pub selected_feature: Option<usize>,
}

impl VectorLayer {
    pub fn features_iter(&self) -> impl Iterator<Item = &crate::gdal::vector::Feature> {
        self.data.features.iter()
    }

    /// Field names in source order, for the attribute table header.
    pub fn field_names(&self) -> Vec<&str> {
        self.data.fields.iter().map(|f| f.name.as_str()).collect()
    }
}

pub enum LayerData {
    Raster(Box<RasterLayer>),
    Vector(Box<VectorLayer>),
}

/// A layer in the project.
pub struct Layer {
    pub id: u64,
    pub name: String,
    pub path: PathBuf,
    pub visible: bool,
    /// 0.0 to 1.0.
    pub opacity: f32,
    pub data: LayerData,
    /// Extent in the project CRS, which is what the map uses.
    pub extent: Extent,
    /// Satellite product metadata discovered beside the file.
    pub sensor: Option<SensorMetadata>,
    /// Problems worth showing the user.
    pub notes: Vec<String>,
}

impl Layer {
    pub fn is_temporary(&self) -> bool {
        crate::temporary::is_result(&self.path)
    }

    pub fn source(&self) -> LayerSource {
        match self.data {
            LayerData::Raster(_) => LayerSource::Raster,
            LayerData::Vector(_) => LayerSource::Vector,
        }
    }

    pub fn as_raster(&self) -> Option<&RasterLayer> {
        match &self.data {
            LayerData::Raster(r) => Some(r),
            _ => None,
        }
    }

    pub fn as_raster_mut(&mut self) -> Option<&mut RasterLayer> {
        match &mut self.data {
            LayerData::Raster(r) => Some(r),
            _ => None,
        }
    }

    pub fn as_vector(&self) -> Option<&VectorLayer> {
        match &self.data {
            LayerData::Vector(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_vector_mut(&mut self) -> Option<&mut VectorLayer> {
        match &mut self.data {
            LayerData::Vector(v) => Some(v),
            _ => None,
        }
    }

    /// The layer's own CRS, before any display reprojection.
    pub fn crs(&self) -> Option<&Crs> {
        match &self.data {
            LayerData::Raster(r) => r.info.crs.as_ref(),
            LayerData::Vector(v) => v
                .geometry_crs
                .as_ref()
                .or_else(|| v.info.layer(&v.layer_name).and_then(|l| l.crs.as_ref())),
        }
    }

    /// A short type label for the layer list.
    pub fn kind_label(&self) -> String {
        match &self.data {
            LayerData::Raster(r) => format!(
                "Raster · {} band{}",
                r.info.bands.len(),
                if r.info.bands.len() == 1 { "" } else { "s" }
            ),
            LayerData::Vector(v) => {
                let n = v.data.features.len();
                format!(
                    "{} · {n} feature{}{}",
                    v.data.dominant_kind(),
                    if n == 1 { "" } else { "s" },
                    if v.data.truncated { " (capped)" } else { "" }
                )
            }
        }
    }

    /// Detail for the status bar and tooltips.
    pub fn details(&self) -> String {
        let mut parts = vec![self.kind_label()];
        if let Some(crs) = self.crs() {
            parts.push(crs.name.clone());
        } else {
            parts.push("no CRS".into());
        }
        match &self.data {
            LayerData::Raster(r) => {
                parts.push(format!("{} × {} px", r.info.width, r.info.height));
                if let Some(m) = r.info.resolution_meters() {
                    parts.push(format!("{m:.3} m/px"));
                }
            }
            LayerData::Vector(v) => {
                parts.push(format!("{} vertices", v.data.vertex_count()));
            }
        }
        parts.join(" · ")
    }

    /// Display name derived from a path and, for multi-layer datasets, the
    /// layer name inside it.
    pub fn default_name(path: &Path, sub_layer: Option<&str>) -> String {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "layer".into());
        match sub_layer {
            Some(l) if l != stem && !l.is_empty() => format!("{stem} — {l}"),
            _ => stem,
        }
    }
}

/// The ordered collection of layers.
///
/// Index 0 is the *top* of the drawing order, matching how the layer list
/// reads; the renderer iterates in reverse so the top layer is painted last.
#[derive(Default)]
pub struct LayerSet {
    layers: Vec<Layer>,
    next_id: u64,
    /// The active layer, used by tools and the properties controls.
    pub selected: Option<u64>,
    multi_selection: std::collections::HashSet<u64>,
}

impl LayerSet {
    pub fn add(&mut self, mut layer: Layer) -> u64 {
        self.next_id += 1;
        layer.id = self.next_id;
        let id = layer.id;
        self.layers.insert(0, layer);
        self.select(id);
        id
    }

    pub fn select(&mut self, id: u64) {
        if self.get(id).is_some() {
            self.selected = Some(id);
            self.multi_selection.clear();
        }
    }

    pub fn select_all(&mut self) {
        self.multi_selection = self.layers.iter().map(|layer| layer.id).collect();
        if self.selected().is_none() {
            self.selected = self.layers.first().map(|layer| layer.id);
        }
    }

    pub fn toggle_selection(&mut self, id: u64) {
        if self.get(id).is_none() {
            return;
        }
        let mut selection: std::collections::HashSet<_> = self.selected_ids().into_iter().collect();
        if selection.remove(&id) {
            if self.selected == Some(id) {
                self.selected = self
                    .layers
                    .iter()
                    .find(|l| selection.contains(&l.id))
                    .map(|l| l.id);
            }
        } else {
            selection.insert(id);
            self.selected = Some(id);
        }
        self.multi_selection = selection;
    }

    pub fn is_selected(&self, id: u64) -> bool {
        self.selected.is_some_and(|active| {
            id == active
                || (self.multi_selection.contains(&active) && self.multi_selection.contains(&id))
        })
    }

    /// Selected ids in layer-list order. Direct active-layer changes still
    /// behave as a single selection unless that layer belongs to the group.
    pub fn selected_ids(&self) -> Vec<u64> {
        self.layers
            .iter()
            .filter(|l| self.is_selected(l.id))
            .map(|l| l.id)
            .collect()
    }

    pub fn remove(&mut self, id: u64) -> Option<Layer> {
        let pos = self.layers.iter().position(|l| l.id == id)?;
        let mut selection: std::collections::HashSet<_> = self.selected_ids().into_iter().collect();
        let removed = self.layers.remove(pos);
        selection.remove(&id);
        if self.selected == Some(id) {
            // Select the layer that took its place, or the new last one.
            self.selected = self
                .layers
                .iter()
                .find(|l| selection.contains(&l.id))
                .or_else(|| self.layers.get(pos))
                .or_else(|| self.layers.last())
                .map(|l| l.id);
        }
        self.multi_selection = selection;
        Some(removed)
    }

    pub fn clear(&mut self) {
        self.layers.clear();
        self.selected = None;
        self.multi_selection.clear();
    }

    pub fn get(&self, id: u64) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }

    pub fn selected(&self) -> Option<&Layer> {
        self.selected.and_then(|id| self.get(id))
    }

    pub fn selected_mut(&mut self) -> Option<&mut Layer> {
        let id = self.selected?;
        self.get_mut(id)
    }

    /// Top-to-bottom, as the layer list shows them.
    pub fn iter(&self) -> impl Iterator<Item = &Layer> {
        self.layers.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Layer> {
        self.layers.iter_mut()
    }

    /// Bottom-to-top, the order they must be painted in.
    pub fn draw_order(&self) -> impl Iterator<Item = &Layer> {
        self.layers.iter().rev()
    }

    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Move a layer one step towards the top of the drawing order.
    pub fn raise(&mut self, id: u64) -> bool {
        match self.layers.iter().position(|l| l.id == id) {
            Some(i) if i > 0 => {
                self.layers.swap(i, i - 1);
                true
            }
            _ => false,
        }
    }

    /// Move a layer one step towards the bottom.
    pub fn lower(&mut self, id: u64) -> bool {
        match self.layers.iter().position(|l| l.id == id) {
            Some(i) if i + 1 < self.layers.len() => {
                self.layers.swap(i, i + 1);
                true
            }
            _ => false,
        }
    }

    /// Move one or more layers to an insertion point in the list. Preserve
    /// their relative order, ids, data, style and selection. None means last.
    pub fn move_before(&mut self, ids: &[u64], before: Option<u64>) -> bool {
        let boundary = match before {
            Some(id) => match self.layers.iter().position(|layer| layer.id == id) {
                Some(index) => index,
                None => return false,
            },
            None => self.layers.len(),
        };
        let moving: std::collections::HashSet<_> = ids.iter().copied().collect();
        let insertion = self.layers[..boundary]
            .iter()
            .filter(|layer| !moving.contains(&layer.id))
            .count();
        let original: Vec<_> = self.layers.iter().map(|layer| layer.id).collect();
        let (moved, mut remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut self.layers)
            .into_iter()
            .partition(|layer| moving.contains(&layer.id));
        remaining.splice(insertion..insertion, moved);
        self.layers = remaining;
        original != self.layers.iter().map(|layer| layer.id).collect::<Vec<_>>()
    }

    /// Union of every visible layer's extent, which is what "zoom to all"
    /// needs.
    pub fn visible_extent(&self) -> Extent {
        self.layers
            .iter()
            .filter(|l| l.visible)
            .fold(Extent::EMPTY, |acc, l| acc.union(&l.extent))
    }

    pub fn full_extent(&self) -> Extent {
        self.layers
            .iter()
            .fold(Extent::EMPTY, |acc, l| acc.union(&l.extent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub(name: &str, extent: Extent) -> Layer {
        Layer {
            id: 0,
            name: name.into(),
            path: PathBuf::from(format!("/tmp/{name}")),
            visible: true,
            opacity: 1.0,
            data: LayerData::Vector(Box::new(VectorLayer {
                info: VectorInfo {
                    path: PathBuf::from("/tmp"),
                    driver: "Memory".into(),
                    layers: vec![],
                },
                layer_name: name.into(),
                data: LoadedVector {
                    features: vec![],
                    extent,
                    crs: None,
                    fields: vec![],
                    truncated: false,
                    total_features: None,
                },
                style: VectorStyle::for_kind("Polygon", 0),
                geometry_crs: None,
                selected_feature: None,
            })),
            extent,
            sensor: None,
            notes: vec![],
        }
    }

    #[test]
    fn newly_added_layers_go_on_top_and_are_selected() {
        let mut set = LayerSet::default();
        let a = set.add(stub("a", Extent::new(0.0, 0.0, 1.0, 1.0)));
        let b = set.add(stub("b", Extent::new(0.0, 0.0, 1.0, 1.0)));
        assert_eq!(set.selected, Some(b));
        let names: Vec<&str> = set.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, vec!["b", "a"], "the newest layer is listed first");
        assert_eq!(set.get(a).unwrap().name, "a");
    }

    #[test]
    fn draw_order_is_the_reverse_of_the_list() {
        let mut set = LayerSet::default();
        set.add(stub("bottom", Extent::new(0.0, 0.0, 1.0, 1.0)));
        set.add(stub("top", Extent::new(0.0, 0.0, 1.0, 1.0)));
        let painted: Vec<&str> = set.draw_order().map(|l| l.name.as_str()).collect();
        assert_eq!(
            painted,
            vec!["bottom", "top"],
            "the top layer must be painted last so it covers the others"
        );
    }

    #[test]
    fn ids_are_never_reused() {
        let mut set = LayerSet::default();
        let a = set.add(stub("a", Extent::EMPTY));
        set.remove(a);
        let b = set.add(stub("b", Extent::EMPTY));
        assert_ne!(a, b, "a recycled id would retarget a running job's result");
    }

    #[test]
    fn removing_the_selected_layer_selects_a_neighbour() {
        let mut set = LayerSet::default();
        let a = set.add(stub("a", Extent::EMPTY));
        let b = set.add(stub("b", Extent::EMPTY));
        set.selected = Some(b);
        set.remove(b);
        assert_eq!(set.selected, Some(a));
        set.remove(a);
        assert_eq!(set.selected, None, "no layers left means no selection");
        assert!(set.is_empty());
    }

    #[test]
    fn removing_an_unknown_id_is_harmless() {
        let mut set = LayerSet::default();
        set.add(stub("a", Extent::EMPTY));
        assert!(set.remove(9999).is_none());
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn multiple_selection_can_toggle_select_all_and_return_to_one_layer() {
        let mut set = LayerSet::default();
        set.select_all();
        assert!(set.selected_ids().is_empty());
        let a = set.add(stub("a", Extent::EMPTY));
        let b = set.add(stub("b", Extent::EMPTY));
        let c = set.add(stub("c", Extent::EMPTY));
        set.toggle_selection(a);
        assert_eq!(set.selected_ids(), vec![c, a]);
        assert_eq!(set.selected, Some(a));
        set.toggle_selection(a);
        assert_eq!(set.selected_ids(), vec![c]);
        assert_eq!(set.selected, Some(c));
        set.toggle_selection(c);
        assert!(set.selected_ids().is_empty());
        assert_eq!(set.selected, None);
        set.select_all();
        assert_eq!(set.selected_ids(), vec![c, b, a]);
        set.select(b);
        assert_eq!(set.selected_ids(), vec![b]);
        set.toggle_selection(9999);
        assert_eq!(set.selected_ids(), vec![b]);
    }

    #[test]
    fn removing_a_group_keeps_other_layers_and_selects_a_survivor() {
        let mut set = LayerSet::default();
        let a = set.add(stub("a", Extent::EMPTY));
        let b = set.add(stub("b", Extent::EMPTY));
        let c = set.add(stub("c", Extent::EMPTY));
        set.toggle_selection(a);
        for id in set.selected_ids() {
            set.remove(id).unwrap();
        }
        assert_eq!(set.iter().map(|l| l.id).collect::<Vec<_>>(), vec![b]);
        assert_eq!(set.selected_ids(), vec![b]);
        set.select_all();
        for id in set.selected_ids() {
            set.remove(id).unwrap();
        }
        assert!(set.is_empty());
        assert_eq!(set.selected, None);
        let fresh = set.add(stub("fresh", Extent::EMPTY));
        assert!(fresh > c);
        assert_eq!(set.selected_ids(), vec![fresh]);
    }

    #[test]
    fn raise_and_lower_respect_the_ends() {
        let mut set = LayerSet::default();
        let bottom = set.add(stub("bottom", Extent::EMPTY));
        let top = set.add(stub("top", Extent::EMPTY));
        assert!(!set.raise(top), "already at the top");
        assert!(!set.lower(bottom), "already at the bottom");
        assert!(set.raise(bottom));
        let names: Vec<&str> = set.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, vec!["bottom", "top"]);
        assert!(set.lower(bottom));
        assert_eq!(
            set.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
            vec!["top", "bottom"]
        );
    }

    #[test]
    fn dragging_layers_preserves_group_order_selection_and_properties() {
        let mut set = LayerSet::default();
        let a = set.add(stub("a", Extent::EMPTY));
        let b = set.add(stub("b", Extent::EMPTY));
        let c = set.add(stub("c", Extent::EMPTY));
        let d = set.add(stub("d", Extent::EMPTY));
        set.get_mut(b).unwrap().opacity = 0.4;
        set.select(d);
        set.toggle_selection(b);
        assert!(set.move_before(&[b, d, b], Some(c)));
        assert_eq!(
            set.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![d, b, c, a]
        );
        assert_eq!(set.selected_ids(), vec![d, b]);
        assert_eq!(set.selected, Some(b));
        assert_eq!(set.get(b).unwrap().opacity, 0.4);
        assert!(set.move_before(&[d], None));
        assert_eq!(
            set.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![b, c, a, d]
        );
        assert!(!set.move_before(&[d], Some(d)));
        assert!(!set.move_before(&[b], Some(9999)));
        assert!(!set.move_before(&[9999], None));
        assert_eq!(set.len(), 4);
    }

    #[test]
    fn visible_extent_unions_only_visible_layers() {
        let mut set = LayerSet::default();
        set.add(stub("a", Extent::new(0.0, 0.0, 10.0, 10.0)));
        let b = set.add(stub("b", Extent::new(100.0, 100.0, 110.0, 110.0)));
        assert_eq!(set.visible_extent(), Extent::new(0.0, 0.0, 110.0, 110.0));

        set.get_mut(b).unwrap().visible = false;
        assert_eq!(set.visible_extent(), Extent::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(
            set.full_extent(),
            Extent::new(0.0, 0.0, 110.0, 110.0),
            "full extent ignores visibility"
        );
    }

    #[test]
    fn an_empty_set_has_an_empty_extent() {
        let set = LayerSet::default();
        assert!(set.visible_extent().is_empty());
        assert!(!set.visible_extent().is_valid());
    }

    #[test]
    fn layer_names_include_the_sub_layer_when_it_differs() {
        assert_eq!(
            Layer::default_name(Path::new("/d/admin.gpkg"), Some("kecamatan")),
            "admin — kecamatan"
        );
        assert_eq!(
            Layer::default_name(Path::new("/d/roads.shp"), Some("roads")),
            "roads",
            "a sub-layer matching the file name adds nothing"
        );
        assert_eq!(
            Layer::default_name(Path::new("/d/scene.tif"), None),
            "scene"
        );
    }

    #[test]
    fn polygon_styles_are_translucent_and_vary_by_layer() {
        let a = VectorStyle::for_kind("Polygon", 0);
        let b = VectorStyle::for_kind("Polygon", 1);
        assert!(a.fill.3 < 255, "polygon fill must not hide layers below");
        assert_eq!(a.stroke.3, 255, "the outline stays opaque");
        assert_ne!(a.fill, b.fill, "successive layers get distinct colours");

        let line = VectorStyle::for_kind("Line", 0);
        assert_eq!(line.fill.3, 0, "lines have no fill");
    }
}

/// A layer read on a worker thread, ready for the UI to adopt.
///
/// Decoding a preview PNG and parsing several hundred thousand vertices takes
/// tens of milliseconds to seconds. Doing it on the UI thread drops frames
/// and, on a large shapefile, freezes the window outright. The worker
/// produces this; the UI only has to upload the texture, which must happen
/// on the thread that owns the graphics context.
pub enum Prepared {
    Raster {
        info: Box<RasterInfo>,
        preview: Option<PreparedPreview>,
        sensor: Option<SensorMetadata>,
        notes: Vec<String>,
        /// Extent in the project CRS.
        extent: Extent,
    },
    Vector {
        info: Box<VectorInfo>,
        layer_name: String,
        data: Box<LoadedVector>,
        geometry_crs: Option<Crs>,
        sensor: Option<SensorMetadata>,
        notes: Vec<String>,
    },
}

/// Preview pixels waiting for a GPU upload.
pub struct PreparedPreview {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub extent: Extent,
    pub crs: Option<Crs>,
}

impl Prepared {
    pub fn path_name(&self) -> Option<&str> {
        match self {
            Prepared::Vector { layer_name, .. } => Some(layer_name),
            _ => None,
        }
    }

    pub fn notes(&self) -> &[String] {
        match self {
            Prepared::Raster { notes, .. } | Prepared::Vector { notes, .. } => notes,
        }
    }
}

// Hand-written rather than derived: a derived Debug on `PreparedPreview`
// would print every byte of the decoded image, which is tens of megabytes
// for a 2048-pixel preview and makes any diagnostic that touches a
// `JobOutput` unreadable.
impl std::fmt::Debug for PreparedPreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedPreview")
            .field("size", &(self.width, self.height))
            .field("bytes", &self.rgba.len())
            .field("extent", &self.extent)
            .field("crs", &self.crs.as_ref().map(|c| &c.code))
            .finish()
    }
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Prepared::Raster { info, preview, .. } => f
                .debug_struct("Prepared::Raster")
                .field("path", &info.path)
                .field("size", &(info.width, info.height))
                .field("bands", &info.bands.len())
                .field("preview", preview)
                .finish(),
            Prepared::Vector {
                info,
                layer_name,
                data,
                ..
            } => f
                .debug_struct("Prepared::Vector")
                .field("path", &info.path)
                .field("layer", layer_name)
                .field("features", &data.features.len())
                .finish(),
        }
    }
}
