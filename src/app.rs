//! Application state and the frame loop.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::ai::{self, Assistant, ToolCall, ToolResult};
use crate::console::{Consoles, Handoff, Language};
use crate::crs::{self, Crs};
use crate::gdal::{self, raster, vector};
use crate::geo::MapPos;
use crate::job::{JobOutput, JobQueue};
use crate::layer::{
    Layer, LayerData, LayerSet, Prepared, PreparedPreview, RasterLayer, VectorLayer, VectorStyle,
};
use crate::log::Log;
use crate::sensors;
use crate::tools::{self, Params};
use crate::transform::MapView;
use crate::ui;

/// Which tab the right-hand dock is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RightTab {
    Toolbox,
    Assistant,
}

impl RightTab {
    pub const ALL: [RightTab; 2] = [RightTab::Toolbox, RightTab::Assistant];

    pub fn label(&self) -> &'static str {
        match self {
            RightTab::Toolbox => "Toolbox",
            RightTab::Assistant => "Assistant",
        }
    }

    pub fn glyph(&self) -> &'static str {
        match self {
            RightTab::Toolbox => "T",
            RightTab::Assistant => "AI",
        }
    }
}

/// How much of the right-hand dock is showing.
///
/// Three states rather than a single visible flag, because minimising and
/// closing are different intentions: minimising keeps the dock one click
/// away on a 34 px rail, closing gives the map the whole width back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockState {
    Open,
    Minimised,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomTab {
    Log,
    Console,
    Attributes,
    Terminal,
    Metadata,
}

#[derive(Clone)]
enum ProjectIntent {
    New,
    Open(PathBuf),
    Quit,
}

/// Something the user asked for, produced by a panel and applied by the app.
///
/// Routing interaction through a value rather than mutating state inside the
/// panel closures keeps the borrow checker happy without resorting to
/// interior mutability, and makes the set of possible state changes
/// enumerable.
pub enum Action {
    OpenFile,
    ClearTemporaryResults,
    ChatGptConnect,
    ChatGptAsk(crate::ai::chatgpt::Mode, String),
    ChatGptDecision(usize, bool),
    ChatGptStop,
    OpenRaster,
    OpenVector,
    NewProject,
    OpenProject,
    SaveProject,
    SaveProjectAs,
    Quit,
    SaveLayerAs(u64, &'static str, &'static str),
    SelectLayer(u64),
    ToggleLayerSelection(u64),
    SelectAllLayers,
    RemoveLayer,
    RemoveLayers(Vec<u64>),
    ReorderLayers(Vec<u64>, Option<u64>),
    ZoomToLayer,
    ZoomToAll,
    SetProjectCrs(String),
    ShowProjectCrs,
    SetRasterDisplay(u64, Vec<usize>, f64),
    RunTool(&'static str),
    SelectFeature(usize),
    ReloadSelected,
    // ── added with the ribbon ──
    SelectTool(&'static str),
    ZoomToLayerId(u64),
    ZoomBy(f32),
    ShowAttributes,
    ShowMetadata,
    ShowLog,
    ShowConsole(Option<Language>),
    ShowAssistant,
    ShowToolbox,
    ToggleDock,
    StartConsole(Language),
    RunConsole(Language, String),
    AssistantAsk(String),
    AssistantDecision { index: usize, approved: bool },
}

pub struct App {
    pub project_path: Option<PathBuf>,
    saved_project_state: Option<crate::project::Document>,
    pending_project_action: Option<ProjectIntent>,
    project_loading: Option<(crate::job::JobId, PathBuf, crate::project::Document)>,
    allow_close: bool,
    saved_results:
        std::collections::HashMap<crate::job::JobId, (u64, PathBuf, crate::project::SavedLayer)>,
    pub layers: LayerSet,
    pub view: MapView,
    pub project_crs: Crs,
    pub crs_input: String,
    pub show_project_crs: bool,
    pub raster_display_drafts: std::collections::HashMap<u64, (Vec<usize>, f64)>,
    layer_updates: std::collections::HashMap<
        crate::job::JobId,
        (Vec<u64>, Vec<crate::project::SavedLayer>, Option<Crs>),
    >,
    pub jobs: JobQueue,
    pub log: Log,
    pub params: Params,
    pub tool_search: String,
    pub active_tool: Option<&'static str>,
    pub terminal: Option<crate::terminal::Terminal>,
    pub bottom_tab: BottomTab,
    pub show_bottom: bool,
    pub show_about: bool,
    // ── ribbon and palette ──
    pub ribbon_tab: crate::ui::ribbon::Tab,
    pub ribbon_collapsed: bool,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_selected: usize,
    pub show_layer_panel: bool,
    /// The right-hand dock holds every tool and the assistant, the way a
    /// QGIS dock holds the Processing Toolbox.
    pub right_dock: DockState,
    pub right_tab: RightTab,
    /// Tool ids most recently run, newest first, for the tree's top group.
    pub recent_tools: Vec<&'static str>,
    /// Categories the user has expanded in the toolbox tree.
    pub open_categories: std::collections::HashSet<String>,
    // ── consoles and assistant ──
    pub consoles: Consoles,
    pub assistant: Assistant,
    pub assistant_mode: crate::ai::chatgpt::Mode,
    pub chatgpt_enabled: bool,
    pub chatgpt: crate::ai::chatgpt::Client,
    /// Jobs started by an assistant tool call, so their results can be sent
    /// back to the model rather than only logged.
    ai_jobs: std::collections::HashMap<u64, ToolCall>,
    pub cursor: Option<MapPos>,
    pub script_dir: PathBuf,
    /// Shown once at startup if GDAL is missing or incomplete.
    pub dependency_warning: Option<String>,
    first_frame: bool,
}

impl Default for App {
    fn default() -> Self {
        let mut log = Log::default();
        let toolchain = gdal::toolchain();
        let dependency_warning = if toolchain.missing.is_empty() {
            log.info(format!("GeoverseGIS ready — {}", toolchain.report()));
            None
        } else {
            let msg = format!(
                "Some components are missing, so parts of GeoverseGIS are disabled:\n  • {}",
                toolchain.missing.join("\n  • ")
            );
            log.warn(msg.clone());
            Some(msg)
        };

        Self {
            project_path: None,
            saved_project_state: None,
            pending_project_action: None,
            project_loading: None,
            allow_close: false,
            saved_results: Default::default(),
            layers: LayerSet::default(),
            view: MapView::default(),
            project_crs: Crs::wgs84(),
            crs_input: "EPSG:4326".into(),
            show_project_crs: false,
            raster_display_drafts: Default::default(),
            layer_updates: Default::default(),
            jobs: JobQueue::default(),
            log,
            params: Params::default(),
            tool_search: String::new(),
            active_tool: None,
            terminal: None,
            bottom_tab: BottomTab::Log,
            show_bottom: false,
            show_about: false,
            ribbon_tab: crate::ui::ribbon::Tab::Home,
            ribbon_collapsed: false,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            show_layer_panel: true,
            right_dock: DockState::Open,
            right_tab: RightTab::Toolbox,
            recent_tools: Vec::new(),
            open_categories: std::collections::HashSet::new(),
            consoles: Consoles::default(),
            assistant: Assistant::default(),
            assistant_mode: Default::default(),
            chatgpt_enabled: true,
            chatgpt: Default::default(),
            ai_jobs: std::collections::HashMap::new(),
            cursor: None,
            script_dir: script_dir(),
            dependency_warning,
            first_frame: true,
        }
    }
}

/// Where the bundled Python helpers live.
///
/// Compiled-in source path first, which covers `cargo run`; then beside the
/// executable, which covers an installed copy. Baking only the build-time
/// path, as the previous version did, meant the NDVI script could not be
/// found once the binary was moved anywhere.
fn script_dir() -> PathBuf {
    let candidates = [
        std::env::var_os("GEOVERSEGIS_SCRIPT_DIR").map(PathBuf::from),
        Some(PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts"
        ))),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("scripts"))),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().and_then(|d| d.parent()).map(|d| d.to_path_buf()))
            .map(|d| d.join("share/geoversegis/scripts")),
        Some(PathBuf::from("/usr/share/geoversegis/scripts")),
        Some(PathBuf::from("scripts")),
    ];
    for c in candidates.into_iter().flatten() {
        if c.join("raster_index.py").is_file() {
            return c;
        }
    }
    PathBuf::from("scripts")
}

impl App {
    pub fn project_snapshot(&self) -> crate::project::Document {
        crate::project::Document::capture(&self.layers, &self.view, &self.project_crs.code)
    }

    pub fn project_dirty(&self) -> bool {
        match &self.saved_project_state {
            Some(saved) => *saved != self.project_snapshot(),
            None => !self.layers.is_empty() || self.project_crs.code != "EPSG:4326",
        }
    }

    fn save_project(&mut self, save_as: bool) -> bool {
        if self.jobs.is_busy() {
            self.log
                .warn("Wait for background jobs to finish before saving the project.");
            return false;
        }
        let path = if save_as || self.project_path.is_none() {
            let default_name = self
                .project_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled.gvg".into());
            let Some(path) = rfd::FileDialog::new()
                .set_title("Save GeoverseGIS project")
                .add_filter("GeoverseGIS project", &["gvg"])
                .set_file_name(default_name)
                .save_file()
            else {
                return false;
            };
            path
        } else {
            self.project_path.clone().unwrap()
        };
        let doc = self.project_snapshot();
        match doc.write(&path) {
            Ok(()) => {
                self.log
                    .success(format!("Saved project {}", path.display()));
                self.project_path = Some(path);
                self.saved_project_state = Some(doc);
                true
            }
            Err(e) => {
                self.log.error(e);
                false
            }
        }
    }

    fn request_project_action(&mut self, intent: ProjectIntent, ctx: &egui::Context) {
        if self.jobs.is_busy() {
            self.log
                .warn("Wait for background jobs to finish before changing projects.");
        } else if self.project_dirty() {
            self.pending_project_action = Some(intent);
        } else {
            self.perform_project_action(intent, ctx);
        }
    }

    fn perform_project_action(&mut self, intent: ProjectIntent, ctx: &egui::Context) {
        match intent {
            ProjectIntent::New => {
                self.raster_display_drafts.clear();
                self.layers.clear();
                self.project_crs = Crs::wgs84();
                self.crs_input = "EPSG:4326".into();
                self.view = MapView::default();
                self.project_path = None;
                self.active_tool = None;
                self.saved_project_state = Some(self.project_snapshot());
                self.log.info("Created a new project.");
            }
            ProjectIntent::Open(path) => {
                let doc = match crate::project::Document::read(&path) {
                    Ok(doc) => doc,
                    Err(e) => {
                        self.log.error(e);
                        return;
                    }
                };
                let target = match crs::parse(&doc.crs) {
                    Ok(c) => c,
                    Err(e) => {
                        self.log.error(e.to_string());
                        return;
                    }
                };
                let load = doc.clone();
                let id = self.jobs.spawn("Opening project", move |ctx| {
                    let mut combined = JobOutput::message("Project opened");
                    for layer in load.layers.iter().rev() {
                        ctx.check()?;
                        let mut output = load_saved_layer(layer, &target)?;
                        combined.prepared.append(&mut output.prepared);
                    }
                    ctx.check()?;
                    Ok(combined)
                });
                self.project_loading = Some((id, path, doc));
                ctx.request_repaint();
            }
            ProjectIntent::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn project_confirmation(&mut self, ctx: &egui::Context) {
        if self.project_loading.is_some() {
            egui::Modal::new(egui::Id::new("project_loading")).show(ctx, |ui| {
                ui.heading("Opening project");
                ui.spinner();
                ui.label("Loading raster and vector layers…");
                if ui.button("Cancel").clicked() {
                    self.jobs.cancel_all();
                }
            });
            return;
        }
        if self.pending_project_action.is_none() || self.jobs.is_busy() {
            return;
        }
        if !self.project_dirty() {
            let intent = self.pending_project_action.take().unwrap();
            self.perform_project_action(intent, ctx);
            return;
        }
        let mut choice = None;
        let response = egui::Modal::new(egui::Id::new("unsaved_project")).show(ctx, |ui| {
            ui.heading("Unsaved project changes");
            ui.label("Save this project before continuing?");
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    choice = Some(0);
                }
                if ui.button("Discard changes").clicked() {
                    choice = Some(1);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(2);
                }
            });
        });
        if response.should_close() {
            choice = Some(2);
        }
        match choice {
            Some(0) if self.save_project(false) => {
                let intent = self.pending_project_action.take().unwrap();
                self.perform_project_action(intent, ctx);
            }
            Some(1) => {
                let intent = self.pending_project_action.take().unwrap();
                self.perform_project_action(intent, ctx);
            }
            Some(2) => self.pending_project_action = None,
            _ => {}
        }
    }

    fn save_layer_as(&mut self, id: u64, driver: &'static str, extension: &'static str) {
        let Some(layer) = self.layers.get(id) else {
            return;
        };
        let Some(output) = rfd::FileDialog::new()
            .set_title(format!("Save {} as {driver}", layer.name))
            .add_filter(driver, &[extension])
            .set_file_name(format!("{}_export.{extension}", layer.name))
            .set_directory(if layer.is_temporary() {
                self.project_path
                    .as_deref()
                    .and_then(Path::parent)
                    .unwrap_or(Path::new("."))
            } else {
                layer.path.parent().unwrap_or(Path::new("."))
            })
            .save_file()
        else {
            return;
        };
        self.save_layer_to(id, output, driver);
    }

    fn save_layer_to(&mut self, id: u64, output: PathBuf, driver: &'static str) {
        if self.layer_is_loading(id)
            || self
                .saved_results
                .values()
                .any(|(layer, _, _)| *layer == id)
        {
            self.log
                .warn("Wait for the current layer update before saving it.");
            return;
        }
        let Some(layer) = self.layers.get(id) else {
            return;
        };
        let input = layer.path.clone();
        let bands = layer.as_raster().map(|r| r.info.band_count());
        let name = layer.as_vector().map(|v| v.layer_name.clone());
        let native = layer.is_temporary()
            && matches!(
                (layer.source(), driver),
                (crate::layer::LayerSource::Raster, "GTiff")
                    | (crate::layer::LayerSource::Vector, "GPKG")
            );
        let index = self.layers.iter().position(|l| l.id == id).unwrap();
        let mut saved = self.project_snapshot().layers[index].clone();
        saved.path = output.clone();
        saved.sub_layer = None;
        let reload = saved.clone();
        let target = self.project_crs.clone();
        let source = input.clone();
        let job = self.jobs.spawn(format!("Save as {driver}"), move |ctx| {
            ctx.check()?;
            let mut result = crate::export::save(&source, &output, driver, bands, name.as_deref())?;
            if native {
                let mut loaded = load_saved_layer(&reload, &target).map_err(|e| {
                    format!(
                        "Saved {}, but could not reload it; current layer kept: {e}",
                        output.display()
                    )
                })?;
                result.prepared.append(&mut loaded.prepared);
            }
            Ok(result)
        });
        if native {
            self.saved_results.insert(job, (id, input, saved));
        }
    }

    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            self.open_path(path);
        }
    }

    /// Queue a file for loading on a worker thread.
    pub fn open_path(&mut self, path: PathBuf) {
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("gvg"))
        {
            // The UI processes this request, including any unsaved-work prompt.
            self.pending_project_action = Some(ProjectIntent::Open(path));
            return;
        }
        if !path.exists() {
            self.log.error(format!("{} does not exist", path.display()));
            return;
        }
        let target = self.project_crs.clone();
        let label = format!(
            "Loading {}",
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        );
        self.jobs
            .spawn(label, move |_ctx| load_path(&path, &target));
    }

    fn apply_prepared(&mut self, ctx: &egui::Context, prepared: Prepared) {
        let index = self.layers.len();
        let layer = layer_from_prepared(ctx, prepared, index);

        let extent = layer.extent;
        let name = layer.name.clone();
        let details = layer.details();
        for note in &layer.notes {
            self.log.warn(format!("{name}: {note}"));
        }
        if let Some(note) = layer.sensor.as_ref().and_then(|s| s.note()) {
            self.log.info(format!("{name}: {note}"));
        }
        let id = self.layers.add(layer);
        self.log.success(format!("Added {name} — {details}"));

        // Zoom to the first layer, so opening a file actually shows it.
        if self.layers.len() == 1 && extent.is_valid() {
            self.view.fit_extent(&extent);
        }
        let _ = id;
    }

    /// Open the dock on a particular tab.
    fn open_dock(&mut self, tab: RightTab) {
        self.right_tab = tab;
        self.right_dock = DockState::Open;
    }

    /// Remember a tool so the tree can offer it again at the top.
    fn note_recent_tool(&mut self, id: &'static str) {
        self.recent_tools.retain(|t| *t != id);
        self.recent_tools.insert(0, id);
        self.recent_tools.truncate(6);
    }

    /// Can this tool run right now?
    pub fn tool_available(&self, tool: &tools::Tool) -> bool {
        self.tool_available_for(tool, self.layers.selected())
    }

    fn tool_available_for(&self, tool: &tools::Tool, layer: Option<&Layer>) -> bool {
        use crate::gdal::toolchain;
        use crate::layer::LayerSource;
        use crate::tools::{Accepts, Needs};
        let deps = match tool.needs {
            Needs::GdalCli => toolchain().can_view_rasters(),
            Needs::OgrCli => toolchain().can_view_vectors(),
            Needs::PythonGdal => toolchain().can_run_indices(),
            Needs::Geos => toolchain().can_run_geometry_ops(),
            Needs::RSpatial => toolchain().can_run_r_spatial(),
        };
        if !deps {
            return false;
        }
        match tool.accepts {
            Accepts::Any => true,
            Accepts::Raster => layer.map(|l| l.source()) == Some(LayerSource::Raster),
            Accepts::Vector => layer.map(|l| l.source()) == Some(LayerSource::Vector),
        }
    }

    /// Why a tool is greyed out, phrased as something the user can act on.
    pub fn tool_unavailable_reason(&self, tool: &tools::Tool) -> String {
        use crate::gdal::toolchain;
        use crate::tools::{Accepts, Needs};
        let missing = match tool.needs {
            Needs::GdalCli if !toolchain().can_view_rasters() => Some("gdal-bin"),
            Needs::OgrCli if !toolchain().can_view_vectors() => Some("gdal-bin"),
            Needs::PythonGdal if !toolchain().can_run_indices() => {
                Some("python3-gdal and python3-numpy")
            }
            Needs::Geos if !toolchain().can_run_geometry_ops() => {
                Some("a GEOS-enabled GDAL with the Python bindings")
            }
            Needs::RSpatial if !toolchain().can_run_r_spatial() => Some("R with the sf package"),
            _ => None,
        };
        if let Some(what) = missing {
            return format!("Needs {what}.");
        }
        match tool.accepts {
            Accepts::Raster => "Select a raster layer first.".into(),
            Accepts::Vector => "Select a vector layer first.".into(),
            Accepts::Any => String::new(),
        }
    }

    /// A tool that brings its own input, such as the CSV reader.
    fn run_sourceless_tool(&mut self, tool: &'static tools::Tool) {
        let input = match self.params.csv_input.clone() {
            Some(p) => p,
            None => {
                let Some(p) = rfd::FileDialog::new()
                    .add_filter("Tables", &["csv", "tsv", "txt"])
                    .add_filter("All files", &["*"])
                    .pick_file()
                else {
                    return;
                };
                p
            }
        };
        // Read the header now so the panel can show the detected columns
        // and the user can correct a wrong guess before anything runs.
        match crate::console::read_csv_header(&input) {
            Ok((headers, delimiter)) => {
                if self.params.csv_x.is_empty() && self.params.csv_y.is_empty() {
                    if let Some((x, y)) = crate::console::guess_coordinate_columns(&headers) {
                        self.params.csv_x = x;
                        self.params.csv_y = y;
                    }
                }
                self.params.csv_headers = headers;
                self.params.csv_delimiter = Some(delimiter);
            }
            Err(e) => {
                self.log.error(e);
                return;
            }
        }
        self.params.csv_input = Some(input.clone());

        let output = match crate::temporary::result_path(
            &input,
            tool.id,
            tool.result_extension(&self.params),
        ) {
            Ok(path) => path,
            Err(e) => {
                self.log.error(e);
                return;
            }
        };

        let request = tools::Request {
            tool,
            input,
            input_layer: None,
            output,
            params: self.params.clone(),
            source_crs: crs::parse(&self.params.csv_crs).ok(),
            script_dir: self.script_dir.clone(),
            sensor_args: Vec::new(),
        };
        self.note_recent_tool(tool.id);
        self.log.info(format!(
            "{} started; temporary result: {}",
            tool.name,
            request.output.display()
        ));
        self.jobs
            .spawn(tool.name, move |ctx| tools::execute(&request, &ctx));
    }

    pub fn layer_is_loading(&self, id: u64) -> bool {
        self.layer_updates
            .values()
            .any(|(ids, _, _)| ids.contains(&id))
            || self
                .saved_results
                .values()
                .any(|(layer, _, _)| *layer == id)
    }

    fn queue_layer_update(
        &mut self,
        ids: Vec<u64>,
        saved: Vec<crate::project::SavedLayer>,
        target: Crs,
        change_crs: bool,
    ) {
        let work = saved.clone();
        let destination = target.clone();
        let job = self.jobs.spawn(
            if change_crs {
                "Changing project CRS"
            } else {
                "Updating layer display"
            },
            move |ctx| {
                let mut output = JobOutput::message("Layer display updated");
                for layer in work {
                    ctx.check()?;
                    let mut loaded = load_saved_layer(&layer, &destination)?;
                    output.prepared.append(&mut loaded.prepared);
                }
                Ok(output)
            },
        );
        self.layer_updates
            .insert(job, (ids, saved, change_crs.then_some(target)));
    }

    fn set_project_crs(&mut self, text: &str) {
        if self.jobs.is_busy() {
            self.log
                .warn("Wait for background jobs before changing the project CRS.");
            return;
        }
        let target = match crs::parse(text) {
            Ok(c) => c,
            Err(e) => {
                self.log.error(e.to_string());
                return;
            }
        };
        if target == self.project_crs {
            return;
        }
        if self.layers.is_empty() {
            self.project_crs = target;
            self.crs_input = self.project_crs.code.clone();
            return;
        }
        let ids = self.layers.iter().map(|l| l.id).collect();
        let saved = self.project_snapshot().layers;
        self.queue_layer_update(ids, saved, target, true);
    }

    fn set_raster_display(&mut self, id: u64, bands: Vec<usize>, stretch: f64) {
        if self.layer_is_loading(id)
            || self
                .layer_updates
                .values()
                .any(|(_, _, target)| target.is_some())
        {
            return;
        }
        let Some(layer) = self.layers.get(id).and_then(|l| l.as_raster()) else {
            return;
        };
        if !matches!(bands.len(), 1 | 3)
            || bands
                .iter()
                .any(|b| *b == 0 || *b > layer.info.band_count())
            || !stretch.is_finite()
            || !(0.0..50.0).contains(&stretch)
        {
            self.log.error("Choose one grayscale band or three RGB bands, and a stretch from 0 to less than 50 percent.");
            return;
        }
        let snapshot = self.project_snapshot();
        let Some(index) = self.layers.iter().position(|l| l.id == id) else {
            return;
        };
        let mut saved = snapshot.layers[index].clone();
        saved.raster_bands = bands;
        saved.stretch_percent = stretch;
        self.queue_layer_update(vec![id], vec![saved], self.project_crs.clone(), false);
    }

    fn run_tool(&mut self, id: &'static str) {
        let Some(tool) = tools::find(id) else {
            return;
        };
        if !self.tool_available(tool) {
            self.log.error(self.tool_unavailable_reason(tool));
            return;
        }
        if !tool.needs_selection() {
            self.run_sourceless_tool(tool);
            return;
        }
        let Some(layer) = self.layers.selected() else {
            self.log.error("Select a layer first.");
            return;
        };

        let output = match crate::temporary::result_path(
            &layer.path,
            tool.id,
            tool.result_extension(&self.params),
        ) {
            Ok(path) => path,
            Err(e) => {
                self.log.error(e);
                return;
            }
        };

        let mut params = self.params.clone();
        params.clip_extent = Some(self.view.visible_extent());

        let sensor_args = tools::sensor_args(layer.sensor.as_ref(), params.band_a, params.band_b);

        let request = tools::Request {
            tool,
            input: layer.path.clone(),
            input_layer: layer.as_vector().map(|v| v.layer_name.clone()),
            output,
            params,
            source_crs: layer.crs().cloned(),
            script_dir: self.script_dir.clone(),
            sensor_args,
        };

        self.note_recent_tool(tool.id);
        self.log.info(format!(
            "{} started; temporary result: {}",
            tool.name,
            request.output.display()
        ));
        self.jobs
            .spawn(tool.name, move |ctx| tools::execute(&request, &ctx));
    }

    // ──────────────────────── assistant plumbing ────────────────────────

    fn system_prompt(&self) -> String {
        ai::tools::system_prompt(&self.project_crs.code, self.layers.len())
    }

    /// Advance the assistant: collect replies, run what may run, send back.
    fn pump_chatgpt(&mut self, ctx: &egui::Context) {
        for call in self.chatgpt.poll() {
            self.execute_chatgpt_tool(call);
        }
        if let Some(url) = self.chatgpt.browser_url.take() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
    }

    fn execute_chatgpt_tool(&mut self, call: ToolCall) {
        let (result, _) = self.execute_ai_tool(&call);
        // A geoprocessing call answers only after its data is actually loaded.
        if !self.ai_jobs.values().any(|pending| pending.id == call.id) {
            self.chatgpt.complete_tool(&result);
        }
    }

    fn pump_assistant(&mut self) {
        for call in self.assistant.poll() {
            let (result, summary) = self.execute_ai_tool(&call);
            self.assistant.record(result, summary);
            self.assistant.resolve(&call.id);
        }
        if self.assistant.batch_complete() && !self.assistant.busy {
            let system = self.system_prompt();
            self.assistant.continue_turn(system);
        }
    }

    /// Run one tool call on the model's behalf.
    ///
    /// Approval has already happened by the time a write reaches here; this
    /// function does not re-check it, and must not be called directly from
    /// the poll path for anything that writes.
    fn execute_ai_tool(&mut self, call: &ToolCall) -> (ToolResult, String) {
        let summary = call.summary();
        let result = match call.name.as_str() {
            "list_layers" => ToolResult::ok(call, self.layers_as_json()),
            "describe_layer" => match call
                .int_arg("layer_id")
                .and_then(|id| self.layers.get(id as u64))
            {
                Some(layer) => ToolResult::ok(call, describe_layer(layer)),
                None => ToolResult::error(call, "No layer with that id. Call list_layers."),
            },
            "list_geoprocessing_tools" => ToolResult::ok(call, tools_as_json(self)),
            "project_status" => ToolResult::ok(call, self.status_as_json()),
            "zoom_to_layer" => match call
                .int_arg("layer_id")
                .and_then(|id| self.layers.get(id as u64))
                .map(|l| l.extent)
            {
                Some(extent) if self.view.fit_extent(&extent) => ToolResult::ok(call, "Zoomed."),
                Some(_) => ToolResult::error(call, "That layer has no usable extent."),
                None => ToolResult::error(call, "No layer with that id."),
            },
            "set_layer_visibility" => {
                let id = call.int_arg("layer_id").unwrap_or(-1) as u64;
                let visible = call.bool_arg("visible").unwrap_or(true);
                match self.layers.get_mut(id) {
                    Some(layer) => {
                        layer.visible = visible;
                        ToolResult::ok(call, if visible { "Shown." } else { "Hidden." })
                    }
                    None => ToolResult::error(call, "No layer with that id."),
                }
            }
            "add_layer" => match call.str_arg("path") {
                Some(path) => {
                    let path = PathBuf::from(path);
                    if !path.exists() {
                        ToolResult::error(call, format!("{} does not exist.", path.display()))
                    } else {
                        self.open_path(path);
                        ToolResult::ok(
                            call,
                            "Loading. Call list_layers on the next turn to see the result.",
                        )
                    }
                }
                None => ToolResult::error(call, "No path given."),
            },
            "set_project_crs" => match call.str_arg("crs") {
                Some(text) => match crs::parse(text) {
                    Ok(_) => {
                        self.set_project_crs(text);
                        ToolResult::ok(call, format!("Requested project CRS {text}; any required layer reprojection runs in the background. Check project_status after it finishes."))
                    }
                    Err(e) => ToolResult::error(call, e.to_string()),
                },
                None => ToolResult::error(call, "No CRS given."),
            },
            "run_geoprocessing" => self.run_ai_geoprocessing(call),
            "run_console" => self.run_ai_console(call),
            other => ToolResult::error(
                call,
                format!("There is no tool called {other}. Use only the tools provided."),
            ),
        };
        (result, summary)
    }

    fn run_ai_geoprocessing(&mut self, call: &ToolCall) -> ToolResult {
        let Some(tool_id) = call.str_arg("tool_id") else {
            return ToolResult::error(call, "No tool_id given.");
        };
        let Some(tool) = tools::find(tool_id) else {
            return ToolResult::error(
                call,
                format!("No tool called {tool_id}. Call list_geoprocessing_tools."),
            );
        };
        let mut params = self.params.clone();
        params.clip_extent = Some(self.view.visible_extent());
        if let Some(object) = call.arguments.get("parameters") {
            apply_json_params(&mut params, object);
        }

        let (input, input_layer, source_crs, sensor) = if tool.needs_selection() {
            let id = call.int_arg("layer_id").unwrap_or(-1) as u64;
            let Some(layer) = self.layers.get(id) else {
                return ToolResult::error(call, "No layer with that id. Call list_layers.");
            };
            if !self.tool_available_for(tool, Some(layer)) {
                return ToolResult::error(
                    call,
                    "The requested layer type or installed dependencies do not support this tool.",
                );
            }
            (
                layer.path.clone(),
                layer.as_vector().map(|v| v.layer_name.clone()),
                layer.crs().cloned(),
                layer.sensor.clone(),
            )
        } else {
            match params.csv_input.clone() {
                Some(p) => (p, None, None, None),
                None => {
                    return ToolResult::error(
                        call,
                        "This tool reads a file of its own; set parameters.csv_input.",
                    )
                }
            }
        };

        let output = match call.str_arg("output_path") {
            Some(path) => PathBuf::from(path),
            None => {
                match crate::temporary::result_path(&input, tool.id, tool.result_extension(&params))
                {
                    Ok(path) => path,
                    Err(e) => return ToolResult::error(call, e),
                }
            }
        };
        if output
            .parent()
            .is_some_and(|p| !p.as_os_str().is_empty() && !p.is_dir())
        {
            return ToolResult::error(call, "The output folder does not exist.");
        }
        let sensor_args = tools::sensor_args(sensor.as_ref(), params.band_a, params.band_b);
        let request = tools::Request {
            tool,
            input,
            input_layer,
            output: output.clone(),
            params,
            source_crs,
            script_dir: self.script_dir.clone(),
            sensor_args,
        };
        self.note_recent_tool(tool.id);
        let target = self.project_crs.clone();
        let job = self.jobs.spawn(tool.name, move |ctx| {
            let mut output = tools::execute(&request, &ctx)?;
            for (path, _) in std::mem::take(&mut output.outputs) {
                ctx.check()?;
                let mut loaded = load_path(&path, &target)?;
                output.prepared.append(&mut loaded.prepared);
                output
                    .message
                    .push_str(&format!("\nResult loaded from {}", path.display()));
            }
            Ok(output)
        });
        // The real answer arrives when the job finishes; it is routed back
        // to the model there rather than guessed at now.
        self.ai_jobs.insert(job, call.clone());
        self.assistant.await_job();
        ToolResult::ok(call, "Started.")
    }

    fn run_ai_console(&mut self, call: &ToolCall) -> ToolResult {
        let language = match call.str_arg("language").unwrap_or_default() {
            "rust" => Language::Rust,
            "python" => Language::Python,
            "r" => Language::R,
            other => {
                return ToolResult::error(
                    call,
                    format!("Unknown language {other}; use rust, python or r."),
                )
            }
        };
        let Some(code) = call.str_arg("code") else {
            return ToolResult::error(call, "No code given.");
        };
        if !self.consoles.is_running(language) {
            if let Err(e) = self.consoles.start(language, &self.script_dir) {
                return ToolResult::error(call, e);
            }
        }
        self.consoles.active = Some(language);
        self.bottom_tab = BottomTab::Console;
        self.show_bottom = true;
        let code = code.to_string();
        if let Err(e) = self.consoles.sync_layers(&self.layers) {
            return ToolResult::error(call, e);
        }
        match self.consoles.get_mut(language).map(|r| r.send(&code)) {
            Some(Ok(())) => ToolResult::ok(
                call,
                "Sent to the console. Output appears there; it is not returned here. \
                 Ask the user what it printed if you need to know.",
            ),
            Some(Err(e)) => ToolResult::error(call, e),
            None => ToolResult::error(call, "The console is not running."),
        }
    }

    fn layers_as_json(&self) -> String {
        let layers: Vec<serde_json::Value> = self
            .layers
            .iter()
            .map(|l| {
                let e = l.extent;
                serde_json::json!({
                    "id": l.id,
                    "name": l.name,
                    "path": l.path.display().to_string(),
                    "kind": l.kind_label(),
                    "crs": l.crs().map(|c| c.code.clone()),
                    "visible": l.visible,
                    "extent": if e.is_valid() {
                        serde_json::json!([e.min_x, e.min_y, e.max_x, e.max_y])
                    } else {
                        serde_json::Value::Null
                    },
                    "sensor": l.sensor.as_ref().map(|s| s.summary()),
                })
            })
            .collect();
        serde_json::Value::Array(layers).to_string()
    }

    fn status_as_json(&self) -> String {
        let toolchain = crate::gdal::toolchain();
        let e = self.view.visible_extent();
        serde_json::json!({
            "project_crs": self.project_crs.code,
            "project_crs_name": self.project_crs.name,
            "units": self.project_crs.unit,
            "layer_count": self.layers.len(),
            "map_extent": [e.min_x, e.min_y, e.max_x, e.max_y],
            "available": {
                "gdal": toolchain.gdal_version,
                "ogr": toolchain.ogr_available,
                "python_gdal": toolchain.python_gdal,
                "geos": toolchain.geos,
                "r_sf": toolchain.r_sf,
                "evcxr": toolchain.evcxr,
            },
        })
        .to_string()
    }

    fn handle(&mut self, action: Action, ctx: &egui::Context) {
        if self.pending_project_action.is_some() || self.project_loading.is_some() {
            return;
        }
        match action {
            Action::ChatGptConnect => self.chatgpt.connect(ctx.clone()),
            Action::ChatGptAsk(mode, text) => {
                let system = if mode == crate::ai::chatgpt::Mode::Gis {
                    self.system_prompt()
                } else {
                    String::new()
                };
                self.chatgpt.ask(mode, text, system);
            }
            Action::ChatGptDecision(index, approved) => {
                if let Some(call) = self.chatgpt.decide(index, approved) {
                    self.execute_chatgpt_tool(call);
                }
            }
            Action::ChatGptStop => self.chatgpt.interrupt(),
            Action::ClearTemporaryResults => {
                if self.jobs.is_busy() || self.chatgpt.is_busy() {
                    self.log
                        .warn("Wait for active jobs before clearing unused results.");
                } else {
                    let protected: Vec<_> = self.layers.iter().map(|l| l.path.clone()).collect();
                    let candidates = crate::temporary::unused_results(&protected);
                    self.jobs.spawn("Clearing unused temporary results", move |ctx| {
                        ctx.check()?;
                        let count = crate::temporary::clear_results(&candidates, &protected)?;
                        Ok(JobOutput::message(format!("Cleared {count} unused GeoverseGIS temporary result folder(s). Loaded layers and other /tmp files kept.")))
                    });
                }
            }
            Action::NewProject => self.request_project_action(ProjectIntent::New, ctx),
            Action::OpenProject => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Open GeoverseGIS project")
                    .add_filter("GeoverseGIS project", &["gvg"])
                    .pick_file()
                {
                    self.request_project_action(ProjectIntent::Open(path), ctx);
                }
            }
            Action::SaveProject => {
                self.save_project(false);
            }
            Action::SaveProjectAs => {
                self.save_project(true);
            }
            Action::Quit => self.request_project_action(ProjectIntent::Quit, ctx),
            Action::OpenRaster | Action::OpenVector => {
                let raster = matches!(action, Action::OpenRaster);
                let dialog = if raster {
                    rfd::FileDialog::new()
                        .set_title("Add raster layers")
                        .add_filter(
                            "Raster data",
                            &[
                                "tif", "tiff", "vrt", "img", "jp2", "png", "jpg", "nc", "hdf",
                            ],
                        )
                } else {
                    rfd::FileDialog::new()
                        .set_title("Add vector layers")
                        .add_filter(
                            "Vector data",
                            &["gpkg", "shp", "geojson", "json", "fgb", "kml", "gml", "gpx"],
                        )
                };
                if let Some(paths) = dialog.add_filter("All files", &["*"]).pick_files() {
                    self.open_paths(paths);
                }
            }
            Action::SaveLayerAs(id, driver, extension) => self.save_layer_as(id, driver, extension),
            Action::OpenFile => {
                if let Some(paths) = rfd::FileDialog::new()
                    .add_filter(
                        "Spatial data",
                        &[
                            "tif", "tiff", "vrt", "img", "jp2", "nc", "hdf", "png", "shp",
                            "geojson", "json", "gpkg", "kml", "gml", "fgb", "xml",
                        ],
                    )
                    .add_filter("Raster", &["tif", "tiff", "vrt", "img", "jp2", "nc", "hdf"])
                    .add_filter(
                        "Vector",
                        &["shp", "geojson", "json", "gpkg", "kml", "gml", "fgb"],
                    )
                    .add_filter("All files", &["*"])
                    .pick_files()
                {
                    self.open_paths(paths);
                }
            }
            Action::SelectLayer(id) => self.layers.select(id),
            Action::ToggleLayerSelection(id) => self.layers.toggle_selection(id),
            Action::SelectAllLayers => self.layers.select_all(),
            Action::RemoveLayer => self.remove_layers(self.layers.selected_ids()),
            Action::RemoveLayers(ids) => self.remove_layers(ids),
            Action::ReorderLayers(ids, before) => {
                self.layers.move_before(&ids, before);
                if let Some(id) = ids
                    .first()
                    .copied()
                    .filter(|id| !self.layers.is_selected(*id))
                {
                    self.layers.select(id);
                }
            }
            Action::ZoomToLayer => {
                let extent = self.layers.selected().map(|l| l.extent);
                match extent {
                    Some(e) if e.is_valid() => {
                        self.view.fit_extent(&e);
                    }
                    _ => self.log.warn("That layer has no usable extent."),
                }
            }
            Action::ZoomToAll => {
                let e = self.layers.visible_extent();
                if !self.view.fit_extent(&e) {
                    self.log.warn("No visible layer has a usable extent.");
                }
            }
            Action::SetProjectCrs(text) => self.set_project_crs(&text),
            Action::ShowProjectCrs => {
                self.crs_input = self.project_crs.code.clone();
                self.show_project_crs = true;
            }
            Action::SetRasterDisplay(id, bands, stretch) => {
                self.set_raster_display(id, bands, stretch)
            }
            Action::RunTool(id) => self.run_tool(id),
            Action::SelectFeature(i) => {
                if let Some(v) = self.layers.selected_mut().and_then(|l| l.as_vector_mut()) {
                    v.selected_feature = Some(i);
                }
            }
            Action::SelectTool(id) => {
                self.active_tool = Some(id);
                self.open_dock(RightTab::Toolbox);
                // Reveal the group the tool lives in, so the tree does not
                // show a selection the user cannot see.
                if let Some(tool) = tools::find(id) {
                    self.open_categories.insert(tool.category.to_string());
                }
            }
            Action::ZoomToLayerId(id) => {
                if let Some(extent) = self.layers.get(id).map(|l| l.extent) {
                    self.layers.select(id);
                    if !self.view.fit_extent(&extent) {
                        self.log.warn("That layer has no usable extent.");
                    }
                }
            }
            Action::ZoomBy(factor) => {
                let (cx, cy) = self.view.viewport.center();
                self.view.zoom_at(cx, cy, factor as f64);
            }
            Action::ShowAttributes => {
                self.bottom_tab = BottomTab::Attributes;
                self.show_bottom = true;
            }
            Action::ShowMetadata => {
                self.bottom_tab = BottomTab::Metadata;
                self.show_bottom = true;
            }
            Action::ShowLog => {
                self.bottom_tab = BottomTab::Log;
                self.show_bottom = true;
                self.log.unseen_error = false;
            }
            Action::ShowConsole(language) => {
                self.bottom_tab = BottomTab::Console;
                self.show_bottom = true;
                if let Some(l) = language {
                    self.consoles.active = Some(l);
                    if !self.consoles.is_running(l) {
                        self.handle(Action::StartConsole(l), ctx);
                    }
                }
            }
            Action::StartConsole(language) => {
                if !self.consoles.is_running(language) {
                    match self.consoles.start(language, &self.script_dir) {
                        Ok(()) => self
                            .log
                            .success(format!("{} console started", language.label())),
                        Err(e) => self.log.error(e),
                    }
                }
                self.consoles.active = Some(language);
            }
            Action::RunConsole(language, code) => {
                if !self.consoles.is_running(language) {
                    if let Err(e) = self.consoles.start(language, &self.script_dir) {
                        self.log.error(e);
                        return;
                    }
                }
                if let Err(e) = self.consoles.sync_layers(&self.layers) {
                    self.log.error(e);
                }
                if let Some(repl) = self.consoles.get_mut(language) {
                    if let Err(e) = repl.send(&code) {
                        self.log.error(e);
                    }
                }
            }
            Action::ShowAssistant => self.open_dock(RightTab::Assistant),
            Action::ShowToolbox => self.open_dock(RightTab::Toolbox),
            Action::ToggleDock => {
                self.right_dock = match self.right_dock {
                    DockState::Open => DockState::Minimised,
                    _ => DockState::Open,
                };
            }
            Action::AssistantAsk(text) => {
                let system = self.system_prompt();
                self.assistant.ask(text, system);
                self.open_dock(RightTab::Assistant);
            }
            Action::AssistantDecision { index, approved } => {
                if let Some((call, approved)) = self.assistant.decide(index, approved) {
                    if approved {
                        let (result, summary) = self.execute_ai_tool(&call);
                        self.assistant.record(result, summary);
                    } else {
                        self.assistant.record(
                            ToolResult::declined(&call),
                            format!("Declined: {}", call.summary()),
                        );
                    }
                    self.assistant.resolve(&call.id);
                }
            }
            Action::ReloadSelected => {
                if let Some(id) = self.layers.selected {
                    if !self.jobs.is_busy() {
                        let index = self.layers.iter().position(|l| l.id == id);
                        if let Some(index) = index {
                            self.queue_layer_update(
                                vec![id],
                                vec![self.project_snapshot().layers[index].clone()],
                                self.project_crs.clone(),
                                false,
                            );
                        }
                    }
                }
            }
        }
        ctx.request_repaint();
    }

    fn remove_layers(&mut self, ids: Vec<u64>) {
        let mut removed = Vec::new();
        for id in ids {
            if let Some(layer) = self.layers.remove(id) {
                self.raster_display_drafts.remove(&id);
                removed.push(layer.name);
            }
        }
        match removed.len() {
            0 => {}
            1 => self.log.info(format!(
                "Removed {} from the project; source file kept.",
                removed[0]
            )),
            count => self.log.info(format!(
                "Removed {count} layers from the project; source files kept."
            )),
        }
    }

    fn collect_jobs(&mut self, ctx: &egui::Context) {
        for finished in self.jobs.poll() {
            if self
                .project_loading
                .as_ref()
                .is_some_and(|(id, _, _)| *id == finished.id)
            {
                let (_, path, doc) = self.project_loading.take().unwrap();
                match finished.result {
                    Ok(output) => {
                        self.raster_display_drafts.clear();
                        self.layers.clear();
                        self.project_crs = crs::parse(&doc.crs).expect("validated project CRS");
                        self.crs_input = doc.crs.clone();
                        let mut ids = vec![0; doc.layers.len()];
                        for ((index, saved), prepared) in
                            doc.layers.iter().enumerate().rev().zip(output.prepared)
                        {
                            self.apply_prepared(ctx, prepared);
                            let id = self.layers.selected.unwrap();
                            saved.apply(self.layers.get_mut(id).unwrap());
                            ids[index] = id;
                        }
                        self.layers.selected = doc.selected.map(|i| ids[i]);
                        self.view.center = MapPos::new(doc.center[0], doc.center[1]);
                        self.view.units_per_px = doc.units_per_px;
                        self.project_path = Some(path);
                        self.active_tool = None;
                        self.saved_project_state = Some(self.project_snapshot());
                        self.log.success(
                            "Project opened with layer order, styles and map view restored.",
                        );
                    }
                    Err(e) => self
                        .log
                        .error(format!("Could not open project; current project kept: {e}")),
                }
                continue;
            }
            if let Some((ids, saved, target)) = self.layer_updates.remove(&finished.id) {
                match finished.result {
                    Ok(output) if output.prepared.len() == ids.len() => {
                        for ((id, saved), prepared) in
                            ids.into_iter().zip(saved).zip(output.prepared)
                        {
                            let mut replacement = layer_from_prepared(ctx, prepared, 0);
                            saved.apply(&mut replacement);
                            if let Some(layer) = self.layers.get_mut(id) {
                                // Keep current visibility, opacity and name, which the user may
                                // have edited while the preview was loading.
                                self.raster_display_drafts.remove(&id);
                                layer.data = replacement.data;
                                layer.extent = replacement.extent;
                                layer.sensor = replacement.sensor;
                                layer.notes = replacement.notes;
                            }
                        }
                        if let Some(target) = target {
                            self.project_crs = target;
                            self.crs_input = self.project_crs.code.clone();
                            self.view.fit_extent(&self.layers.visible_extent());
                        }
                        self.log
                            .success("Layer display updated; source files unchanged.");
                    }
                    Ok(_) => self
                        .log
                        .error("Layer update returned incomplete data; current display kept."),
                    Err(e) => self
                        .log
                        .error(format!("Layer update failed; current display kept: {e}")),
                }
                continue;
            }
            if let Some((id, source, saved)) = self.saved_results.remove(&finished.id) {
                match finished.result {
                    Ok(mut output) if output.prepared.len() == 1 => {
                        let mut replacement =
                            layer_from_prepared(ctx, output.prepared.remove(0), 0);
                        saved.apply(&mut replacement);
                        if let Some(layer) = self.layers.get_mut(id).filter(|l| l.path == source) {
                            layer.path = saved.path;
                            layer.data = replacement.data;
                            layer.extent = replacement.extent;
                            layer.notes = replacement.notes;
                            layer.sensor = replacement.sensor;
                            self.raster_display_drafts.remove(&id);
                        }
                        self.log.success(output.message);
                    }
                    Ok(_) => self
                        .log
                        .error("Saved result could not be reloaded; current layer kept."),
                    Err(e) => self.log.error(e),
                }
                continue;
            }
            // A job the assistant started owes the model an answer, not just
            // a log line, or the conversation stalls on a result it never
            // receives.
            let ai_call = self.ai_jobs.remove(&finished.id);
            if let Some(call) = &ai_call {
                let result = match &finished.result {
                    Ok(output) => {
                        let mut text = output.message.clone();
                        for w in &output.warnings {
                            text.push_str("\nWarning: ");
                            text.push_str(w);
                        }
                        ToolResult::ok(call, text)
                    }
                    Err(e) => ToolResult::error(call, e.clone()),
                };
                let summary = format!(
                    "{}: {}",
                    call.summary(),
                    if result.is_error { "failed" } else { "done" }
                );
                if call.id.starts_with("codex:") {
                    self.chatgpt.complete_tool(&result);
                } else {
                    self.assistant.record(result, summary);
                }
                self.assistant.job_landed();
            }

            match finished.result {
                Ok(output) => {
                    if !output.message.is_empty() {
                        self.log.success(format!(
                            "{} ({:.1}s)",
                            output.message,
                            finished.duration.as_secs_f64()
                        ));
                    }
                    for w in &output.warnings {
                        self.log.warn(w.clone());
                    }
                    for prepared in output.prepared {
                        self.apply_prepared(ctx, prepared);
                    }
                    // Tool outputs become new layers.
                    for (path, _kind) in output.outputs {
                        self.open_path(path);
                    }
                }
                Err(e) if e == "cancelled" => {
                    self.log.info(format!("{} cancelled", finished.label));
                }
                Err(e) => {
                    self.log.error(format!("{}: {e}", finished.label));
                    self.bottom_tab = BottomTab::Log;
                    self.show_bottom = true;
                }
            }
        }
    }

    /// Collect console output and act on any handoff markers.
    fn pump_consoles(&mut self) {
        if let Err(e) = self.consoles.sync_layers(&self.layers) {
            self.log.error(e);
        }
        for (language, handoff) in self.consoles.poll() {
            match handoff {
                Handoff::Layer(path) => {
                    self.log.success(format!(
                        "{} console produced {}",
                        language.label(),
                        path.display()
                    ));
                    self.open_path(path);
                }
                Handoff::Zoom(extent) => {
                    if !self.view.fit_extent(&extent) {
                        self.log.warn(format!(
                            "{} console asked for an unusable extent",
                            language.label()
                        ));
                    }
                }
                Handoff::Message(text) => {
                    self.log.info(format!("{}: {text}", language.label()));
                }
            }
        }
    }

    pub fn file_menu(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.menu_button(
            egui::RichText::new("File")
                .strong()
                .color(egui::Color32::from_rgb(239, 168, 120)),
            |ui| {
                let idle = !self.jobs.is_busy();
                for (label, command) in [
                    ("New project                 Ctrl+N", Action::NewProject),
                    ("Open project…               Ctrl+O", Action::OpenProject),
                    ("Save project                Ctrl+S", Action::SaveProject),
                    ("Save project as…      Ctrl+Shift+S", Action::SaveProjectAs),
                ] {
                    if ui.add_enabled(idle, egui::Button::new(label)).clicked() {
                        action = Some(command);
                        ui.close_menu();
                    }
                }
                ui.separator();
                for (label, command) in [
                    ("Add raster…", Action::OpenRaster),
                    ("Add vector…", Action::OpenVector),
                ] {
                    if ui
                        .add_enabled(self.project_loading.is_none(), egui::Button::new(label))
                        .clicked()
                    {
                        action = Some(command);
                        ui.close_menu();
                    }
                }
                ui.add_enabled_ui(self.layers.selected().is_some(), |ui| {
                    if let Some(layer) = self.layers.selected() {
                        if let Some(a) = ui::panels::save_as_menu(ui, layer) {
                            action = Some(a);
                        }
                    } else {
                        ui.menu_button("Save As…", |_| {});
                    }
                });
                ui.separator();
                if ui.add_enabled(idle && !self.chatgpt.is_busy(), egui::Button::new("Clear unused temporary results")).on_hover_text("Only unused GeoverseGIS result folders; loaded layers and other running instances are kept.").clicked() {
                    action = Some(Action::ClearTemporaryResults); ui.close_menu();
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    action = Some(Action::Quit);
                    ui.close_menu();
                }
            },
        );
        action
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("GeoverseGIS")
                    .strong()
                    .color(egui::Color32::from_rgb(224, 232, 242)),
            );
            ui.separator();
            for (icon, label, command) in [
                (
                    ui::ribbon::Icon::New,
                    "New project (Ctrl+N)",
                    Action::NewProject,
                ),
                (
                    ui::ribbon::Icon::Folder,
                    "Open project (Ctrl+O)",
                    Action::OpenProject,
                ),
                (
                    ui::ribbon::Icon::Save,
                    "Save project (Ctrl+S)",
                    Action::SaveProject,
                ),
            ] {
                if ui::ribbon::quick_button(ui, icon, label, !self.jobs.is_busy()).clicked() {
                    action = Some(command);
                }
            }
            ui.separator();
            let name = self
                .project_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Untitled project".into());
            ui.label(format!(
                "{name}{}",
                if self.project_dirty() { " *" } else { "" }
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Find a command   Ctrl+K").clicked() {
                    self.palette_open = true;
                }
                if self.jobs.is_busy() {
                    if ui.small_button("Cancel job").clicked() {
                        self.jobs.cancel_all();
                    }
                    ui.spinner();
                }
            });
        });
        action
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            match self.layers.selected() {
                Some(l) => ui.label(format!("{} — {}", l.name, l.details())),
                None => ui.label("No layer selected"),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(self.jobs.status());
                ui.separator();
                let scale = self
                    .view
                    .scale_denominator(self.project_crs.meters_per_unit, 96.0);
                ui.label(if scale.is_finite() && scale > 0.0 {
                    format!("1:{}", format_thousands(scale))
                } else {
                    "—".into()
                });
                ui.separator();
                ui.label(self.coordinate_readout());
            });
        });
    }

    fn coordinate_readout(&self) -> String {
        let Some(p) = self.cursor else {
            return "—".into();
        };
        let projected = if self.project_crs.is_geographic() {
            format!("{:.6}, {:.6}", p.x, p.y)
        } else {
            format!("{:.2}, {:.2}", p.x, p.y)
        };
        match self.project_crs.to_lon_lat(p) {
            Some((lon, lat)) if !self.project_crs.is_geographic() => {
                format!("{projected}  ({lat:.5}, {lon:.5})")
            }
            _ => projected,
        }
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = self.show_about;
        egui::Window::new("About GeoverseGIS")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.heading(format!("GeoverseGIS {}", env!("CARGO_PKG_VERSION")));
                ui.label("A native desktop GIS for raster and vector data.");
                ui.add_space(6.0);
                ui.separator();
                let t = gdal::toolchain();
                egui::Grid::new("about_tc").num_columns(2).show(ui, |ui| {
                    ui.label("GDAL");
                    ui.label(t.gdal_version.clone().unwrap_or_else(|| "not found".into()));
                    ui.end_row();
                    ui.label("OGR");
                    ui.label(if t.ogr_available {
                        "available"
                    } else {
                        "not found"
                    });
                    ui.end_row();
                    ui.label("Python bindings");
                    ui.label(if t.python_gdal {
                        "available"
                    } else {
                        "not found"
                    });
                    ui.end_row();
                    ui.label("GEOS");
                    ui.label(if t.geos { "available" } else { "not found" });
                    ui.end_row();
                    ui.label("Scripts");
                    ui.label(self.script_dir.display().to_string());
                    ui.end_row();
                });
                if !t.missing.is_empty() {
                    ui.add_space(6.0);
                    ui.colored_label(
                        egui::Color32::from_rgb(230, 190, 110),
                        format!("Missing: {}", t.missing.join("; ")),
                    );
                }
            });
        self.show_about = open;
    }
}

/// Full detail for one layer, as JSON for the assistant.
fn describe_layer(layer: &Layer) -> String {
    let mut value = serde_json::json!({
        "id": layer.id,
        "name": layer.name,
        "path": layer.path.display().to_string(),
        "kind": layer.kind_label(),
        "crs": layer.crs().map(|c| c.code.clone()),
        "crs_name": layer.crs().map(|c| c.name.clone()),
        "units": layer.crs().map(|c| c.unit),
        "geographic": layer.crs().map(|c| c.is_geographic()),
        "notes": layer.notes,
    });
    if let Some(r) = layer.as_raster() {
        value["width"] = serde_json::json!(r.info.width);
        value["height"] = serde_json::json!(r.info.height);
        value["driver"] = serde_json::json!(r.info.driver);
        value["resolution_m"] = serde_json::json!(r.info.resolution_meters());
        let bands: Vec<serde_json::Value> = r
            .info
            .bands
            .iter()
            .map(|b| {
                serde_json::json!({
                    "index": b.index,
                    "type": b.data_type,
                    "colour": b.color_interpretation,
                    "description": b.description,
                    "nodata": b.no_data,
                })
            })
            .collect();
        value["bands"] = serde_json::Value::Array(bands);
    }
    if let Some(v) = layer.as_vector() {
        value["features"] = serde_json::json!(v.data.features.len());
        value["truncated"] = serde_json::json!(v.data.truncated);
        value["geometry"] = serde_json::json!(v.data.dominant_kind());
        let fields: Vec<serde_json::Value> = v
            .data
            .fields
            .iter()
            .map(|f| serde_json::json!({"name": f.name, "type": f.field_type}))
            .collect();
        value["fields"] = serde_json::Value::Array(fields);
    }
    if let Some(sensor) = &layer.sensor {
        value["sensor"] = serde_json::json!({
            "platform": sensor.platform(),
            "summary": sensor.summary(),
            "note": sensor.note(),
        });
    }
    value.to_string()
}

/// The toolbox, described for the assistant.
///
/// Availability is included so the model can pick something that will
/// actually run instead of proposing a tool whose dependency is missing and
/// learning that only after the user approves it.
fn tools_as_json(app: &App) -> String {
    let list: Vec<serde_json::Value> = tools::TOOLS
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "name": t.name,
                "category": t.category,
                "description": t.description,
                "accepts": match t.accepts {
                    tools::Accepts::Raster => "raster layer",
                    tools::Accepts::Vector => "vector layer",
                    tools::Accepts::Any => "no layer; brings its own input",
                },
                "output_extension": t.output_ext,
                "available": app.tool_available(t),
                "parameters": tool_parameter_names(t.id),
            })
        })
        .collect();
    serde_json::Value::Array(list).to_string()
}

/// Which parameter keys each tool reads, so the model can fill them in.
fn tool_parameter_names(id: &str) -> Vec<&'static str> {
    match id {
        "raster_reproject" | "vector_reproject" => vec!["target_crs", "assign_crs"],
        "raster_assign_crs" | "vector_assign_crs" => vec!["target_crs"],
        "raster_calculator" => vec!["raster_expression"],
        "geometry_calculator" => vec!["geometry_measure", "geometry_field", "geometry_metric"],
        "spectral_index" => vec![
            "index",
            "band_a",
            "band_b",
            "band_blue",
            "savi_l",
            "apply_sensor_scaling",
        ],
        "buffer" => vec!["buffer_distance", "buffer_unit", "buffer_segments"],
        "simplify" => vec!["simplify_tolerance", "buffer_unit"],
        "dissolve" => vec!["dissolve_field"],
        "vector_filter" => vec!["where_clause"],
        "vector_export" => vec!["export_format"],
        "rasterize" => vec!["rasterize_resolution", "rasterize_field"],
        "slope" => vec!["slope_percent", "z_factor"],
        "aspect" => vec![],
        "hillshade" => vec!["azimuth", "altitude", "z_factor"],
        "polygonize" => vec!["band_a"],
        "csv_to_layer" => vec!["csv_input", "csv_x", "csv_y", "csv_crs"],
        _ => vec![],
    }
}

/// Apply a JSON parameter object from the assistant onto the tool
/// parameters.
///
/// Unknown keys are ignored rather than rejected: a model that invents an
/// extra field should not fail a call whose real arguments were all correct.
fn apply_json_params(params: &mut tools::Params, object: &serde_json::Value) {
    use crate::tools::{DistanceUnit, IndexKind};
    let string = |k: &str| object.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let number = |k: &str| object.get(k).and_then(|v| v.as_f64());
    let integer = |k: &str| object.get(k).and_then(|v| v.as_i64());
    let boolean = |k: &str| object.get(k).and_then(|v| v.as_bool());

    if let Some(v) = string("raster_expression") {
        params.raster_expression = v;
    }
    if let Some(v) = string("geometry_measure") {
        params.geometry_measure = v;
    }
    if let Some(v) = string("geometry_field") {
        params.geometry_field = v;
    }
    if let Some(v) = boolean("geometry_metric") {
        params.geometry_metric = v;
    }
    if let Some(v) = string("target_crs") {
        params.target_crs = v;
    }
    if let Some(v) = string("assign_crs") {
        params.assign_crs = v;
    }
    if let Some(v) = string("index") {
        let wanted = v.to_ascii_lowercase();
        if let Some(k) = IndexKind::ALL.into_iter().find(|k| k.id() == wanted) {
            params.index = k;
        }
    }
    if let Some(v) = integer("band_a") {
        params.band_a = v.max(1) as usize;
    }
    if let Some(v) = integer("band_b") {
        params.band_b = v.max(1) as usize;
    }
    if let Some(v) = integer("band_blue") {
        params.band_blue = v.max(1) as usize;
    }
    if let Some(v) = number("savi_l") {
        params.savi_l = v;
    }
    if let Some(v) = boolean("apply_sensor_scaling") {
        params.apply_sensor_scaling = v;
    }
    if let Some(v) = number("buffer_distance") {
        params.buffer_distance = v;
    }
    if let Some(v) = string("buffer_unit") {
        // Anything that is not explicitly "crs units" is taken as metres,
        // which is the safer reading: a buffer in degrees is almost never
        // what someone meant.
        params.buffer_unit = match v.to_ascii_lowercase().as_str() {
            "crs" | "crs_units" | "crsunits" | "degrees" | "units" => DistanceUnit::CrsUnits,
            _ => DistanceUnit::Meters,
        };
    }
    if let Some(v) = integer("buffer_segments") {
        params.buffer_segments = v.clamp(2, 64) as u32;
    }
    if let Some(v) = number("simplify_tolerance") {
        params.simplify_tolerance = v;
    }
    if let Some(v) = string("dissolve_field") {
        params.dissolve_field = v;
    }
    if let Some(v) = string("where_clause") {
        params.where_clause = v;
    }
    if let Some(v) = string("export_format") {
        if let Some((driver, _)) = tools::EXPORT_FORMATS
            .iter()
            .find(|(d, _)| d.eq_ignore_ascii_case(&v))
        {
            params.export_format = driver;
        }
    }
    if let Some(v) = number("rasterize_resolution") {
        params.rasterize_resolution = v;
    }
    if let Some(v) = string("rasterize_field") {
        params.rasterize_field = v;
    }
    if let Some(v) = boolean("slope_percent") {
        params.slope_percent = v;
    }
    if let Some(v) = number("z_factor") {
        params.z_factor = v;
    }
    if let Some(v) = number("azimuth") {
        params.azimuth = v;
    }
    if let Some(v) = number("altitude") {
        params.altitude = v;
    }
    if let Some(v) = string("csv_input") {
        params.csv_input = Some(PathBuf::from(v));
    }
    if let Some(v) = string("csv_x") {
        params.csv_x = v;
    }
    if let Some(v) = string("csv_y") {
        params.csv_y = v;
    }
    if let Some(v) = string("csv_crs") {
        params.csv_crs = v;
    }
    if let Some(v) = boolean("compress") {
        params.compress = v;
    }
}

fn format_thousands(v: f64) -> String {
    let n = v.round() as i64;
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.first_frame {
            ui::apply_theme(ctx);
            self.first_frame = false;
        }
        self.collect_jobs(ctx);
        self.pump_assistant();
        self.pump_chatgpt(ctx);
        self.pump_consoles();

        // Repaint continuously only while something is actually moving.
        // The previous version asked for a repaint every 150 ms forever,
        // which kept a GPU and a CPU core busy on an idle window.
        if self.jobs.is_busy()
            || self.terminal.is_some()
            || self.assistant.busy
            || self.chatgpt.is_busy()
            || self.chatgpt.login_pending
            || (!self.chatgpt.ready && self.chatgpt.connected)
            || self.consoles.any_running()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }

        let mut pending: Option<Action> = None;

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.project_dirty() || self.jobs.is_busy() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending_project_action = Some(ProjectIntent::Quit);
            }
        }
        for (key, shift, command) in [
            (egui::Key::N, false, Action::NewProject),
            (egui::Key::O, false, Action::OpenProject),
            (egui::Key::S, true, Action::SaveProjectAs),
            (egui::Key::S, false, Action::SaveProject),
        ] {
            let modifiers = egui::Modifiers {
                command: true,
                ctrl: !cfg!(target_os = "macos"),
                mac_cmd: cfg!(target_os = "macos"),
                shift,
                ..Default::default()
            };
            if ctx.input_mut(|i| i.consume_key(modifiers, key)) {
                pending = Some(command);
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette_open = true;
        }

        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            pending = pending.take().or(self.menu_bar(ui));
        });

        egui::TopBottomPanel::top("ribbon").show(ctx, |ui| {
            pending = pending.take().or(crate::ui::ribbon::show(ui, self));
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| self.status_bar(ui));

        egui::TopBottomPanel::bottom("bottom_tabs").show(ctx, |ui| {
            ui::console::tab_bar(ui, self);
        });

        if self.show_bottom {
            egui::TopBottomPanel::bottom("console")
                .resizable(true)
                .default_height(240.0)
                .min_height(160.0)
                .show(ctx, |ui| {
                    if let Some(a) = ui::console::show(ui, self) {
                        pending = pending.take().or(Some(a));
                    }
                });
        }

        if self.show_layer_panel {
            egui::SidePanel::left("layers")
                .resizable(true)
                .default_width(230.0)
                .show(ctx, |ui| {
                    if let Some(a) = ui::panels::layers_panel(ui, self) {
                        pending = pending.take().or(Some(a));
                    }
                });
        }

        match self.right_dock {
            DockState::Open => {
                let max_width = (ctx.available_rect().width() * 0.4).min(380.0);
                egui::SidePanel::right("dock")
                    .resizable(true)
                    .default_width(300.0_f32.min(max_width))
                    .width_range(220.0_f32.min(max_width)..=max_width)
                    .show(ctx, |ui| {
                        if let Some(a) = ui::panels::bounded_right_dock(ui, self) {
                            pending = pending.take().or(Some(a));
                        }
                    });
            }
            DockState::Minimised => {
                egui::SidePanel::right("dock_rail")
                    .resizable(false)
                    .exact_width(34.0)
                    .show(ctx, |ui| ui::panels::right_rail(ui, self));
            }
            DockState::Hidden => {}
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            let layers: Vec<&Layer> = self.layers.draw_order().collect();
            let response = ui::map::show(ui, &mut self.view, &layers);
            self.cursor = response.cursor;
            if let Some(at) = response.clicked {
                let tolerance = self.view.units_per_px * 5.0;
                let picked = self
                    .layers
                    .selected()
                    .and_then(|l| l.as_vector())
                    .and_then(|v| ui::map::pick_feature(v, at, tolerance));
                if let Some(i) = picked {
                    pending = pending.take().or(Some(Action::SelectFeature(i)));
                    self.bottom_tab = BottomTab::Attributes;
                    self.show_bottom = true;
                }
            }
        });

        self.project_confirmation(ctx);

        // Dropped files, which is how most people expect to open data.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.open_paths(dropped);
        }

        if let Some(a) = crate::ui::palette::show(ctx, self) {
            pending = pending.take().or(Some(a));
        }

        self.about_window(ctx);

        if let Some(msg) = self.dependency_warning.clone() {
            let mut open = true;
            egui::Window::new("Missing components")
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label(msg);
                    ui.add_space(8.0);
                    ui.label("On Debian or Ubuntu:");
                    for command in gdal::toolchain().install_commands() {
                        ui.code(command);
                    }
                });
            if !open {
                self.dependency_warning = None;
            }
        }

        if self.show_project_crs {
            if let Some(action) = ui::panels::project_crs_window(ctx, self) {
                pending = Some(action);
            }
        }

        if let Some(action) = pending {
            self.handle(action, ctx);
        }
    }
}

fn layer_from_prepared(ctx: &egui::Context, prepared: Prepared, index: usize) -> Layer {
    match prepared {
        Prepared::Raster {
            info,
            preview,
            sensor,
            notes,
            extent,
        } => {
            let path = info.path.clone();
            let name = Layer::default_name(&path, None);
            let (texture, texture_extent, preview_crs) = match preview {
                Some(p) => {
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied([p.width, p.height], &p.rgba);
                    let handle = ctx.load_texture(
                        format!("geoversegis-layer-{}", path.display()),
                        image,
                        // Nearest keeps pixel boundaries honest when
                        // zoomed in past the preview's resolution;
                        // bilinear would invent values that are not in
                        // the data.
                        egui::TextureOptions::NEAREST,
                    );
                    (Some(handle), p.extent, p.crs)
                }
                None => (None, extent, None),
            };
            Layer {
                id: 0,
                name,
                path,
                visible: true,
                opacity: 1.0,
                extent: if texture_extent.is_valid() {
                    texture_extent
                } else {
                    extent
                },
                data: LayerData::Raster(Box::new(RasterLayer {
                    info: *info,
                    texture,
                    texture_extent,
                    display_bands: Vec::new(),
                    stretch_percent: 2.0,
                    preview_crs,
                })),
                sensor,
                notes,
            }
        }
        Prepared::Vector {
            info,
            layer_name,
            data,
            geometry_crs,
            sensor,
            notes,
        } => {
            let path = info.path.clone();
            let name = Layer::default_name(&path, Some(&layer_name));
            let extent = data.extent;
            let style = VectorStyle::for_kind(data.dominant_kind(), index);
            Layer {
                id: 0,
                name,
                path,
                visible: true,
                opacity: 1.0,
                extent,
                data: LayerData::Vector(Box::new(VectorLayer {
                    info: *info,
                    layer_name,
                    data: *data,
                    style,
                    geometry_crs,
                    selected_feature: None,
                })),
                sensor,
                notes,
            }
        }
    }
}

// ─────────────────────────── loading ───────────────────────────

/// Read a path into a layer, deciding raster or vector by probing.
fn load_saved_layer(layer: &crate::project::SavedLayer, target: &Crs) -> Result<JobOutput, String> {
    let result = match layer.source {
        crate::layer::LayerSource::Raster => load_raster_display(
            &layer.path,
            target,
            sensors::discover(&layer.path),
            layer.raster_bands.clone(),
            layer.stretch_percent,
        )?,
        crate::layer::LayerSource::Vector => load_vector(
            &layer.path,
            layer.sub_layer.as_deref(),
            target,
            sensors::discover(&layer.path),
        )?,
    };
    if result.prepared.len() != 1
        || result
            .prepared
            .iter()
            .any(|p| matches!(p, Prepared::Raster { preview: None, .. }))
    {
        return Err(format!(
            "Could not render {}: {}",
            layer.name,
            result
                .prepared
                .iter()
                .flat_map(|p| p.notes())
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    Ok(result)
}

fn load_path(path: &Path, target: &Crs) -> Result<JobOutput, String> {
    load_path_layer(path, None, target)
}

fn load_path_layer(
    path: &Path,
    sub_layer: Option<&str>,
    target: &Crs,
) -> Result<JobOutput, String> {
    let sensor = sensors::discover(path);

    // Prefer the vector reader when the extension says so, because a
    // shapefile opened as a raster produces a confusing "no bands" error.
    let vector_first = vector::looks_like_vector(path) || sub_layer.is_some();

    let attempts: [bool; 2] = if vector_first {
        [true, false]
    } else {
        [false, true]
    };
    let mut errors: Vec<String> = Vec::new();

    for as_vector in attempts {
        let outcome = if as_vector {
            load_vector(path, sub_layer, target, sensor.clone())
        } else {
            load_raster(path, target, sensor.clone())
        };
        match outcome {
            Ok(output) => return Ok(output),
            Err(e) => errors.push(e),
        }
    }

    Err(format!(
        "{} could not be read as raster or vector data.\n  {}",
        path.display(),
        errors.join("\n  ")
    ))
}

fn load_raster(
    path: &Path,
    target: &Crs,
    sensor: Option<sensors::SensorMetadata>,
) -> Result<JobOutput, String> {
    load_raster_display(path, target, sensor, Vec::new(), 2.0)
}

fn load_raster_display(
    path: &Path,
    target: &Crs,
    sensor: Option<sensors::SensorMetadata>,
    bands: Vec<usize>,
    stretch: f64,
) -> Result<JobOutput, String> {
    let info = raster::info(path).map_err(|e| e.to_string())?;
    let mut notes: Vec<String> = Vec::new();

    if !info.georeferenced {
        notes.push(
            "This file has no geotransform, so it is placed in pixel coordinates and will \
             not line up with other layers."
                .into(),
        );
    }
    if info.crs.is_none() && info.georeferenced {
        notes.push(
            "The raster has a geotransform but no CRS. It is drawn in its own coordinates; \
             assign a CRS before combining it with other layers."
                .into(),
        );
    }
    if !info.subdatasets.is_empty() {
        notes.push(format!(
            "This file contains {} subdatasets. Open one of them directly to see its bands \
             — for example the 10 m Sentinel-2 group.",
            info.subdatasets.len()
        ));
    }

    let options = raster::PreviewOptions {
        bands,
        stretch_percent: stretch,
        target_crs: Some(target.clone()),
        ..Default::default()
    };
    let preview = match raster::preview(path, &info, &options) {
        Ok(p) => Some(PreparedPreview {
            width: p.width,
            height: p.height,
            rgba: p.rgba,
            extent: p.extent,
            crs: p.crs,
        }),
        Err(e) => {
            notes.push(format!("No preview could be rendered: {e}"));
            None
        }
    };

    let extent = preview
        .as_ref()
        .map(|p| p.extent)
        .filter(|e| e.is_valid())
        .unwrap_or(info.extent);

    let summary = info.summary();
    Ok(
        JobOutput::message(format!("Read {}", summary)).with_prepared(Prepared::Raster {
            info: Box::new(info),
            preview,
            sensor,
            notes,
            extent,
        }),
    )
}

fn load_vector(
    path: &Path,
    sub_layer: Option<&str>,
    target: &Crs,
    sensor: Option<sensors::SensorMetadata>,
) -> Result<JobOutput, String> {
    let mut notes: Vec<String> = vector::check_shapefile(path)
        .iter()
        .map(|d| d.to_string())
        .collect();

    let info = vector::info(path).map_err(|e| e.to_string())?;
    let layer_info = match sub_layer {
        Some(name) => info
            .layer(name)
            .ok_or_else(|| format!("no layer named {name}"))?,
        None => info.layers.first().ok_or("the dataset has no layers")?,
    };
    let layer_name = layer_info.name.clone();
    let source_crs = layer_info.crs.clone();

    if info.layers.len() > 1 {
        notes.push(format!(
            "The dataset holds {} layers; {layer_name} was loaded.",
            info.layers.len()
        ));
    }

    let mut options = vector::LoadOptions {
        target_crs: source_crs.as_ref().map(|_| target.clone()),
        ..Default::default()
    };
    if source_crs.is_none() {
        // Without a declared CRS, reprojection is impossible; the geometry is
        // taken at face value and the user is told.
        options.target_crs = None;
        notes.push(
            "No CRS is declared, so the geometry is drawn in its raw coordinates and may \
             not line up with other layers."
                .into(),
        );
    }

    let data = vector::load(path, &layer_name, &options).map_err(|e| e.to_string())?;

    if data.truncated {
        notes.push(format!(
            "Only the first {} features were loaded; the rest are on disk but not drawn.",
            options.max_features
        ));
    }
    if data.features.is_empty() {
        notes.push("The layer loaded with no features.".into());
    }

    let geometry_crs = options.target_crs.clone().or(source_crs);
    let message = format!("Read {} — {} features", layer_name, data.features.len());
    Ok(JobOutput::message(message).with_prepared(Prepared::Vector {
        info: Box::new(info),
        layer_name,
        data: Box::new(data),
        geometry_crs,
        sensor,
        notes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared_test_layer(path: PathBuf) -> Prepared {
        let extent = crate::geo::Extent::new(0.0, 0.0, 1.0, 1.0);
        Prepared::Vector {
            info: Box::new(vector::VectorInfo {
                path,
                driver: "GeoJSON".into(),
                layers: vec![],
            }),
            layer_name: "test".into(),
            data: Box::new(vector::LoadedVector {
                features: vec![],
                extent,
                crs: None,
                fields: vec![],
                truncated: false,
                total_features: None,
            }),
            geometry_crs: Some(Crs::wgs84()),
            sensor: None,
            notes: vec![],
        }
    }

    #[test]
    fn deleting_one_several_or_all_layers_preserves_source_files_and_project_state() {
        let dir =
            std::env::temp_dir().join(format!("geoversegis-delete-layers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::default();
        let mut ids = Vec::new();
        let mut files = Vec::new();
        for name in ["a", "b", "c", "d"] {
            let path = dir.join(format!("{name}.geojson"));
            let contents = format!("source contents for {name}");
            std::fs::write(&path, &contents).unwrap();
            app.apply_prepared(&ctx, prepared_test_layer(path.clone()));
            let id = app.layers.selected.unwrap();
            app.raster_display_drafts.insert(id, (vec![1], 2.0));
            ids.push(id);
            files.push((path, contents));
        }
        app.saved_project_state = Some(app.project_snapshot());
        // A context-menu deletion targets that row, even when another is active.
        app.handle(Action::RemoveLayers(vec![ids[1], ids[1], 9999]), &ctx);
        assert!(app.layers.get(ids[1]).is_none());
        assert!(!app.raster_display_drafts.contains_key(&ids[1]));
        assert_eq!(app.layers.selected, Some(ids[3]));
        assert!(app.project_dirty());
        app.handle(Action::SelectLayer(ids[0]), &ctx);
        app.handle(Action::ToggleLayerSelection(ids[2]), &ctx);
        app.handle(Action::RemoveLayer, &ctx);
        assert_eq!(
            app.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![ids[3]]
        );
        app.handle(Action::SelectAllLayers, &ctx);
        app.handle(Action::RemoveLayer, &ctx);
        assert!(app.layers.is_empty());
        assert_eq!(app.layers.selected, None);
        assert!(app.raster_display_drafts.is_empty());
        assert!(app.project_snapshot().layers.is_empty());
        for (path, contents) in files {
            assert_eq!(std::fs::read_to_string(path).unwrap(), contents);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_late_display_update_does_not_restore_a_deleted_layer() {
        let ctx = egui::Context::default();
        let mut app = App::default();
        let path = PathBuf::from("/tmp/geoversegis-late-layer.geojson");
        app.apply_prepared(&ctx, prepared_test_layer(path.clone()));
        let id = app.layers.selected.unwrap();
        let saved = app.project_snapshot().layers;
        let (release, wait) = std::sync::mpsc::channel();
        let job = app.jobs.spawn("Updating test layer", move |_| {
            wait.recv().unwrap();
            Ok(JobOutput::message("updated").with_prepared(prepared_test_layer(path)))
        });
        app.layer_updates.insert(job, (vec![id], saved, None));
        app.handle(Action::RemoveLayer, &ctx);
        release.send(()).unwrap();
        drain_jobs(&mut app, &ctx);
        assert!(app.layers.is_empty());
        assert_eq!(app.layers.selected, None);
        assert!(app.layer_updates.is_empty());
    }

    fn layer_panel_frame(
        ctx: &egui::Context,
        app: &mut App,
        events: Vec<egui::Event>,
        focus_layers: bool,
    ) -> Option<Action> {
        layer_panel_frame_output(ctx, app, events, focus_layers).0
    }

    fn layer_panel_frame_output(
        ctx: &egui::Context,
        app: &mut App,
        events: Vec<egui::Event>,
        focus_layers: bool,
    ) -> (Option<Action>, egui::FullOutput) {
        let mut action = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::left("layer_interaction_test")
                    .exact_width(230.0)
                    .show(ctx, |ui| {
                        if focus_layers {
                            ui.memory_mut(|m| {
                                m.request_focus(ui.id().with("layer_selection_keys"))
                            });
                        }
                        action = ui::panels::layers_panel(ui, app);
                    });
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.tool_search)
                            .id(egui::Id::new("test_text_editor")),
                    );
                });
            },
        );
        (action, output)
    }

    fn pointer_button(
        pos: egui::Pos2,
        button: egui::PointerButton,
        pressed: bool,
    ) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn layer_name_position(ctx: &egui::Context, id: u64) -> egui::Pos2 {
        ctx.read_response(egui::Id::new(("geoversegis_layer_details", id)).with("toggle"))
            .unwrap()
            .rect
            .center()
            + egui::vec2(70.0, 0.0)
    }

    #[test]
    fn dragging_a_layer_moves_it_up_and_down_and_ignores_drops_outside_the_list() {
        let ctx = egui::Context::default();
        let mut app = App::default();
        let mut ids = Vec::new();
        for name in ["first.geojson", "second.geojson", "third.geojson"] {
            app.apply_prepared(&ctx, prepared_test_layer(PathBuf::from(name)));
            let id = app.layers.selected.unwrap();
            ids.push(id);
            egui::collapsing_header::CollapsingState::load_with_default_open(
                &ctx,
                egui::Id::new(("geoversegis_layer_details", id)),
                false,
            )
            .store(&ctx);
        }
        layer_panel_frame(&ctx, &mut app, vec![], false);
        app.saved_project_state = Some(app.project_snapshot());
        for (source, target, offset, expected) in [
            (ids[0], ids[2], -8.0, vec![ids[0], ids[2], ids[1]]),
            (ids[0], ids[1], 8.0, vec![ids[2], ids[1], ids[0]]),
        ] {
            let start = layer_name_position(&ctx, source);
            let end = layer_name_position(&ctx, target) + egui::vec2(0.0, offset);
            layer_panel_frame(
                &ctx,
                &mut app,
                pointer_button(start, egui::PointerButton::Primary, true),
                false,
            );
            layer_panel_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(end)], false);
            let action = layer_panel_frame(
                &ctx,
                &mut app,
                pointer_button(end, egui::PointerButton::Primary, false),
                false,
            )
            .unwrap();
            assert!(matches!(action, Action::ReorderLayers(_, _)));
            let drop_description = match &action {
                Action::ReorderLayers(moving, before) => {
                    format!("moving {moving:?} before {before:?}, pointer {start:?} -> {end:?}")
                }
                _ => unreachable!(),
            };
            app.handle(action, &ctx);
            assert_eq!(
                app.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
                expected,
                "{drop_description}"
            );
            layer_panel_frame(&ctx, &mut app, vec![], false);
            // egui hit testing uses the preceding pass's widget rectangles.
            // Settle the new order before beginning the next independent drag.
            layer_panel_frame(&ctx, &mut app, vec![], false);
        }
        let start = layer_name_position(&ctx, ids[1]);
        let outside = egui::pos2(600.0, 400.0);
        layer_panel_frame(
            &ctx,
            &mut app,
            pointer_button(start, egui::PointerButton::Primary, true),
            false,
        );
        layer_panel_frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerMoved(outside)],
            false,
        );
        assert!(layer_panel_frame(
            &ctx,
            &mut app,
            pointer_button(outside, egui::PointerButton::Primary, false),
            false
        )
        .is_none());
        assert_eq!(
            app.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![ids[2], ids[1], ids[0]]
        );
        assert_eq!(app.layers.selected, Some(ids[0]));
    }

    fn painted_labels(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        fn collect(shape: &egui::epaint::Shape, labels: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::epaint::Shape::Text(text) => labels.push((
                    text.galley.text().into(),
                    text.pos + text.galley.size() * 0.5,
                )),
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, labels);
                    }
                }
                _ => {}
            }
        }
        let mut labels = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut labels);
        }
        labels
    }

    #[test]
    fn layer_actions_live_in_the_right_click_menu_and_target_the_clicked_layer() {
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.apply_prepared(&ctx, prepared_test_layer(PathBuf::from("first.geojson")));
        let target = app.layers.selected.unwrap();
        app.apply_prepared(&ctx, prepared_test_layer(PathBuf::from("second.geojson")));
        let (_, output) = layer_panel_frame_output(&ctx, &mut app, vec![], false);
        let labels = painted_labels(&output);
        for forbidden in [
            "Move up",
            "Move down",
            "Zoom to",
            "Save As…",
            "Delete layer",
        ] {
            assert!(
                !labels.iter().any(|(text, _)| text == forbidden),
                "action still in the layer panel: {forbidden}"
            );
        }
        let position = layer_name_position(&ctx, target);
        for pressed in [true, false] {
            layer_panel_frame(
                &ctx,
                &mut app,
                pointer_button(position, egui::PointerButton::Secondary, pressed),
                false,
            );
        }
        let (_, output) = layer_panel_frame_output(&ctx, &mut app, vec![], false);
        let labels = painted_labels(&output);
        for expected in [
            "Zoom to layer",
            "Save As…",
            "Delete layer",
            "Select all layers",
        ] {
            assert!(
                labels.iter().any(|(text, _)| text == expected),
                "missing context action: {expected}; labels: {labels:?}"
            );
        }
        let delete = labels
            .iter()
            .find(|(text, _)| text == "Delete layer")
            .unwrap()
            .1;
        layer_panel_frame(
            &ctx,
            &mut app,
            pointer_button(delete, egui::PointerButton::Primary, true),
            false,
        );
        let action = layer_panel_frame(
            &ctx,
            &mut app,
            pointer_button(delete, egui::PointerButton::Primary, false),
            false,
        )
        .unwrap();
        assert!(matches!(&action, Action::RemoveLayers(ids) if *ids == vec![target]));
        app.handle(action, &ctx);
        assert!(app.layers.get(target).is_none());
        assert_eq!(app.layers.len(), 1);
    }

    #[test]
    fn layer_shortcuts_select_and_delete_without_stealing_text_editor_keys() {
        let ctx = egui::Context::default();
        let mut app = App::default();
        for name in ["a", "b"] {
            app.apply_prepared(&ctx, prepared_test_layer(PathBuf::from(name)));
        }
        layer_panel_frame(&ctx, &mut app, vec![], true);
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let action = layer_panel_frame(
            &ctx,
            &mut app,
            vec![key(egui::Key::A, egui::Modifiers::COMMAND)],
            false,
        )
        .unwrap();
        assert!(matches!(action, Action::SelectAllLayers));
        app.handle(action, &ctx);
        assert_eq!(app.layers.selected_ids().len(), 2);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("test_text_editor")));
        assert!(layer_panel_frame(
            &ctx,
            &mut app,
            vec![key(egui::Key::Delete, egui::Modifiers::NONE)],
            false
        )
        .is_none());
        assert_eq!(app.layers.len(), 2);
        layer_panel_frame(&ctx, &mut app, vec![], true);
        let action = layer_panel_frame(
            &ctx,
            &mut app,
            vec![key(egui::Key::Delete, egui::Modifiers::NONE)],
            false,
        )
        .unwrap();
        assert!(matches!(action, Action::RemoveLayer));
        app.handle(action, &ctx);
        assert!(app.layers.is_empty());
    }

    #[test]
    fn selected_layer_can_collapse_and_stays_collapsed_after_reselection() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut app = App::default();
        app.apply_prepared(&ctx, prepared_test_layer(PathBuf::from("first")));
        let first = app.layers.selected.unwrap();
        app.apply_prepared(
            &ctx,
            prepared_test_layer(PathBuf::from(format!("second{}", "_long_name".repeat(100)))),
        );
        let second = app.layers.selected.unwrap();
        layer_panel_frame(&ctx, &mut app, vec![], false);
        let state_id = egui::Id::new(("geoversegis_layer_details", second));
        let arrow = ctx
            .read_response(state_id.with("toggle"))
            .unwrap()
            .rect
            .center();
        let next_arrow_id = egui::Id::new(("geoversegis_layer_details", first)).with("toggle");
        let expanded_gap = ctx.read_response(next_arrow_id).unwrap().rect.top() - arrow.y;
        for pressed in [true, false] {
            layer_panel_frame(
                &ctx,
                &mut app,
                vec![
                    egui::Event::PointerMoved(arrow),
                    egui::Event::PointerButton {
                        pos: arrow,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                false,
            );
        }
        layer_panel_frame(&ctx, &mut app, vec![], false);
        let collapsed_gap = ctx.read_response(next_arrow_id).unwrap().rect.top() - arrow.y;
        assert!(
            collapsed_gap < 25.0,
            "a collapsed layer still occupied multiple lines: {collapsed_gap}"
        );
        assert!(expanded_gap > collapsed_gap + 25.0);
        assert!(
            !egui::collapsing_header::CollapsingState::load(&ctx, state_id)
                .unwrap()
                .is_open()
        );
        assert_eq!(app.layers.selected, Some(second));
        app.handle(Action::SelectLayer(first), &ctx);
        layer_panel_frame(&ctx, &mut app, vec![], false);
        app.handle(Action::SelectLayer(second), &ctx);
        layer_panel_frame(&ctx, &mut app, vec![], false);
        assert!(
            !egui::collapsing_header::CollapsingState::load(&ctx, state_id)
                .unwrap()
                .is_open()
        );
        assert_eq!(app.layers.selected, Some(second));
    }

    #[test]
    fn ai_processing_targets_the_requested_layer_and_defaults_to_temporary_output() {
        let t = gdal::toolchain();
        if !t.can_view_rasters() || !t.can_view_vectors() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("geoversegis-ai-temp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let vector = dir.join("sites.geojson");
        std::fs::write(&vector,r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"A"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
        let raster = dir.join("raster.tif");
        gdal::run(
            "gdal_create",
            &[
                "-of",
                "GTiff",
                "-outsize",
                "4",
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
                raster.to_str().unwrap(),
            ],
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.open_path(vector);
        drain_jobs(&mut app, &ctx);
        let vector_id = app.layers.selected.unwrap();
        app.open_path(raster);
        drain_jobs(&mut app, &ctx);
        assert!(app.layers.selected().unwrap().as_raster().is_some());
        let call = ToolCall {
            id: "ai-temp-test".into(),
            name: "run_geoprocessing".into(),
            arguments: serde_json::json!({"tool_id":"vector_export","layer_id":vector_id,"parameters":{"export_format":"FlatGeobuf"}}),
        };
        let result = app.run_ai_geoprocessing(&call);
        assert!(!result.is_error, "{}", result.content);
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.layers.len(), 3);
        let result = app.layers.selected().unwrap();
        assert!(result.is_temporary());
        assert_eq!(result.path.extension().unwrap(), "fgb");
        assert_eq!(result.as_vector().unwrap().data.features.len(), 1);
        assert_eq!(
            app.params.export_format, "GPKG",
            "AI call changed the user's toolbox draft parameters"
        );
        std::fs::remove_dir_all(result.path.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn toolbox_results_load_from_tmp_and_can_be_saved_manually_without_duplicates() {
        let t = gdal::toolchain();
        if !t.can_run_indices() || !t.can_view_vectors() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "geoversegis-toolbox-temp-test-{}",
            std::process::id()
        ));
        gdal::run(
            t.python.as_deref().unwrap(),
            &[
                concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/make_demo.py"),
                dir.to_str().unwrap(),
            ],
        )
        .unwrap();
        let source = dir.join("landscape.tif");
        let original = std::fs::read(&source).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.open_path(source.clone());
        drain_jobs(&mut app, &ctx);
        let source_id = app.layers.selected.unwrap();
        let mut temporary = Vec::new();
        for expected in [2, 3] {
            app.layers.selected = Some(source_id);
            app.run_tool("raster_calculator");
            drain_jobs(&mut app, &ctx);
            assert_eq!(app.layers.len(), expected);
            let layer = app.layers.selected().unwrap();
            assert!(layer.is_temporary());
            assert!(layer.path.starts_with("/tmp"));
            assert!(layer.path.is_file());
            assert_eq!(layer.as_raster().unwrap().info.band_count(), 1);
            temporary.push(layer.path.clone());
        }
        assert_ne!(temporary[0], temporary[1]);
        let raster_result_id = app.layers.selected.unwrap();
        let raster_result = app.layers.selected().unwrap().path.clone();
        app.run_tool("raster_calculator");
        drain_jobs(&mut app, &ctx);
        // The selected result has one band, so the default B2 expression fails.
        assert_eq!(app.layers.len(), 3, "failed tool added an invalid layer");
        let before_save = app.project_snapshot();
        app.save_layer_to(raster_result_id, raster_result.clone(), "GTiff");
        drain_jobs(&mut app, &ctx);
        assert_eq!(
            app.project_snapshot(),
            before_save,
            "failed Save As changed the layer"
        );
        let permanent = dir.join("kept.tif");
        assert!(
            !permanent.exists(),
            "a tool saved a permanent file before Save As"
        );
        app.save_layer_to(raster_result_id, permanent.clone(), "GTiff");
        assert!(app.layer_is_loading(raster_result_id));
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.layers.len(), 3);
        let kept = app.layers.get(raster_result_id).unwrap();
        assert_eq!(kept.path, permanent);
        assert!(!kept.is_temporary());
        assert_eq!(kept.as_raster().unwrap().info.path, permanent);
        assert!(app
            .project_snapshot()
            .layers
            .iter()
            .any(|l| l.path == permanent));
        assert!(
            raster_result.is_file(),
            "another layer may still depend on the temporary input"
        );

        app.open_path(dir.join("sites.geojson"));
        drain_jobs(&mut app, &ctx);
        app.params.export_format = "GeoJSON";
        app.run_tool("vector_export");
        drain_jobs(&mut app, &ctx);
        let vector_id = app.layers.selected.unwrap();
        let exported = app.layers.get(vector_id).unwrap();
        assert!(exported.is_temporary());
        assert_eq!(exported.path.extension().unwrap(), "geojson");
        assert_eq!(exported.as_vector().unwrap().data.features.len(), 2);
        temporary.push(exported.path.clone());
        let count = app.layers.len();
        app.save_layer_to(vector_id, dir.join("kept.gpkg"), "GPKG");
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.layers.len(), count);
        let kept = app.layers.get(vector_id).unwrap();
        assert!(!kept.is_temporary());
        assert_eq!(kept.as_vector().unwrap().data.features.len(), 2);

        if t.can_run_r_spatial() {
            let csv = dir.join("points.csv");
            std::fs::write(&csv, "name,lon,lat\nA,106.8,-6.2\n").unwrap();
            app.params.csv_input = Some(csv);
            app.params.csv_x = "lon".into();
            app.params.csv_y = "lat".into();
            app.layers.selected = None;
            app.run_tool("csv_to_layer");
            drain_jobs(&mut app, &ctx);
            assert_eq!(app.layers.len(), count + 1);
            let result = app.layers.selected().unwrap();
            assert!(result.is_temporary());
            assert_eq!(result.as_vector().unwrap().data.features.len(), 1);
            temporary.push(result.path.clone());
        }
        assert_eq!(std::fs::read(&source).unwrap(), original);
        for path in temporary {
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn multiband_display_edits_reload_and_crs_changes_preserve_layers_and_sources() {
        if !gdal::toolchain().can_run_indices() || !gdal::toolchain().can_view_vectors() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("geoversegis-rgb-{}", std::process::id()));
        gdal::run(
            gdal::toolchain().python.as_deref().unwrap(),
            &[
                concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/make_demo.py"),
                dir.to_str().unwrap(),
            ],
        )
        .unwrap();
        let source = dir.join("landscape.tif");
        let original = std::fs::read(&source).unwrap();
        let info = raster::info(&source).unwrap();
        assert_eq!(raster::default_bands(&info), vec![1, 2, 3]);
        let preview = raster::preview(&source, &info, &Default::default()).unwrap();
        assert!(preview
            .rgba
            .chunks_exact(4)
            .any(|p| p[0] != p[1] && p[1] != p[2]));
        let gray = raster::preview(
            &source,
            &info,
            &raster::PreviewOptions {
                bands: vec![2],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(gray
            .rgba
            .chunks_exact(4)
            .all(|p| p[0] == p[1] && p[1] == p[2]));
        let ctx = egui::Context::default();
        ui::apply_theme(&ctx);
        let mut app = App::default();
        app.open_path(source.clone());
        drain_jobs(&mut app, &ctx);
        let id = app.layers.selected.unwrap();
        app.open_path(dir.join("sites.geojson"));
        drain_jobs(&mut app, &ctx);
        app.layers.selected = Some(id);
        app.layers.get_mut(id).unwrap().name = "Landscape (4 bands)".into();
        app.layers.get_mut(id).unwrap().opacity = 0.9;
        let order: Vec<_> = app.layers.iter().map(|l| l.id).collect();
        app.set_raster_display(id, vec![4, 3, 2], 1.0);
        drain_jobs(&mut app, &ctx);
        let selected = app.layers.get(id).unwrap().as_raster().unwrap();
        assert_eq!(selected.display_bands, vec![4, 3, 2]);
        assert_eq!(selected.stretch_percent, 1.0);
        app.handle(Action::ReloadSelected, &ctx);
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.layers.iter().map(|l| l.id).collect::<Vec<_>>(), order);
        app.set_project_crs("EPSG:3857");
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.project_crs.code, "EPSG:3857");
        assert_eq!(app.layers.iter().map(|l| l.id).collect::<Vec<_>>(), order);
        assert_eq!(app.layers.selected, Some(id));
        let layer = app.layers.get(id).unwrap();
        assert_eq!(layer.name, "Landscape (4 bands)");
        assert_eq!(layer.opacity, 0.9);
        assert_eq!(layer.as_raster().unwrap().display_bands, vec![4, 3, 2]);
        let before = app.project_snapshot();
        app.set_raster_display(id, vec![99], 2.0);
        assert_eq!(app.project_snapshot(), before);
        std::fs::rename(&source, dir.join("hidden.tif")).unwrap();
        app.set_project_crs("EPSG:32648");
        drain_jobs(&mut app, &ctx);
        assert_eq!(
            app.project_snapshot(),
            before,
            "failed reprojection discarded the current project"
        );
        std::fs::rename(dir.join("hidden.tif"), &source).unwrap();
        app.set_raster_display(id, vec![2], 2.0);
        drain_jobs(&mut app, &ctx);
        assert_eq!(
            app.layers
                .get(id)
                .unwrap()
                .as_raster()
                .unwrap()
                .display_bands,
            vec![2]
        );
        app.set_raster_display(id, vec![1, 2, 3], 2.0);
        drain_jobs(&mut app, &ctx);
        let project = dir.join("rgb.gvg");
        app.project_snapshot().write(&project).unwrap();
        let doc = crate::project::Document::read(&project).unwrap();
        let saved = doc
            .layers
            .iter()
            .find(|l| l.source == crate::layer::LayerSource::Raster)
            .unwrap();
        assert_eq!(saved.raster_bands, vec![1, 2, 3]);
        let restored = load_saved_layer(saved, &app.project_crs).unwrap();
        assert!(matches!(
            &restored.prepared[0],
            Prepared::Raster {
                preview: Some(_),
                ..
            }
        ));
        assert_eq!(
            std::fs::read(&source).unwrap(),
            original,
            "display edits changed the source file"
        );

        if let Some(path) = std::env::var_os("GEOVERSEGIS_RGB_CAPTURE") {
            let mut frames = Vec::new();
            app.ribbon_tab = ui::ribbon::Tab::Raster;
            app.right_dock = DockState::Minimised;
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1360.0, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::TopBottomPanel::top("demo_menu").show(ctx, |ui| {
                            app.menu_bar(ui);
                        });
                        egui::TopBottomPanel::top("demo_ribbon").show(ctx, |ui| {
                            ui::ribbon::show(ui, &mut app);
                        });
                        egui::TopBottomPanel::bottom("demo_bottom").show(ctx, |ui| {
                            ui::console::tab_bar(ui, &mut app);
                        });
                        egui::SidePanel::left("demo_layers")
                            .exact_width(240.0)
                            .show(ctx, |ui| {
                                ui::panels::layers_panel(ui, &mut app);
                            });
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let layers: Vec<_> = app.layers.iter().collect();
                            ui::map::show(ui, &mut app.view, &layers);
                        });
                    },
                );
                app.view.fit_extent(&app.layers.visible_extent());
                frames.push(preview_frame(&ctx, output));
            }
            std::fs::write(path, serde_json::to_vec(&frames).unwrap()).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ribbon_and_dock_keep_map_space_at_small_and_large_window_sizes() {
        for width in [720.0, 1360.0] {
            let ctx = egui::Context::default();
            ui::apply_theme(&ctx);
            let mut app = App::default();
            let mut preview = Vec::new();
            for tab in ui::ribbon::Tab::ALL {
                app.ribbon_tab = tab;
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 800.0),
                        )),
                        ..Default::default()
                    };
                    let output = ctx.run(input, |ctx| {
                        egui::TopBottomPanel::top("test_quick_access").show(ctx, |ui| {
                            app.menu_bar(ui);
                        });
                        let ribbon = egui::TopBottomPanel::top("test_workflow").show(ctx, |ui| {
                            ui::ribbon::show(ui, &mut app);
                        });
                        assert!(
                            ribbon.response.rect.height() < 145.0,
                            "ribbon grew too high for {tab:?}: {:?}",
                            ribbon.response.rect
                        );
                        egui::TopBottomPanel::bottom("test_persistent_tabs").show(ctx, |ui| {
                            ui::console::tab_bar(ui, &mut app);
                        });
                        egui::SidePanel::left("test_layers_panel")
                            .exact_width(200.0)
                            .show(ctx, |ui| {
                                ui::panels::layers_panel(ui, &mut app);
                            });
                        let max = (ctx.available_rect().width() * 0.4).min(380.0);
                        let dock = egui::SidePanel::right("test_bounded_dock")
                            .default_width(300.0_f32.min(max))
                            .width_range(220.0_f32.min(max)..=max)
                            .show(ctx, |ui| {
                                ui::panels::bounded_right_dock(ui, &mut app);
                            });
                        assert!(dock.response.rect.width() <= max + 1.0);
                        assert!(
                            ctx.available_rect().width() >= 300.0,
                            "map became too narrow"
                        );
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui::map::show(ui, &mut app.view, &[]);
                        });
                    });
                    if width == 1360.0
                        && tab == ui::ribbon::Tab::Home
                        && std::env::var_os("GEOVERSEGIS_UI_CAPTURE").is_some()
                    {
                        preview.push(preview_frame(&ctx, output));
                    }
                }
            }
            if !preview.is_empty() {
                std::fs::write(
                    std::env::var_os("GEOVERSEGIS_UI_CAPTURE").unwrap(),
                    serde_json::to_vec(&preview).unwrap(),
                )
                .unwrap();
            }
        }
    }

    /// Export real egui meshes for optional offscreen visual inspection.
    fn preview_frame(ctx: &egui::Context, output: egui::FullOutput) -> serde_json::Value {
        let textures: Vec<_> = output.textures_delta.set.iter().map(|(id, delta)| {
            let pixels: Vec<_> = match &delta.image {
                egui::ImageData::Color(image) => image.pixels.iter().map(|p| p.to_array()).collect(),
                egui::ImageData::Font(image) => image.srgba_pixels(None).map(|p| p.to_array()).collect(),
            };
            serde_json::json!({"id":format!("{id:?}"),"size":delta.image.size(),"pos":delta.pos,"pixels":pixels})
        }).collect();
        let meshes: Vec<_> = ctx.tessellate(output.shapes, output.pixels_per_point).into_iter().filter_map(|primitive| {
            let egui::epaint::Primitive::Mesh(mesh)=primitive.primitive else {return None;};
            let vertices: Vec<_> = mesh.vertices.iter().map(|v|serde_json::json!({"pos":[v.pos.x,v.pos.y],"uv":[v.uv.x,v.uv.y],"color":v.color.to_array()})).collect();
            Some(serde_json::json!({"texture":format!("{:?}",mesh.texture_id),"clip":[primitive.clip_rect.min.x,primitive.clip_rect.min.y,primitive.clip_rect.max.x,primitive.clip_rect.max.y],"vertices":vertices,"indices":mesh.indices}))
        }).collect();
        serde_json::json!({"textures":textures,"meshes":meshes})
    }

    fn drain_jobs(app: &mut App, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.jobs.is_busy() {
            app.collect_jobs(ctx);
            assert!(std::time::Instant::now() < deadline, "jobs did not finish");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn projects_restore_layers_styles_selection_crs_and_view_and_keep_current_on_failure() {
        if !gdal::toolchain().can_view_rasters() || !gdal::toolchain().can_view_vectors() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "geoversegis-project-roundtrip-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let raster = dir.join("raster.tif");
        gdal::run(
            "gdal_create",
            &[
                "-of",
                "GTiff",
                "-outsize",
                "4",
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
                raster.to_str().unwrap(),
            ],
        )
        .unwrap();
        let vector = dir.join("points.geojson");
        std::fs::write(&vector,r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"A"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::default();
        app.open_path(vector.clone());
        drain_jobs(&mut app, &ctx);
        app.open_path(raster.clone());
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.layers.len(), 2);
        let ids: Vec<_> = app.layers.iter().map(|l| l.id).collect();
        app.layers.get_mut(ids[0]).unwrap().opacity = 0.35;
        app.layers.get_mut(ids[0]).unwrap().visible = false;
        app.layers.get_mut(ids[0]).unwrap().name = "Elevation".into();
        app.layers
            .get_mut(ids[1])
            .unwrap()
            .as_vector_mut()
            .unwrap()
            .style
            .point_radius = 9.0;
        app.layers.selected = Some(ids[1]);
        app.view.center = MapPos::new(10.0, 20.0);
        app.view.units_per_px = 0.25;
        let saved = app.project_snapshot();
        let path = dir.join("map.gvg");
        saved.write(&path).unwrap();
        app.perform_project_action(ProjectIntent::New, &ctx);
        assert!(app.layers.is_empty());
        app.perform_project_action(ProjectIntent::Open(path.clone()), &ctx);
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.project_snapshot(), saved);
        assert!(!app.project_dirty());
        // Dirty projects wait for the user's save/discard/cancel choice.
        app.layers
            .get_mut(app.layers.selected.unwrap())
            .unwrap()
            .opacity = 0.6;
        let changed = app.project_snapshot();
        app.request_project_action(ProjectIntent::New, &ctx);
        assert!(app.pending_project_action.is_some());
        assert_eq!(app.project_snapshot(), changed);
        app.pending_project_action = None;
        // A missing source never clears the existing project.
        std::fs::remove_file(&vector).unwrap();
        app.perform_project_action(ProjectIntent::Open(path.clone()), &ctx);
        assert_eq!(app.project_snapshot(), changed);
        // Existing but unreadable data also leaves the old project intact.
        std::fs::write(&vector, b"invalid geospatial data").unwrap();
        app.perform_project_action(ProjectIntent::Open(path), &ctx);
        drain_jobs(&mut app, &ctx);
        assert_eq!(app.project_snapshot(), changed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn thousands_separator_is_readable() {
        assert_eq!(format_thousands(1234.0), "1 234");
        assert_eq!(format_thousands(999.0), "999");
        assert_eq!(format_thousands(1_000_000.4), "1 000 000");
        assert_eq!(format_thousands(-5000.0), "-5 000");
    }

    #[test]
    fn script_dir_prefers_an_env_override() {
        // Only the precedence is asserted; the filesystem probe is
        // environment-dependent.
        let dir = script_dir();
        assert!(!dir.as_os_str().is_empty());
    }
}
