//! GeoverseGIS application components and geospatial processing API.
//! The desktop entry point is in `main.rs`; the shared library keeps the
//! raster, vector, projection and project components reusable and testable.

pub mod ai;
pub mod app;
pub mod console;
pub mod crs;
pub mod export;
pub mod gdal;
pub mod geo;
pub mod job;
pub mod layer;
pub mod log;
pub mod project;
pub mod search;
pub mod sensors;
pub mod temporary;
pub mod terminal;
pub mod tools;
pub mod transform;
pub mod ui;
