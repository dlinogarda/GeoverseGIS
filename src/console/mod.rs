//! Language consoles.
//!
//! Three interpreters — Rust, Python and R — each in its own session, each
//! able to push a result straight onto the map. See [`repl`] for why they run
//! over pipes rather than a pseudo-terminal.

pub mod repl;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use repl::{Handoff, Language, Repl, Stream};

/// The set of console sessions, at most one per language.
#[derive(Default)]
pub struct Consoles {
    sessions: BTreeMap<&'static str, Repl>,
    pub active: Option<Language>,
    /// Draft text in each language's input box, kept while switching tabs.
    pub drafts: BTreeMap<&'static str, String>,
    pub start_errors: BTreeMap<&'static str, String>,
}

impl Consoles {
    /// Refresh path bindings without overwriting variables created by users.
    pub fn sync_layers(&mut self, layers: &crate::layer::LayerSet) -> Result<(), String> {
        if !self.any_running() {
            return Ok(());
        }
        let mut paths = BTreeMap::new();
        let mut kinds = BTreeMap::new();
        let mut names = BTreeMap::new();
        for layer in layers.iter() {
            let key = layer_key(layer, layers);
            paths.insert(
                key.clone(),
                layer
                    .path
                    .canonicalize()
                    .unwrap_or_else(|_| layer.path.clone())
                    .to_string_lossy()
                    .into_owned(),
            );
            kinds.insert(
                key.clone(),
                if layer.as_raster().is_some() {
                    "raster"
                } else {
                    "vector"
                },
            );
            names.insert(
                key,
                layer
                    .as_vector()
                    .map(|v| v.layer_name.as_str())
                    .unwrap_or(""),
            );
        }
        let selected = layers.selected().map(|l| {
            l.path
                .canonicalize()
                .unwrap_or_else(|_| l.path.clone())
                .to_string_lossy()
                .into_owned()
        });
        let quote = |s: &str| serde_json::to_string(s).unwrap();
        for repl in self.sessions.values_mut().filter(|r| !r.exited) {
            let code = match repl.language {
                Language::Python => format!(
                    "layer_paths = {}\nlayer_kinds = {}\nlayer_names = {}\nselected_layer = {}",
                    serde_json::to_string(&paths).unwrap(),
                    serde_json::to_string(&kinds).unwrap(),
                    serde_json::to_string(&names).unwrap(),
                    selected
                        .as_deref()
                        .map(quote)
                        .unwrap_or_else(|| "None".into())
                ),
                Language::R => {
                    let mut code = String::from(
                        "layer_paths <- list(); layer_kinds <- list(); layer_names <- list();\n",
                    );
                    for (key, path) in &paths {
                        code.push_str(&format!("layer_paths[[{}]] <- {}; layer_kinds[[{}]] <- {}; layer_names[[{}]] <- {};\n", quote(key), quote(path), quote(key), quote(kinds[key]), quote(key), quote(names[key])));
                    }
                    code.push_str(&format!(
                        "selected_layer <- {}",
                        selected
                            .as_deref()
                            .map(quote)
                            .unwrap_or_else(|| "NULL".into())
                    ));
                    code
                }
                Language::Rust => {
                    let entries = paths
                        .iter()
                        .map(|(key, path)| format!("({key:?}, {path:?})"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("let layer_paths: std::collections::HashMap<&str, &str> = std::collections::HashMap::from([{entries}]);\nlet selected_layer: Option<&str> = {};", selected.as_deref().map(|p| format!("Some({p:?})")).unwrap_or_else(|| "None".into()))
                }
            };
            repl.sync_layer_context(&code)?;
        }
        Ok(())
    }

    pub fn get(&self, language: Language) -> Option<&Repl> {
        self.sessions.get(language.label())
    }

    pub fn get_mut(&mut self, language: Language) -> Option<&mut Repl> {
        self.sessions.get_mut(language.label())
    }

    pub fn is_running(&self, language: Language) -> bool {
        self.get(language).map(|r| !r.exited).unwrap_or(false)
    }

    pub fn start(&mut self, language: Language, script_dir: &Path) -> Result<(), String> {
        let repl = match Repl::start(language, script_dir) {
            Ok(repl) => repl,
            Err(e) => {
                self.start_errors.insert(language.label(), e.clone());
                return Err(e);
            }
        };
        self.start_errors.remove(language.label());
        self.sessions.insert(language.label(), repl);
        self.active = Some(language);
        Ok(())
    }

    pub fn stop(&mut self, language: Language) {
        self.sessions.remove(language.label());
    }

    pub fn draft(&mut self, language: Language) -> &mut String {
        self.drafts.entry(language.label()).or_default()
    }

    /// Collect handoffs from every session.
    pub fn poll(&mut self) -> Vec<(Language, Handoff)> {
        let mut out = Vec::new();
        for repl in self.sessions.values_mut() {
            let language = repl.language;
            out.extend(repl.poll().into_iter().map(|h| (language, h)));
        }
        out
    }

    pub fn any_running(&self) -> bool {
        self.sessions.values().any(|r| !r.exited)
    }
}

pub fn layer_key(layer: &crate::layer::Layer, layers: &crate::layer::LayerSet) -> String {
    if layers.iter().filter(|l| l.name == layer.name).count() > 1 {
        format!("{} [{}]", layer.name, layer.id)
    } else {
        layer.name.clone()
    }
}

/// Columns a CSV coordinate pair might be hiding under.
///
/// Worth being generous: the whole point of the CSV tool is that the file
/// came from somewhere else — a GPS export, a survey form, a government
/// portal — and its column names were not chosen with this program in mind.
/// Indonesian names are included because `bujur`/`lintang` and `garis bujur`
/// are what a BIG or BPS export actually uses.
pub const X_COLUMN_NAMES: &[&str] = &[
    "lon",
    "long",
    "lng",
    "longitude",
    "x",
    "easting",
    "east",
    "bujur",
    "garis_bujur",
    "gb",
    "coord_x",
    "x_coord",
    "xcoord",
    "lon_dd",
    "decimallongitude",
];

pub const Y_COLUMN_NAMES: &[&str] = &[
    "lat",
    "latitude",
    "y",
    "northing",
    "north",
    "lintang",
    "garis_lintang",
    "gl",
    "coord_y",
    "y_coord",
    "ycoord",
    "lat_dd",
    "decimallatitude",
];

/// Guess which columns hold the coordinates.
///
/// Returns `(x, y)` as they appear in the header. Matching is
/// case-insensitive and ignores spaces, dots and underscores, so
/// `"Garis Bujur"`, `"garis_bujur"` and `"GARIS.BUJUR"` all land together.
pub fn guess_coordinate_columns(headers: &[String]) -> Option<(String, String)> {
    let normalise = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(|c| c.to_lowercase())
            .collect::<String>()
    };
    let find = |candidates: &[&str]| -> Option<String> {
        // Candidates are normalised too, or `coord_x` in this list would
        // never match a header written `Coord.X`.
        let wanted: Vec<String> = candidates.iter().map(|c| normalise(c)).collect();
        // Exact match first: a column literally called "x" should win over
        // one called "proxy" that merely contains it.
        headers
            .iter()
            .find(|h| wanted.contains(&normalise(h)))
            .or_else(|| {
                headers.iter().find(|h| {
                    let n = normalise(h);
                    // Only long candidates are matched as substrings;
                    // treating "x" that way would match almost anything.
                    wanted
                        .iter()
                        .any(|c| c.len() >= 3 && n.contains(c.as_str()))
                })
            })
            .cloned()
    };
    let x = find(X_COLUMN_NAMES)?;
    let y = find(Y_COLUMN_NAMES)?;
    (x != y).then_some((x, y))
}

/// Read a CSV header row, handling the delimiters these files turn up with.
///
/// Semicolons are the norm wherever the decimal separator is a comma, which
/// is most of continental Europe and Indonesia, so a comma-only reader fails
/// on a large share of real files.
pub fn read_csv_header(path: &Path) -> Result<(Vec<String>, char), String> {
    use std::io::{BufRead, BufReader};
    let file =
        std::fs::File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let mut first = String::new();
    BufReader::new(file)
        .read_line(&mut first)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    // A UTF-8 byte-order mark would otherwise become part of the first
    // column's name, and then no coordinate match would ever succeed on it.
    let first = first.trim_start_matches('\u{feff}').trim_end();
    if first.is_empty() {
        return Err("The file is empty.".into());
    }
    let delimiter = [';', '\t', ',', '|']
        .into_iter()
        .max_by_key(|d| first.matches(*d).count())
        .filter(|d| first.contains(*d))
        .unwrap_or(',');
    let headers: Vec<String> = first
        .split(delimiter)
        .map(|h| h.trim().trim_matches('"').to_string())
        .collect();
    Ok((headers, delimiter))
}

/// Where console helpers should write their output files.
pub fn handoff_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("geoversegis-console-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loaded_layers_are_available_and_refresh_in_python_and_r() {
        use crate::layer::{Layer, LayerData, LayerSet, VectorLayer, VectorStyle};
        let t = crate::gdal::toolchain();
        if !t.python_gdal || !t.ogr_available {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "geoversegis-console-context-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("points.geojson");
        let json = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        std::fs::write(&path, json).unwrap();
        let data = crate::gdal::vector::parse_geojson(json, 100).unwrap();
        let extent = data.extent;
        let mut layers = LayerSet::default();
        layers.add(Layer {
            id: 0,
            name: "Survey \"A\"".into(),
            path: path.clone(),
            visible: true,
            opacity: 1.0,
            extent,
            sensor: None,
            notes: vec![],
            data: LayerData::Vector(Box::new(VectorLayer {
                info: crate::gdal::vector::info(&path).unwrap(),
                layer_name: "points".into(),
                data,
                style: VectorStyle::for_kind("Point", 0),
                geometry_crs: None,
                selected_feature: None,
            })),
        });
        let scripts = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts"));
        let mut consoles = Consoles::default();
        for language in [Language::Python, Language::R] {
            if language == Language::R && t.rscript.is_none() {
                continue;
            }
            consoles.start(language, scripts).unwrap();
            consoles.sync_layers(&layers).unwrap();
            let check = match language {
                Language::Python => {
                    r#"assert selected_layer == layer_paths['Survey "A"']
dataset = geoverse_load('Survey "A"')
assert dataset.GetLayer(0).GetFeatureCount() == 1
print('@@GEOVERSEGIS:MESSAGE context-ok', flush=True)"#
                }
                Language::R => {
                    r#"stopifnot(identical(selected_layer, layer_paths[['Survey "A"']])); cat('@@GEOVERSEGIS:MESSAGE context-ok\n')"#
                }
                _ => unreachable!(),
            };
            consoles.get_mut(language).unwrap().send(check).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if consoles
                    .poll()
                    .iter()
                    .any(|(l, h)| *l == language && *h == Handoff::Message("context-ok".into()))
                {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{}",
                    consoles.get(language).unwrap().transcript()
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        layers.clear();
        consoles.sync_layers(&layers).unwrap();
        consoles.get_mut(Language::Python).unwrap().send("assert not layer_paths\nassert selected_layer is None\nprint('@@GEOVERSEGIS:MESSAGE cleared', flush=True)").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if consoles
                .poll()
                .iter()
                .any(|(_, h)| *h == Handoff::Message("cleared".into()))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                consoles.get(Language::Python).unwrap().transcript()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(consoles);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn headers(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_plain_lon_lat() {
        assert_eq!(
            guess_coordinate_columns(&headers(&["id", "lon", "lat", "value"])),
            Some(("lon".into(), "lat".into()))
        );
    }

    #[test]
    fn is_case_and_punctuation_insensitive() {
        for list in [
            vec!["ID", "Longitude", "Latitude"],
            vec!["id", "LON_DD", "LAT_DD"],
            vec!["id", "Coord.X", "Coord.Y"],
            vec!["id", "x_coord", "y_coord"],
        ] {
            assert!(
                guess_coordinate_columns(&headers(&list)).is_some(),
                "{list:?} should match"
            );
        }
    }

    #[test]
    fn finds_indonesian_column_names() {
        assert_eq!(
            guess_coordinate_columns(&headers(&["nama", "Garis Bujur", "Garis Lintang"])),
            Some(("Garis Bujur".into(), "Garis Lintang".into()))
        );
        assert_eq!(
            guess_coordinate_columns(&headers(&["kode", "bujur", "lintang"])),
            Some(("bujur".into(), "lintang".into()))
        );
    }

    #[test]
    fn finds_projected_column_names() {
        assert_eq!(
            guess_coordinate_columns(&headers(&["pt", "Easting", "Northing"])),
            Some(("Easting".into(), "Northing".into()))
        );
    }

    #[test]
    fn exact_matches_beat_substring_matches() {
        // "proxy" contains no whole candidate; "x" is exact and must win.
        let h = headers(&["proxy_value", "x", "y"]);
        assert_eq!(guess_coordinate_columns(&h), Some(("x".into(), "y".into())));
    }

    #[test]
    fn short_candidates_are_not_matched_as_substrings() {
        // Were "x" matched loosely, "max_depth" would be read as a
        // coordinate column and every point would land in the ocean.
        let h = headers(&["max_depth", "index", "site"]);
        assert_eq!(guess_coordinate_columns(&h), None);
    }

    #[test]
    fn returns_none_when_there_is_no_pair() {
        assert_eq!(guess_coordinate_columns(&headers(&["id", "name"])), None);
        assert_eq!(guess_coordinate_columns(&headers(&["lon"])), None);
        assert_eq!(guess_coordinate_columns(&[]), None);
    }

    #[test]
    fn never_returns_the_same_column_twice() {
        // A single column called "coord_x" must not be reported as both.
        let h = headers(&["coord_x"]);
        assert_eq!(guess_coordinate_columns(&h), None);
    }

    fn write_temp(name: &str, content: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gv-csv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    #[test]
    fn detects_comma_delimiter() {
        let p = write_temp("a.csv", "id,lon,lat\n1,106.8,-6.2\n");
        let (h, d) = read_csv_header(&p).unwrap();
        assert_eq!(d, ',');
        assert_eq!(h, vec!["id", "lon", "lat"]);
    }

    #[test]
    fn detects_semicolon_delimiter() {
        // Decimal commas force semicolon separators; guessing comma here
        // would split every coordinate in half.
        let p = write_temp("b.csv", "id;bujur;lintang\n1;106,8;-6,2\n");
        let (h, d) = read_csv_header(&p).unwrap();
        assert_eq!(d, ';');
        assert_eq!(h, vec!["id", "bujur", "lintang"]);
        assert!(guess_coordinate_columns(&h).is_some());
    }

    #[test]
    fn detects_tab_delimiter_and_strips_quotes() {
        let p = write_temp("c.tsv", "\"id\"\t\"x\"\t\"y\"\n1\t1\t2\n");
        let (h, d) = read_csv_header(&p).unwrap();
        assert_eq!(d, '\t');
        assert_eq!(h, vec!["id", "x", "y"]);
    }

    #[test]
    fn strips_a_byte_order_mark() {
        // Excel writes one, and it would otherwise become part of the first
        // column name and defeat every coordinate match.
        let p = write_temp("d.csv", "\u{feff}lon,lat\n1,2\n");
        let (h, _) = read_csv_header(&p).unwrap();
        assert_eq!(h[0], "lon");
        assert!(guess_coordinate_columns(&h).is_some());
    }

    #[test]
    fn empty_and_missing_files_are_errors() {
        let p = write_temp("e.csv", "");
        assert!(read_csv_header(&p).is_err());
        assert!(read_csv_header(Path::new("/nope/missing.csv")).is_err());
    }

    #[test]
    fn single_column_file_still_parses() {
        let p = write_temp("f.csv", "onlycolumn\n1\n");
        let (h, d) = read_csv_header(&p).unwrap();
        assert_eq!(h, vec!["onlycolumn"]);
        assert_eq!(d, ',', "a file with no delimiter defaults to comma");
    }
}
