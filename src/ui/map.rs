//! The map canvas.
//!
//! Every layer is drawn through one shared [`MapView`], so a raster and a
//! shapefile covering the same ground land on top of each other. The previous
//! version drew each layer centred on the canvas and scaled to fit, which
//! made overlays meaningless — its own README warned against using them for
//! measurement. That limitation is gone.

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::geo::{self, Extent, Geometry, MapPos, Polygon};
use crate::layer::{Layer, LayerData, Rgba, VectorStyle};
use crate::transform::{self, MapView, ScreenRect};

/// Upper bound on triangles emitted for one frame's polygon fills.
///
/// A national parcel layer can hold millions of vertices. Past this budget
/// fills are dropped and only outlines are drawn, which keeps the map
/// responsive instead of turning a zoom-out into a five-second stall.
const TRIANGLE_BUDGET: usize = 120_000;

/// Upper bound on line segments per frame, for the same reason.
const SEGMENT_BUDGET: usize = 400_000;

/// What the user did on the canvas this frame.
pub struct MapResponse {
    /// Map position under the cursor, if it is over the canvas.
    pub cursor: Option<MapPos>,
    /// Set when the user clicked, for the identify tool.
    pub clicked: Option<MapPos>,
    pub rect: Rect,
}

fn color(c: Rgba, opacity: f32) -> Color32 {
    let a = (c.3 as f32 * opacity.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.0, c.1, c.2, a)
}

/// Draw the map and handle pan, zoom and clicks.
pub fn show(ui: &mut egui::Ui, view: &mut MapView, layers: &[&Layer]) -> MapResponse {
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let rect = response.rect;

    view.viewport = ScreenRect::new(
        rect.min.x as f64,
        rect.min.y as f64,
        rect.width() as f64,
        rect.height() as f64,
    );

    painter.rect_filled(rect, 0.0, Color32::from_rgb(12, 18, 25));
    if layers.is_empty() {
        painter.text(
            rect.center() - Vec2::new(0.0, 14.0),
            egui::Align2::CENTER_CENTER,
            "Your map starts here",
            egui::FontId::proportional(22.0),
            Color32::from_rgb(161, 180, 201),
        );
        painter.text(
            rect.center() + Vec2::new(0.0, 18.0),
            egui::Align2::CENTER_CENTER,
            "File > Add raster / Add vector, or drop files onto the map",
            egui::FontId::proportional(13.0),
            Color32::from_rgb(117, 139, 161),
        );
    }

    // ── interaction ──
    if response.dragged() {
        let d = response.drag_delta();
        view.pan_by_pixels(d.x as f64, d.y as f64);
    }
    let hover = response.hover_pos();
    if let Some(pos) = hover {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            // Exponential in the scroll delta so a fast flick and several
            // slow notches reach the same place, and anchored on the cursor
            // so the point under the pointer stays put.
            let factor = (scroll as f64 * 0.0015).exp();
            view.zoom_at(pos.x as f64, pos.y as f64, factor);
        }
    }

    draw_graticule_hint(&painter, rect, view);

    let mut budget = Budget {
        triangles: TRIANGLE_BUDGET,
        segments: SEGMENT_BUDGET,
        exceeded: false,
    };
    let visible = view.visible_extent();

    for layer in layers {
        if !layer.visible || layer.opacity <= 0.001 {
            continue;
        }
        match &layer.data {
            LayerData::Raster(r) => draw_raster(&painter, view, layer, r, &visible),
            LayerData::Vector(v) => {
                draw_vector(&painter, view, layer, v, &visible, &mut budget);
            }
        }
    }

    if budget.exceeded {
        painter.text(
            rect.left_bottom() + Vec2::new(10.0, -10.0),
            egui::Align2::LEFT_BOTTOM,
            "Too much detail to draw at this zoom — outlines only",
            egui::FontId::proportional(11.0),
            Color32::from_rgb(230, 190, 110),
        );
    }

    draw_scale_bar(&painter, rect, view);

    MapResponse {
        cursor: hover.map(|p| view.screen_to_map(p.x as f64, p.y as f64)),
        clicked: response
            .clicked()
            .then(|| hover.map(|p| view.screen_to_map(p.x as f64, p.y as f64)))
            .flatten(),
        rect,
    }
}

struct Budget {
    triangles: usize,
    segments: usize,
    exceeded: bool,
}

impl Budget {
    fn take_triangles(&mut self, n: usize) -> bool {
        if self.triangles < n {
            self.exceeded = true;
            return false;
        }
        self.triangles -= n;
        true
    }

    fn take_segments(&mut self, n: usize) -> bool {
        if self.segments < n {
            self.exceeded = true;
            return false;
        }
        self.segments -= n;
        true
    }
}

fn draw_raster(
    painter: &egui::Painter,
    view: &MapView,
    layer: &Layer,
    raster: &crate::layer::RasterLayer,
    visible: &Extent,
) {
    let Some(texture) = &raster.texture else {
        return;
    };
    let extent = raster.texture_extent;
    if !extent.is_valid() || !extent.intersects(visible) {
        return;
    }
    // North-west corner to south-east corner: the only placement that makes
    // the raster line up with everything else.
    let (x0, y0) = view.map_to_screen(MapPos::new(extent.min_x, extent.max_y));
    let (x1, y1) = view.map_to_screen(MapPos::new(extent.max_x, extent.min_y));
    let dest = Rect::from_min_max(
        Pos2::new(x0 as f32, y0 as f32),
        Pos2::new(x1 as f32, y1 as f32),
    );
    // A sub-pixel rect means the layer is zoomed out past visibility;
    // drawing it costs a draw call for nothing.
    if dest.width() < 0.5 || dest.height() < 0.5 {
        return;
    }
    let tint = Color32::from_white_alpha((layer.opacity.clamp(0.0, 1.0) * 255.0) as u8);
    painter.image(
        texture.id(),
        dest,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        tint,
    );
}

fn draw_vector(
    painter: &egui::Painter,
    view: &MapView,
    layer: &Layer,
    vector: &crate::layer::VectorLayer,
    visible: &Extent,
    budget: &mut Budget,
) {
    let style = &vector.style;
    let opacity = layer.opacity;
    // Simplify to roughly one pixel: below that, extra vertices cost time
    // and change nothing a viewer can see.
    let tolerance = view.units_per_px;

    let fill = color(style.fill, opacity);
    let stroke = Stroke::new(style.stroke_width, color(style.stroke, opacity));

    for (i, feature) in vector.features_iter().enumerate() {
        let selected = vector.selected_feature == Some(i);
        let feature_extent = feature.geometry.extent();
        if feature_extent.is_valid() && !feature_extent.intersects(visible) {
            continue;
        }
        let stroke = if selected {
            Stroke::new(style.stroke_width + 1.5, Color32::from_rgb(255, 220, 90))
        } else {
            stroke
        };

        match &feature.geometry {
            Geometry::Points(points) => {
                for p in points {
                    if !visible.contains(*p) {
                        continue;
                    }
                    if !budget.take_segments(1) {
                        return;
                    }
                    let (sx, sy) = view.map_to_screen(*p);
                    painter.circle(
                        Pos2::new(sx as f32, sy as f32),
                        style.point_radius,
                        fill,
                        stroke,
                    );
                }
            }
            Geometry::Lines(lines) => {
                for line in lines {
                    let simplified = geo::simplify(line, tolerance);
                    if simplified.len() < 2 {
                        continue;
                    }
                    if !budget.take_segments(simplified.len()) {
                        return;
                    }
                    let points: Vec<Pos2> = simplified
                        .iter()
                        .map(|p| {
                            let (x, y) = view.map_to_screen(*p);
                            Pos2::new(x as f32, y as f32)
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, stroke));
                }
            }
            Geometry::Polygons(polygons) => {
                for poly in polygons {
                    draw_polygon(painter, view, poly, tolerance, fill, stroke, budget);
                }
            }
            Geometry::Empty => {}
        }
    }
}

fn draw_polygon(
    painter: &egui::Painter,
    view: &MapView,
    poly: &Polygon,
    tolerance: f64,
    fill: Color32,
    stroke: Stroke,
    budget: &mut Budget,
) {
    let simplified = Polygon {
        exterior: geo::simplify_ring(&poly.exterior, tolerance),
        holes: poly
            .holes
            .iter()
            .map(|h| geo::simplify_ring(h, tolerance))
            .collect(),
    };
    if simplified.exterior.len() < 3 {
        return;
    }

    // Fill first, so the outline sits on top of it.
    if fill.a() > 0 {
        let triangles = geo::triangulate(&simplified);
        if budget.take_triangles(triangles.len()) {
            for t in triangles {
                // Each triangle is convex by construction, so egui's convex
                // fill is exact here. Filling the ring directly would smear
                // across any concavity, which is most real-world polygons.
                let pts: Vec<Pos2> = t
                    .iter()
                    .map(|p| {
                        let (x, y) = view.map_to_screen(*p);
                        Pos2::new(x as f32, y as f32)
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(pts, fill, Stroke::NONE));
            }
        }
    }

    for ring in std::iter::once(&simplified.exterior).chain(simplified.holes.iter()) {
        if ring.len() < 2 || !budget.take_segments(ring.len()) {
            return;
        }
        let mut pts: Vec<Pos2> = ring
            .iter()
            .map(|p| {
                let (x, y) = view.map_to_screen(*p);
                Pos2::new(x as f32, y as f32)
            })
            .collect();
        // Close the ring explicitly; GeoJSON usually repeats the first
        // vertex but nothing guarantees it after simplification.
        if let (Some(first), Some(last)) = (pts.first().copied(), pts.last().copied()) {
            if first.distance(last) > 0.01 {
                pts.push(first);
            }
        }
        painter.add(egui::Shape::line(pts, stroke));
    }
}

/// A faint reminder of which way is north and how big the view is.
fn draw_graticule_hint(painter: &egui::Painter, rect: Rect, view: &MapView) {
    let bar = transform::scale_bar(view.units_per_px, 200.0);
    if bar.pixels <= 0.0 {
        return;
    }
    // Grid lines on round map coordinates, which is what makes the spacing
    // meaningful rather than decorative.
    let step = bar.distance;
    let visible = view.visible_extent();
    if !visible.is_valid() || step <= 0.0 {
        return;
    }
    let line = Stroke::new(1.0_f32, Color32::from_gray(44));
    let max_lines = 200;

    let mut x = (visible.min_x / step).ceil() * step;
    let mut n = 0;
    while x <= visible.max_x && n < max_lines {
        let (sx, _) = view.map_to_screen(MapPos::new(x, visible.min_y));
        painter.line_segment(
            [
                Pos2::new(sx as f32, rect.min.y),
                Pos2::new(sx as f32, rect.max.y),
            ],
            line,
        );
        x += step;
        n += 1;
    }
    let mut y = (visible.min_y / step).ceil() * step;
    n = 0;
    while y <= visible.max_y && n < max_lines {
        let (_, sy) = view.map_to_screen(MapPos::new(visible.min_x, y));
        painter.line_segment(
            [
                Pos2::new(rect.min.x, sy as f32),
                Pos2::new(rect.max.x, sy as f32),
            ],
            line,
        );
        y += step;
        n += 1;
    }
}

fn draw_scale_bar(painter: &egui::Painter, rect: Rect, view: &MapView) {
    let bar = transform::scale_bar(view.units_per_px, 160.0);
    if bar.pixels < 10.0 {
        return;
    }
    let origin = rect.right_bottom() + Vec2::new(-16.0 - bar.pixels as f32, -18.0);
    let end = origin + Vec2::new(bar.pixels as f32, 0.0);
    let stroke = Stroke::new(2.0_f32, Color32::from_gray(225));
    painter.line_segment([origin, end], stroke);
    for x in [origin, end] {
        painter.line_segment([x, x + Vec2::new(0.0, -5.0)], stroke);
    }
    painter.text(
        origin + Vec2::new(bar.pixels as f32 * 0.5, -7.0),
        egui::Align2::CENTER_BOTTOM,
        label_for(bar.distance),
        egui::FontId::proportional(11.0),
        Color32::from_gray(225),
    );
}

fn label_for(distance: f64) -> String {
    transform::format_distance(distance)
}

/// Pick the topmost feature near a map position.
///
/// `tolerance` is in map units and should be a few pixels' worth, so that
/// clicking a one-pixel-wide road actually selects it.
pub fn pick_feature(
    layer: &crate::layer::VectorLayer,
    at: MapPos,
    tolerance: f64,
) -> Option<usize> {
    let mut best: Option<(f64, usize)> = None;
    for (i, feature) in layer.features_iter().enumerate() {
        let score = match &feature.geometry {
            Geometry::Points(points) => points
                .iter()
                .map(|p| p.distance(at))
                .fold(f64::INFINITY, f64::min),
            Geometry::Lines(lines) => lines
                .iter()
                .map(|l| geo::distance_to_line(l, at))
                .fold(f64::INFINITY, f64::min),
            Geometry::Polygons(polys) => {
                if polys.iter().any(|p| geo::point_in_polygon(p, at)) {
                    0.0
                } else {
                    polys
                        .iter()
                        .map(|p| geo::distance_to_line(&p.exterior, at))
                        .fold(f64::INFINITY, f64::min)
                }
            }
            Geometry::Empty => f64::INFINITY,
        };
        if score <= tolerance && best.map(|(b, _)| score < b).unwrap_or(true) {
            best = Some((score, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Default styling helper re-exported for the layer panel.
pub fn default_style(kind: &str, index: usize) -> VectorStyle {
    VectorStyle::for_kind(kind, index)
}
