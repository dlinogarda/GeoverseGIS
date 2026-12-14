//! Map/screen transform and the handful of map projections GeoverseGIS evaluates
//! itself.
//!
//! GDAL remains the authority for reprojecting *data*. The formulae here
//! exist for the things that must be recomputed every frame or every mouse
//! move, where shelling out to `gdaltransform` would be absurd:
//!
//!   * converting the cursor position to latitude/longitude for the status bar
//!   * sizing the scale bar
//!   * choosing a UTM zone for metric buffering of geographic data
//!
//! The module is deliberately free of `egui` and GDAL so it can be tested in
//! isolation; screen rectangles are plain numbers and are adapted at the UI
//! boundary.

use crate::geo::Extent;
pub use crate::geo::MapPos;

/// WGS 84 semi-major axis (metres).
pub const WGS84_A: f64 = 6_378_137.0;
/// WGS 84 inverse flattening.
pub const WGS84_INV_F: f64 = 298.257_223_563;
/// Scale factor at the central meridian for every UTM zone.
pub const UTM_K0: f64 = 0.9996;
/// UTM false easting (metres).
pub const UTM_FALSE_EASTING: f64 = 500_000.0;
/// UTM false northing for southern-hemisphere zones (metres).
pub const UTM_FALSE_NORTHING_SOUTH: f64 = 10_000_000.0;

/// A rectangle in screen pixels, y increasing downward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }
}

/// The current view onto the map: where the centre of the canvas sits in map
/// coordinates, and how many map units one pixel covers.
///
/// `units_per_px` rather than a unitless "zoom" is what makes layers line up:
/// every layer is drawn through the same transform, so two rasters with
/// different pixel sizes land in the right place relative to each other
/// instead of both being stretched to fill the canvas.
#[derive(Clone, Copy, Debug)]
pub struct MapView {
    pub center: MapPos,
    pub units_per_px: f64,
    pub viewport: ScreenRect,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            center: MapPos::new(0.0, 0.0),
            units_per_px: 1.0,
            viewport: ScreenRect::new(0.0, 0.0, 800.0, 600.0),
        }
    }
}

impl MapView {
    /// Lower bound on `units_per_px`. Below roughly a micrometre per pixel,
    /// f64 coordinates near the edge of a projected CRS start losing
    /// significant digits.
    const MIN_UPP: f64 = 1e-6;
    /// Upper bound: about four times the circumference of the Earth across a
    /// 1000-pixel canvas.
    const MAX_UPP: f64 = 1e6;

    pub fn map_to_screen(&self, p: MapPos) -> (f64, f64) {
        let (cx, cy) = self.viewport.center();
        (
            cx + (p.x - self.center.x) / self.units_per_px,
            // Negated: map y grows north, screen y grows down.
            cy - (p.y - self.center.y) / self.units_per_px,
        )
    }

    pub fn screen_to_map(&self, sx: f64, sy: f64) -> MapPos {
        let (cx, cy) = self.viewport.center();
        MapPos::new(
            self.center.x + (sx - cx) * self.units_per_px,
            self.center.y - (sy - cy) * self.units_per_px,
        )
    }

    /// The map extent currently visible.
    pub fn visible_extent(&self) -> Extent {
        let a = self.screen_to_map(self.viewport.x, self.viewport.y);
        let b = self.screen_to_map(
            self.viewport.x + self.viewport.width,
            self.viewport.y + self.viewport.height,
        );
        Extent::from_corners(a, b)
    }

    /// Zoom by `factor` (>1 zooms in) while pinning the map point beneath
    /// `(anchor_x, anchor_y)` in place.
    ///
    /// Zooming about the viewport centre instead — as the previous version
    /// did — drags whatever the user is pointing at off the screen, which is
    /// why wheel-zoom felt unusable on large rasters.
    pub fn zoom_at(&mut self, anchor_x: f64, anchor_y: f64, factor: f64) {
        if !(factor > 0.0) || !factor.is_finite() {
            return;
        }
        let anchored = self.screen_to_map(anchor_x, anchor_y);
        let new_upp = (self.units_per_px / factor).clamp(Self::MIN_UPP, Self::MAX_UPP);
        if new_upp == self.units_per_px {
            return;
        }
        self.units_per_px = new_upp;
        let (cx, cy) = self.viewport.center();
        // Solve screen_to_map(anchor) == anchored for the new centre.
        self.center = MapPos::new(
            anchored.x - (anchor_x - cx) * self.units_per_px,
            anchored.y + (anchor_y - cy) * self.units_per_px,
        );
    }

    /// Pan by a screen-space delta (as produced by a drag).
    pub fn pan_by_pixels(&mut self, dx: f64, dy: f64) {
        self.center = MapPos::new(
            self.center.x - dx * self.units_per_px,
            self.center.y + dy * self.units_per_px,
        );
    }

    /// Fit `extent` to the viewport, leaving a small margin.
    ///
    /// Returns false and changes nothing when the extent is unusable, so the
    /// caller can report "layer has no valid extent" rather than silently
    /// jumping to NaN.
    pub fn fit_extent(&mut self, extent: &Extent) -> bool {
        if !extent.is_valid() || self.viewport.width <= 0.0 || self.viewport.height <= 0.0 {
            return false;
        }
        let padded = extent.padded(0.03);
        let upp_x = padded.width() / self.viewport.width;
        let upp_y = padded.height() / self.viewport.height;
        let upp = upp_x.max(upp_y);
        if !upp.is_finite() || upp <= 0.0 {
            return false;
        }
        self.units_per_px = upp.clamp(Self::MIN_UPP, Self::MAX_UPP);
        self.center = padded.center();
        true
    }

    /// Map units per pixel expressed as a cartographic scale denominator,
    /// given the CRS unit size in metres and a display resolution.
    pub fn scale_denominator(&self, meters_per_unit: f64, dpi: f64) -> f64 {
        let meters_per_px = self.units_per_px * meters_per_unit;
        let inches_per_px = 1.0 / dpi.max(1.0);
        meters_per_px / (inches_per_px * 0.0254)
    }
}

/// A scale bar: a "nice" round distance and the pixel length that represents
/// it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScaleBar {
    /// Length in map units (metres, or degrees for a geographic CRS).
    pub distance: f64,
    /// Length on screen, in pixels.
    pub pixels: f64,
}

/// Pick a round distance whose on-screen length is at most `max_pixels`.
///
/// Rounds down through the 1-2-5 sequence, which is what every cartographic
/// package uses: a bar reading "2 km" is legible where "1.87 km" is not.
pub fn scale_bar(units_per_px: f64, max_pixels: f64) -> ScaleBar {
    if !(units_per_px > 0.0) || !(max_pixels > 0.0) || !units_per_px.is_finite() {
        return ScaleBar {
            distance: 0.0,
            pixels: 0.0,
        };
    }
    let raw = units_per_px * max_pixels;
    let magnitude = 10f64.powf(raw.log10().floor());
    let normalised = raw / magnitude;
    let mantissa = if normalised >= 5.0 {
        5.0
    } else if normalised >= 2.0 {
        2.0
    } else {
        1.0
    };
    let distance = mantissa * magnitude;
    ScaleBar {
        distance,
        pixels: distance / units_per_px,
    }
}

/// Format a distance in metres with a sensible unit.
pub fn format_distance(meters: f64) -> String {
    if !meters.is_finite() || meters <= 0.0 {
        return "—".to_string();
    }
    if meters >= 1000.0 {
        let km = meters / 1000.0;
        if km.fract().abs() < 1e-9 {
            format!("{km:.0} km")
        } else {
            format!("{km:.1} km")
        }
    } else if meters >= 1.0 {
        format!("{meters:.0} m")
    } else {
        format!("{:.0} cm", meters * 100.0)
    }
}

// ───────────────────────────── Web Mercator ─────────────────────────────

/// Longitude/latitude (degrees) to EPSG:3857 metres.
///
/// Latitude is clamped to the Web Mercator limit; beyond it the projection
/// diverges and a pole would map to infinity.
pub fn web_mercator_forward(lon_deg: f64, lat_deg: f64) -> MapPos {
    const LIMIT: f64 = 85.051_128_779_806_59;
    let lat = lat_deg.clamp(-LIMIT, LIMIT).to_radians();
    MapPos::new(
        WGS84_A * lon_deg.to_radians(),
        WGS84_A * ((std::f64::consts::FRAC_PI_4) + lat * 0.5).tan().ln(),
    )
}

/// EPSG:3857 metres to longitude/latitude (degrees).
pub fn web_mercator_inverse(x: f64, y: f64) -> (f64, f64) {
    let lon = (x / WGS84_A).to_degrees();
    let lat = (2.0 * (y / WGS84_A).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    (lon, lat)
}

// ─────────────────────────────── UTM / TM ───────────────────────────────

/// The UTM zone covering a longitude, including the two irregular zones.
///
/// Zone 32 is widened over southern Norway and zones 31/33/35/37 are
/// reshaped over Svalbard; both exceptions are in the official UTM
/// definition, and getting them wrong puts Norwegian data in the wrong CRS.
pub fn utm_zone(lon_deg: f64, lat_deg: f64) -> u8 {
    let lon = normalize_longitude(lon_deg);
    let mut zone = (((lon + 180.0) / 6.0).floor() as i32 + 1).clamp(1, 60) as u8;

    // South-west Norway.
    if (56.0..64.0).contains(&lat_deg) && (3.0..12.0).contains(&lon) {
        zone = 32;
    }
    // Svalbard.
    if (72.0..84.0).contains(&lat_deg) {
        zone = if lon < 9.0 {
            31
        } else if lon < 21.0 {
            33
        } else if lon < 33.0 {
            35
        } else if lon < 42.0 {
            37
        } else {
            zone
        };
    }
    zone
}

/// EPSG code of the WGS 84 / UTM zone covering a position.
pub fn utm_epsg(lon_deg: f64, lat_deg: f64) -> u32 {
    let zone = utm_zone(lon_deg, lat_deg) as u32;
    if lat_deg >= 0.0 {
        32600 + zone
    } else {
        32700 + zone
    }
}

/// Wrap a longitude into [-180, 180).
pub fn normalize_longitude(lon_deg: f64) -> f64 {
    let mut lon = (lon_deg + 180.0) % 360.0;
    if lon < 0.0 {
        lon += 360.0;
    }
    lon - 180.0
}

/// Transverse Mercator parameters.
#[derive(Clone, Copy, Debug)]
pub struct TmParams {
    pub central_meridian_deg: f64,
    pub scale_factor: f64,
    pub false_easting: f64,
    pub false_northing: f64,
}

impl TmParams {
    /// Parameters for a WGS 84 / UTM zone.
    pub fn utm(zone: u8, north: bool) -> Self {
        Self {
            central_meridian_deg: (zone as f64 - 1.0) * 6.0 - 180.0 + 3.0,
            scale_factor: UTM_K0,
            false_easting: UTM_FALSE_EASTING,
            false_northing: if north { 0.0 } else { UTM_FALSE_NORTHING_SOUTH },
        }
    }
}

fn ecc_sq() -> f64 {
    let f = 1.0 / WGS84_INV_F;
    2.0 * f - f * f
}

/// Meridional arc from the equator to `lat` on the WGS 84 ellipsoid.
fn meridian_arc(lat: f64) -> f64 {
    let e2 = ecc_sq();
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    WGS84_A
        * ((1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0) * lat
            - (3.0 * e2 / 8.0 + 3.0 * e4 / 32.0 + 45.0 * e6 / 1024.0) * (2.0 * lat).sin()
            + (15.0 * e4 / 256.0 + 45.0 * e6 / 1024.0) * (4.0 * lat).sin()
            - (35.0 * e6 / 3072.0) * (6.0 * lat).sin())
}

/// Geographic to Transverse Mercator (Redfearn series).
///
/// Accurate to millimetres within about 3 degrees of the central meridian --
/// the nominal half-width of a UTM zone -- degrading to a few centimetres by
/// 5 to 6 degrees out, which is where the widened Norway zone 32 and the
/// Svalbard zones reach. That is immaterial for a coordinate readout, a scale
/// bar, or picking a zone. Reprojecting actual pixels and vertices goes
/// through GDAL, which uses PROJ's full series.
pub fn tm_forward(lon_deg: f64, lat_deg: f64, p: TmParams) -> MapPos {
    let e2 = ecc_sq();
    let ep2 = e2 / (1.0 - e2);
    let lat = lat_deg.to_radians();
    let d_lon = (lon_deg - p.central_meridian_deg).to_radians();

    let (sin_lat, cos_lat) = lat.sin_cos();
    let n = WGS84_A / (1.0 - e2 * sin_lat * sin_lat).sqrt();
    let t = lat.tan() * lat.tan();
    let c = ep2 * cos_lat * cos_lat;
    let a = d_lon * cos_lat;
    let m = meridian_arc(lat);

    let a2 = a * a;
    let a3 = a2 * a;
    let a4 = a3 * a;
    let a5 = a4 * a;
    let a6 = a5 * a;

    let easting = p.scale_factor
        * n
        * (a + (1.0 - t + c) * a3 / 6.0
            + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * ep2) * a5 / 120.0)
        + p.false_easting;

    let northing = p.scale_factor
        * (m + n
            * lat.tan()
            * (a2 / 2.0
                + (5.0 - t + 9.0 * c + 4.0 * c * c) * a4 / 24.0
                + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * ep2) * a6 / 720.0))
        + p.false_northing;

    MapPos::new(easting, northing)
}

/// Transverse Mercator to geographic, returned as (longitude, latitude) in
/// degrees.
pub fn tm_inverse(easting: f64, northing: f64, p: TmParams) -> (f64, f64) {
    let e2 = ecc_sq();
    let ep2 = e2 / (1.0 - e2);
    let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());

    let x = easting - p.false_easting;
    let y = northing - p.false_northing;
    let m = y / p.scale_factor;
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    let mu = m / (WGS84_A * (1.0 - e2 / 4.0 - 3.0 * e4 / 64.0 - 5.0 * e6 / 256.0));

    let e1_2 = e1 * e1;
    let e1_3 = e1_2 * e1;
    let e1_4 = e1_3 * e1;
    let lat1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1_3 / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1_2 / 16.0 - 55.0 * e1_4 / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1_3 / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1_4 / 512.0) * (8.0 * mu).sin();

    let (sin1, cos1) = lat1.sin_cos();
    if cos1.abs() < 1e-12 {
        // At the pole longitude is undefined; report the central meridian.
        return (p.central_meridian_deg, lat1.to_degrees());
    }
    let c1 = ep2 * cos1 * cos1;
    let t1 = lat1.tan() * lat1.tan();
    let n1 = WGS84_A / (1.0 - e2 * sin1 * sin1).sqrt();
    let r1 = WGS84_A * (1.0 - e2) / (1.0 - e2 * sin1 * sin1).powf(1.5);
    let d = x / (n1 * p.scale_factor);

    let d2 = d * d;
    let d3 = d2 * d;
    let d4 = d3 * d;
    let d5 = d4 * d;
    let d6 = d5 * d;

    let lat = lat1
        - (n1 * lat1.tan() / r1)
            * (d2 / 2.0 - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d4 / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1)
                    * d6
                    / 720.0);

    let lon = p.central_meridian_deg.to_radians()
        + (d - (1.0 + 2.0 * t1 + c1) * d3 / 6.0
            + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1) * d5
                / 120.0)
            / cos1;

    (lon.to_degrees(), lat.to_degrees())
}

/// Great-circle distance on a sphere of WGS 84 mean radius, in metres.
///
/// Used for the geographic-CRS scale bar, where "one degree" is not a
/// distance.
pub fn haversine_meters(lon1: f64, lat1: f64, lon2: f64, lat2: f64) -> f64 {
    const R: f64 = 6_371_008.8;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp * 0.5).sin().powi(2) + p1.cos() * p2.cos() * (dl * 0.5).sin().powi(2);
    2.0 * R * a.sqrt().atan2((1.0 - a).max(0.0).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> MapView {
        MapView {
            center: MapPos::new(1000.0, 2000.0),
            units_per_px: 2.0,
            viewport: ScreenRect::new(0.0, 0.0, 800.0, 600.0),
        }
    }

    #[test]
    fn map_screen_round_trip() {
        let v = view();
        for p in [
            MapPos::new(1000.0, 2000.0),
            MapPos::new(-500.0, 123.456),
            MapPos::new(1e6, -1e6),
        ] {
            let (sx, sy) = v.map_to_screen(p);
            let back = v.screen_to_map(sx, sy);
            assert!((back.x - p.x).abs() < 1e-6, "{back:?} vs {p:?}");
            assert!((back.y - p.y).abs() < 1e-6, "{back:?} vs {p:?}");
        }
    }

    #[test]
    fn north_is_up() {
        let v = view();
        let (_, y_low) = v.map_to_screen(MapPos::new(1000.0, 1000.0));
        let (_, y_high) = v.map_to_screen(MapPos::new(1000.0, 3000.0));
        assert!(
            y_high < y_low,
            "a more northerly point must draw higher on screen"
        );
    }

    #[test]
    fn zoom_pins_the_point_under_the_cursor() {
        let mut v = view();
        let (ax, ay) = (640.0, 150.0);
        let before = v.screen_to_map(ax, ay);
        v.zoom_at(ax, ay, 1.25);
        let after = v.screen_to_map(ax, ay);
        assert!(
            (before.x - after.x).abs() < 1e-6 && (before.y - after.y).abs() < 1e-6,
            "cursor anchor drifted: {before:?} -> {after:?}"
        );
        assert!(v.units_per_px < 2.0, "zooming in must shrink units_per_px");
    }

    #[test]
    fn zoom_is_clamped_and_reversible() {
        let mut v = view();
        for _ in 0..200 {
            v.zoom_at(400.0, 300.0, 2.0);
        }
        assert!(v.units_per_px >= MapView::MIN_UPP);
        assert!(v.units_per_px.is_finite());
        for _ in 0..400 {
            v.zoom_at(400.0, 300.0, 0.5);
        }
        assert!(v.units_per_px <= MapView::MAX_UPP);
        assert!(v.units_per_px.is_finite());
    }

    #[test]
    fn zoom_rejects_nonsense_factors() {
        let mut v = view();
        let before = v.units_per_px;
        v.zoom_at(1.0, 1.0, 0.0);
        v.zoom_at(1.0, 1.0, -3.0);
        v.zoom_at(1.0, 1.0, f64::NAN);
        assert_eq!(v.units_per_px, before);
    }

    #[test]
    fn pan_moves_map_opposite_to_drag() {
        let mut v = view();
        v.pan_by_pixels(10.0, 0.0);
        // Dragging the canvas right reveals ground to the west.
        assert!(v.center.x < 1000.0);
        v.pan_by_pixels(0.0, 10.0);
        assert!(v.center.y > 2000.0);
    }

    #[test]
    fn fit_extent_contains_the_extent() {
        let mut v = view();
        let e = Extent::new(500_000.0, 9_000_000.0, 520_000.0, 9_010_000.0);
        assert!(v.fit_extent(&e));
        let visible = v.visible_extent();
        assert!(visible.min_x <= e.min_x && visible.max_x >= e.max_x);
        assert!(visible.min_y <= e.min_y && visible.max_y >= e.max_y);
    }

    #[test]
    fn fit_extent_preserves_aspect_ratio() {
        // A wide extent in a 4:3 viewport must be width-constrained.
        let mut v = view();
        let wide = Extent::new(0.0, 0.0, 8000.0, 100.0);
        assert!(v.fit_extent(&wide));
        let vis = v.visible_extent();
        assert!(vis.height() > wide.height());
        assert!((vis.width() / vis.height() - 800.0 / 600.0).abs() < 1e-6);
    }

    #[test]
    fn fit_extent_refuses_invalid_input() {
        let mut v = view();
        let before = v.units_per_px;
        assert!(!v.fit_extent(&Extent::EMPTY));
        assert!(!v.fit_extent(&Extent::new(0.0, 0.0, f64::NAN, 1.0)));
        assert_eq!(v.units_per_px, before);
    }

    #[test]
    fn fit_extent_handles_a_single_point_layer() {
        let mut v = view();
        let pt = Extent::new(500_000.0, 4_000_000.0, 500_000.0, 4_000_000.0);
        assert!(v.fit_extent(&pt));
        assert!(v.units_per_px.is_finite() && v.units_per_px > 0.0);
        assert!(v.center.x.is_finite() && v.center.y.is_finite());
    }

    #[test]
    fn scale_bar_rounds_to_one_two_five() {
        for (upp, max_px, expected) in [
            (1.0, 100.0, 100.0),
            (1.0, 180.0, 100.0),
            (1.0, 230.0, 200.0),
            (1.0, 700.0, 500.0),
            (0.05, 100.0, 5.0),
            (1000.0, 100.0, 100_000.0),
        ] {
            let bar = scale_bar(upp, max_px);
            assert!(
                (bar.distance - expected).abs() < 1e-6,
                "upp={upp} max={max_px}: got {} want {expected}",
                bar.distance
            );
            assert!(bar.pixels <= max_px + 1e-6);
        }
    }

    #[test]
    fn scale_bar_survives_degenerate_input() {
        assert_eq!(scale_bar(0.0, 100.0).pixels, 0.0);
        assert_eq!(scale_bar(f64::NAN, 100.0).pixels, 0.0);
        assert_eq!(scale_bar(1.0, 0.0).pixels, 0.0);
    }

    #[test]
    fn web_mercator_known_points() {
        let origin = web_mercator_forward(0.0, 0.0);
        assert!(origin.x.abs() < 1e-9 && origin.y.abs() < 1e-9);

        let edge = web_mercator_forward(180.0, 0.0);
        assert!(
            (edge.x - 20_037_508.342_789_244).abs() < 1e-3,
            "got {}",
            edge.x
        );

        // The square Web Mercator world: y at the clip latitude equals x at
        // 180 degrees.
        let top = web_mercator_forward(0.0, 85.051_128_779_806_59);
        assert!(
            (top.y - 20_037_508.342_789_244).abs() < 1.0,
            "got {}",
            top.y
        );
    }

    #[test]
    fn web_mercator_round_trip() {
        for (lon, lat) in [(0.0, 0.0), (106.8, -6.2), (-74.0, 40.7), (139.7, 35.7)] {
            let p = web_mercator_forward(lon, lat);
            let (l2, b2) = web_mercator_inverse(p.x, p.y);
            assert!((l2 - lon).abs() < 1e-9, "lon {lon} -> {l2}");
            assert!((b2 - lat).abs() < 1e-9, "lat {lat} -> {b2}");
        }
    }

    #[test]
    fn web_mercator_clamps_the_poles() {
        let p = web_mercator_forward(0.0, 90.0);
        assert!(p.y.is_finite(), "pole must not map to infinity");
    }

    #[test]
    fn utm_zone_basics() {
        assert_eq!(utm_zone(-177.0, 0.0), 1);
        assert_eq!(utm_zone(177.0, 0.0), 60);
        assert_eq!(utm_zone(15.0, 45.0), 33);
        // Jakarta
        assert_eq!(utm_zone(106.8, -6.2), 48);
        assert_eq!(utm_epsg(106.8, -6.2), 32748);
        assert_eq!(utm_epsg(106.8, 6.2), 32648);
    }

    #[test]
    fn utm_zone_exceptions() {
        // Southern Norway widens zone 32.
        assert_eq!(utm_zone(5.0, 60.0), 32);
        // Svalbard reshapes 31/33/35/37.
        assert_eq!(utm_zone(5.0, 78.0), 31);
        assert_eq!(utm_zone(15.0, 78.0), 33);
        assert_eq!(utm_zone(25.0, 78.0), 35);
        assert_eq!(utm_zone(35.0, 78.0), 37);
        // Just outside the Norway box, normal rules resume.
        assert_eq!(utm_zone(5.0, 50.0), 31);
    }

    #[test]
    fn longitude_wraps() {
        assert!((normalize_longitude(190.0) + 170.0).abs() < 1e-9);
        assert!((normalize_longitude(-190.0) - 170.0).abs() < 1e-9);
        assert!((normalize_longitude(45.0) - 45.0).abs() < 1e-9);
    }

    #[test]
    fn utm_central_meridian_is_exact() {
        // On the central meridian the easting is exactly the false easting.
        let p = TmParams::utm(33, true);
        assert!((p.central_meridian_deg - 15.0).abs() < 1e-12);
        let origin = tm_forward(15.0, 0.0, p);
        assert!((origin.x - 500_000.0).abs() < 1e-6, "got {}", origin.x);
        assert!(origin.y.abs() < 1e-6, "got {}", origin.y);
    }

    #[test]
    fn utm_northing_matches_published_value() {
        // 45 N on the zone-33 central meridian. The WGS 84 meridian arc to
        // 45 degrees is ~4 984 944.4 m; scaled by k0 that is ~4 982 950.4 m.
        let p = TmParams::utm(33, true);
        let q = tm_forward(15.0, 45.0, p);
        assert!((q.x - 500_000.0).abs() < 1e-6);
        assert!(
            (q.y - 4_982_950.4).abs() < 2.0,
            "northing {} differs from the published 4982950.4",
            q.y
        );
    }

    #[test]
    fn meridian_arc_quarter_is_a_quadrant() {
        // Equator to pole on WGS 84 is about 10 001 965.7 m.
        let quadrant = meridian_arc(std::f64::consts::FRAC_PI_2);
        assert!(
            (quadrant - 10_001_965.7).abs() < 2.0,
            "quadrant arc {quadrant}"
        );
    }

    #[test]
    fn utm_round_trips_across_zones() {
        let cases = [
            (106.8456, -6.2088), // Jakarta
            (15.0, 45.0),
            (-74.006, 40.7128),  // New York
            (132.4553, 34.3853), // Hiroshima
            (-58.38, -34.6),     // Buenos Aires
            (3.5, 56.5),         // inside the Norway exception
        ];
        for (lon, lat) in cases {
            let zone = utm_zone(lon, lat);
            let p = TmParams::utm(zone, lat >= 0.0);
            let xy = tm_forward(lon, lat, p);
            assert!(
                xy.x > 100_000.0 && xy.x < 900_000.0,
                "easting {} out of zone range for {lon},{lat}",
                xy.x
            );
            let (l2, b2) = tm_inverse(xy.x, xy.y, p);
            // Judge the round trip in metres, not degrees: a degree of
            // longitude is 111 km at the equator and 62 km at 56 N, so a
            // fixed angular tolerance is a moving target. Ten centimetres is
            // far tighter than a coordinate readout or a zone choice needs,
            // and it still catches a genuinely wrong formula.
            let err_m =
                ((l2 - lon) * 111_320.0 * lat.to_radians().cos()).hypot((b2 - lat) * 110_574.0);
            assert!(
                err_m < 0.1,
                "round trip for {lon},{lat} (zone {zone}) was off by {err_m:.4} m"
            );
        }
    }

    #[test]
    fn southern_hemisphere_uses_the_false_northing() {
        let p = TmParams::utm(48, false);
        let xy = tm_forward(106.8456, -6.2088, p);
        assert!(
            xy.y > 9_000_000.0,
            "southern northing {} should be offset by 10 000 000",
            xy.y
        );
        let (lon, lat) = tm_inverse(xy.x, xy.y, p);
        assert!((lon - 106.8456).abs() < 1e-7 && (lat + 6.2088).abs() < 1e-7);
    }

    #[test]
    fn haversine_matches_known_distances() {
        // One degree of latitude on the mean sphere is about 111.2 km.
        let one_deg = haversine_meters(0.0, 0.0, 0.0, 1.0);
        assert!((one_deg - 111_195.0).abs() < 200.0, "got {one_deg}");
        // Antipodal points are half the circumference apart.
        let half = haversine_meters(0.0, 0.0, 180.0, 0.0);
        assert!(
            (half - std::f64::consts::PI * 6_371_008.8).abs() < 1.0,
            "got {half}"
        );
        // Identical points are zero, not NaN.
        assert_eq!(haversine_meters(12.3, 45.6, 12.3, 45.6), 0.0);
    }

    #[test]
    fn format_distance_picks_units() {
        assert_eq!(format_distance(500.0), "500 m");
        assert_eq!(format_distance(2000.0), "2 km");
        assert_eq!(format_distance(2500.0), "2.5 km");
        assert_eq!(format_distance(0.5), "50 cm");
        assert_eq!(format_distance(-1.0), "—");
    }

    #[test]
    fn scale_denominator_is_sane() {
        // 1 metre per pixel at 96 dpi is roughly 1:3780.
        let v = MapView {
            center: MapPos::default(),
            units_per_px: 1.0,
            viewport: ScreenRect::new(0.0, 0.0, 800.0, 600.0),
        };
        let d = v.scale_denominator(1.0, 96.0);
        assert!((d - 3779.5).abs() < 1.0, "got {d}");
    }
}
