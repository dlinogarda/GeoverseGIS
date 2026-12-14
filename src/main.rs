//! GeoverseGIS — a native desktop GIS for raster and vector data.
//!
//! Built on GDAL/OGR, with on-the-fly reprojection, a georeferenced canvas,
//! shapefile support, geometry processing, and Landsat/Sentinel-2 metadata
//! readers.

use geoversegis::{app, crs, gdal};

use std::path::PathBuf;

const HELP: &str = "\
GeoverseGIS — a desktop GIS for raster and vector data

USAGE:
    geoversegis [OPTIONS] [FILE]...

ARGS:
    <FILE>...    Rasters or vector datasets to open on startup

OPTIONS:
    --crs <CRS>      Project CRS to start in (default EPSG:4326)
    --check          Report which external components were found, then exit
    -h, --help       Print this help
    -V, --version    Print the version

ENVIRONMENT:
    GEOVERSEGIS_SCRIPT_DIR  Directory holding raster_index.py and vector_ops.py
";

struct Cli {
    files: Vec<PathBuf>,
    crs: Option<String>,
}

fn parse_cli() -> Result<Cli, i32> {
    let mut files = Vec::new();
    let mut crs = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Err(0);
            }
            "-V" | "--version" => {
                println!("geoversegis {}", env!("CARGO_PKG_VERSION"));
                return Err(0);
            }
            "--check" => {
                let t = gdal::toolchain();
                println!("geoversegis {}", env!("CARGO_PKG_VERSION"));
                println!(
                    "  GDAL:            {}",
                    t.gdal_version.clone().unwrap_or_else(|| "not found".into())
                );
                println!(
                    "  OGR:             {}",
                    if t.ogr_available {
                        "available"
                    } else {
                        "not found"
                    }
                );
                println!(
                    "  Python bindings: {}",
                    if t.python_gdal {
                        "available"
                    } else {
                        "not found"
                    }
                );
                println!(
                    "  GEOS:            {}",
                    if t.geos { "available" } else { "not found" }
                );
                if t.missing.is_empty() {
                    println!("\nAll components present.");
                    return Err(0);
                }
                println!("\nMissing:");
                for m in &t.missing {
                    println!("  - {m}");
                }
                println!("\nOn Debian or Ubuntu:");
                for command in t.install_commands() {
                    println!("  {command}");
                }
                return Err(1);
            }
            "--crs" => match args.next() {
                Some(v) => crs = Some(v),
                None => {
                    eprintln!("geoversegis: --crs needs a value, for example --crs EPSG:3857");
                    return Err(2);
                }
            },
            other if other.starts_with('-') && other.len() > 1 => {
                eprintln!("geoversegis: unknown option {other}\n\n{HELP}");
                return Err(2);
            }
            other => files.push(PathBuf::from(other)),
        }
    }
    Ok(Cli { files, crs })
}

fn main() -> eframe::Result<()> {
    let cli = match parse_cli() {
        Ok(c) => c,
        Err(code) => std::process::exit(code),
    };

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("GeoverseGIS"),
        ..Default::default()
    };

    eframe::run_native(
        "GeoverseGIS",
        options,
        Box::new(move |_cc| {
            let mut app = app::App::default();
            if let Some(code) = &cli.crs {
                match crs::parse(code) {
                    Ok(c) => {
                        app.crs_input = c.code.clone();
                        app.project_crs = c;
                    }
                    Err(e) => app.log.error(format!("--crs: {e}")),
                }
            }
            if !cli.files.is_empty() {
                app.open_paths(cli.files.clone());
            }
            Ok(Box::new(app))
        }),
    )
}
