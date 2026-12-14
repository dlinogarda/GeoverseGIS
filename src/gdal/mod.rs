//! GDAL/OGR integration.
//!
//! GeoverseGIS drives GDAL through its command-line utilities rather than linking
//! `libgdal`. That is a deliberate trade: it costs a process spawn per
//! operation and gives up fine-grained progress, and in exchange the binary
//! builds anywhere a Rust toolchain exists, works against whatever GDAL the
//! distribution ships, and cannot be broken by an ABI mismatch between the
//! `gdal` crate and the installed library. For an interactive desktop tool
//! whose operations are measured in seconds, that is the right side of the
//! trade.
//!
//! Every invocation goes through [`run`], which captures stdout and stderr
//! separately and never passes arguments through a shell — so paths with
//! spaces, quotes or `$` in them are safe.

pub mod raster;
pub mod vector;

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// What went wrong when invoking a GDAL utility.
#[derive(Clone, Debug)]
pub enum GdalError {
    /// The executable was not found on PATH.
    NotInstalled { program: String },
    /// The utility ran and failed.
    Failed {
        program: String,
        status: Option<i32>,
        stderr: String,
    },
    /// The utility succeeded but produced output GeoverseGIS could not read.
    BadOutput { program: String, detail: String },
    /// A path could not be represented for the command line.
    BadPath(String),
}

impl std::fmt::Display for GdalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GdalError::NotInstalled { program } => write!(
                f,
                "{program} was not found. Install GDAL — on Debian or Ubuntu: \
                 sudo apt install gdal-bin"
            ),
            GdalError::Failed {
                program,
                status,
                stderr,
            } => {
                let detail = first_useful_line(stderr);
                match status {
                    Some(c) => write!(f, "{program} failed (exit {c}): {detail}"),
                    None => write!(f, "{program} was terminated by a signal: {detail}"),
                }
            }
            GdalError::BadOutput { program, detail } => {
                write!(f, "Could not interpret {program} output: {detail}")
            }
            GdalError::BadPath(p) => write!(
                f,
                "The path {p:?} cannot be passed to GDAL; rename it to avoid \
                 characters your platform cannot encode"
            ),
        }
    }
}

impl std::error::Error for GdalError {}

/// GDAL writes a banner and a pile of warnings before the real message; show
/// the first line that looks like an error.
fn first_useful_line(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .find(|l| {
            let u = l.to_ascii_uppercase();
            u.contains("ERROR")
                || u.contains("FAILURE")
                || u.contains("UNABLE")
                || u.contains("NOT")
        })
        .or_else(|| stderr.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("no further detail")
        .chars()
        .take(400)
        .collect()
}

pub type Result<T> = std::result::Result<T, GdalError>;

/// Run a GDAL utility and capture stdout.
///
/// Arguments are passed as a vector rather than interpolated into a string,
/// so no shell sees them.
pub fn run<S: AsRef<OsStr>>(program: &str, args: &[S]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .env("GDAL_PAM_ENABLED", "NO") // do not litter .aux.xml beside inputs
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                GdalError::NotInstalled {
                    program: program.to_string(),
                }
            } else {
                GdalError::Failed {
                    program: program.to_string(),
                    status: None,
                    stderr: e.to_string(),
                }
            }
        })?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(GdalError::Failed {
            program: program.to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Convert a path to a `&str`, rejecting non-UTF-8.
pub fn path_arg(p: &Path) -> Result<&str> {
    p.to_str()
        .ok_or_else(|| GdalError::BadPath(p.to_string_lossy().into_owned()))
}

/// What GeoverseGIS found when it looked for its external dependencies.
#[derive(Clone, Debug, Default)]
pub struct Toolchain {
    pub gdal_version: Option<String>,
    pub ogr_available: bool,
    pub python: Option<String>,
    pub python_gdal: bool,
    pub geos: bool,
    /// Rscript, when R is installed.
    pub rscript: Option<String>,
    /// Whether that R has the sf package.
    pub r_sf: bool,
    /// An installed sf can fail to load when R and compiled packages differ.
    pub r_sf_installed: bool,
    /// evcxr, for the Rust console.
    pub evcxr: bool,
    pub missing: Vec<String>,
}

impl Toolchain {
    /// Installation commands for only the components absent from this setup.
    pub fn install_commands(&self) -> Vec<String> {
        let mut packages = Vec::new();
        if self.gdal_version.is_none() || !self.ogr_available {
            packages.push("gdal-bin");
        }
        if !self.python_gdal {
            packages.extend(["python3-gdal", "python3-numpy"]);
        }
        if self.rscript.is_none() {
            packages.push("r-base");
        }
        if !self.r_sf && !self.r_sf_installed {
            packages.push("r-cran-sf");
        }
        let mut commands = Vec::new();
        if !packages.is_empty() {
            commands.push(format!("sudo apt install {}", packages.join(" ")));
        }
        if !self.evcxr {
            commands.push("cargo install evcxr_repl".into());
        }
        commands
    }

    /// Can the viewer work at all?
    pub fn can_view_rasters(&self) -> bool {
        self.gdal_version.is_some()
    }

    pub fn can_view_vectors(&self) -> bool {
        self.ogr_available
    }

    /// Buffering and other geometry operations need GEOS through the Python
    /// bindings.
    pub fn can_run_geometry_ops(&self) -> bool {
        self.python_gdal && self.geos
    }

    pub fn can_run_indices(&self) -> bool {
        self.python_gdal
    }

    /// R with sf, which the CSV-to-layer tool needs.
    pub fn can_run_r_spatial(&self) -> bool {
        self.rscript.is_some() && self.r_sf
    }

    fn record_r_probe(&mut self, output: &str) {
        self.r_sf_installed = output.lines().any(|line| line == "sf-installed");
        self.r_sf = output.lines().any(|line| line == "sf-ok");
        if !self.r_sf {
            if self.r_sf_installed {
                let detail = output
                    .split_once("sf-error:")
                    .map(|(_, e)| e.trim())
                    .unwrap_or("unknown package-loading error");
                self.missing.push(format!(
                    "R package sf is installed but cannot load: {detail}\n    Rebuild the incompatible R dependencies for your current R version."
                ));
            } else {
                self.missing
                    .push("the R package sf, for CSV-to-layer: install.packages(\"sf\")".into());
            }
        }
    }

    pub fn has_r(&self) -> bool {
        self.rscript.is_some()
    }

    /// A short report for the status bar and the About window.
    pub fn report(&self) -> String {
        let mut parts = Vec::new();
        match &self.gdal_version {
            Some(v) => parts.push(format!("GDAL {v}")),
            None => parts.push("GDAL missing".into()),
        }
        if self.python_gdal {
            parts.push("python-gdal".into());
        }
        if self.geos {
            parts.push("GEOS".into());
        }
        if self.r_sf {
            parts.push("R+sf".into());
        } else if self.rscript.is_some() {
            parts.push("R".into());
        }
        if self.evcxr {
            parts.push("evcxr".into());
        }
        parts.join(" · ")
    }
}

/// Probe for GDAL, OGR, and the Python bindings once per process.
///
/// Doing this at startup turns "gdal_translate: No such file or directory"
/// — which the previous version surfaced only after the user had already
/// picked a file — into a message the user sees before they try.
pub fn toolchain() -> &'static Toolchain {
    static TOOLCHAIN: OnceLock<Toolchain> = OnceLock::new();
    TOOLCHAIN.get_or_init(probe)
}

fn probe() -> Toolchain {
    let mut t = Toolchain::default();

    match run("gdalinfo", &["--version"]) {
        Ok(v) => t.gdal_version = Some(v.trim().to_string()),
        Err(_) => t
            .missing
            .push("gdal-bin (gdalinfo, gdal_translate, gdalwarp)".into()),
    }
    t.ogr_available = run("ogrinfo", &["--version"]).is_ok();
    if !t.ogr_available {
        t.missing
            .push("gdal-bin (ogrinfo, ogr2ogr) for vector data".into());
    }

    // Conda and virtual environments can shadow a system Python that has
    // the distribution's GDAL bindings. Prefer an interpreter that can run
    // our raster helpers, keeping the first available Python as a fallback.
    let candidates = ["python3", "python", "/usr/bin/python3"];
    for candidate in candidates {
        if run(candidate, &["--version"]).is_err() {
            continue;
        }
        if t.python.is_none() {
            t.python = Some(candidate.to_string());
        }
        let probe_src = "import sys\n\
             try:\n\
             \x20   import numpy\n\
             \x20   from osgeo import gdal, ogr, gdal_array\n\
             \x20   gdal.UseExceptions()\n\
             \x20   print('gdal-ok')\n\
             except Exception:\n\
             \x20   sys.exit(0)\n\
             try:\n\
             \x20   g = ogr.CreateGeometryFromWkt('POINT(0 0)')\n\
             \x20   if g.Buffer(1.0) is not None: print('geos-ok')\n\
             except Exception:\n\
             \x20   pass\n";
        if let Ok(out) = run(candidate, &["-c", probe_src]) {
            let gdal = out.contains("gdal-ok");
            let geos = out.contains("geos-ok");
            if gdal && (!t.python_gdal || geos) {
                t.python = Some(candidate.to_string());
                t.python_gdal = true;
                t.geos = geos;
            }
            if t.python_gdal && t.geos {
                break;
            }
        }
    }
    if t.python.is_none() {
        t.missing.push("python3".into());
    }
    if !t.python_gdal {
        t.missing
            .push("python3-gdal and python3-numpy for raster indices".into());
    } else if !t.geos {
        t.missing
            .push("a GEOS-enabled GDAL build for buffer and other geometry tools".into());
    }

    // R is optional: it powers the R console and the CSV-to-layer tool, and
    // its absence disables those two things rather than anything central.
    if run("Rscript", &["--version"]).is_ok() {
        t.rscript = Some("Rscript".to_string());
        // Preserve load errors: quiet requireNamespace hides ABI failures
        // and previously led users to reinstall packages already present.
        let probe = "if (nzchar(system.file(package='sf'))) cat('sf-installed\\n'); \
            tryCatch({loadNamespace('sf'); cat('sf-ok\\n')}, \
            error=function(e) cat('sf-error:', conditionMessage(e), '\\n'))";
        match run("Rscript", &["-e", probe]) {
            Ok(out) => t.record_r_probe(&out),
            Err(e) => t.missing.push(format!("Could not check R package sf: {e}")),
        }
    } else {
        t.missing
            .push("r-base, for the R console and CSV-to-layer (optional)".into());
    }

    t.evcxr = run("evcxr", &["--version"]).is_ok();
    if !t.evcxr {
        t.missing
            .push("evcxr, for the Rust console (optional): cargo install evcxr_repl".into());
    }

    t
}

/// Directory for GeoverseGIS's own temporary files, created on demand.
pub fn temp_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("geoversegis-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// A temporary file that deletes itself, along with the sidecars GDAL leaves
/// next to it.
pub struct TempFile {
    pub path: std::path::PathBuf,
}

impl TempFile {
    pub fn new(extension: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Self {
            path: temp_dir().join(format!("tmp-{nanos:x}-{n}.{extension}")),
        }
    }

    pub fn as_str(&self) -> Result<&str> {
        path_arg(&self.path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        // GDAL emits these beside PNG and GeoTIFF outputs.
        for extra in ["aux.xml", "wld", "pgw", "msk"] {
            let mut p = self.path.clone().into_os_string();
            p.push(format!(".{extra}"));
            let _ = std::fs::remove_file(std::path::PathBuf::from(p));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sf_load_failures_are_distinguished_from_missing_packages() {
        let mut t = Toolchain::default();
        t.record_r_probe("sf-installed\nsf-error: Rcpp.so: undefined symbol: VECTOR_PTR\n");
        assert!(t.r_sf_installed);
        assert!(!t.r_sf);
        assert!(t.missing[0].contains("VECTOR_PTR"));
        assert!(!t.install_commands().iter().any(|c| c.contains("r-cran-sf")));
        let mut missing = Toolchain::default();
        missing.record_r_probe("sf-error: there is no package called sf\n");
        assert!(!missing.r_sf_installed);
        assert!(missing
            .install_commands()
            .iter()
            .any(|c| c.contains("r-cran-sf")));
        let mut working = Toolchain::default();
        working.record_r_probe("sf-installed\nsf-ok\n");
        assert!(working.r_sf && working.r_sf_installed);
        assert!(working.missing.is_empty());
    }

    #[test]
    fn missing_programs_are_reported_as_not_installed() {
        let err = run("geoversegis-definitely-not-a-real-program", &["--version"]).unwrap_err();
        assert!(matches!(err, GdalError::NotInstalled { .. }));
        assert!(err.to_string().contains("gdal-bin"));
    }

    #[test]
    fn error_message_picks_the_useful_stderr_line() {
        let stderr = "Warning 1: something cosmetic\n\
                      \n\
                      ERROR 4: scene.tif: No such file or directory\n";
        let e = GdalError::Failed {
            program: "gdalinfo".into(),
            status: Some(1),
            stderr: stderr.into(),
        };
        let msg = e.to_string();
        assert!(msg.contains("No such file"), "{msg}");
        assert!(!msg.contains("cosmetic"), "{msg}");
    }

    #[test]
    fn error_message_falls_back_when_nothing_matches() {
        let e = GdalError::Failed {
            program: "ogr2ogr".into(),
            status: Some(2),
            stderr: "something odd happened\n".into(),
        };
        assert!(e.to_string().contains("something odd"));
    }

    #[test]
    fn temp_files_are_unique_and_removed() {
        let (a, b) = (TempFile::new("png"), TempFile::new("png"));
        assert_ne!(a.path, b.path);
        let path = a.path.clone();
        std::fs::write(&path, b"x").expect("write temp");
        assert!(path.exists());
        drop(a);
        assert!(!path.exists(), "TempFile must clean up after itself");
    }

    #[test]
    fn temp_files_remove_gdal_sidecars() {
        let t = TempFile::new("png");
        let sidecar = std::path::PathBuf::from(format!("{}.aux.xml", t.path.display()));
        std::fs::write(&t.path, b"x").expect("write");
        std::fs::write(&sidecar, b"<PAMDataset/>").expect("write sidecar");
        drop(t);
        assert!(
            !sidecar.exists(),
            "the .aux.xml GDAL leaves behind must go too"
        );
    }
}
