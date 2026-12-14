//! Coordinate-space primitives: points, extents, geometries, and the
//! computational geometry needed to draw them.
//!
//! Everything in this module is pure and dependency-free so that it can be
//! unit-tested without GDAL, a window system, or a GPU.

/// A position in *map* coordinates (CRS units), always 64-bit.
///
/// Screen positions use `egui::Pos2` (f32); map positions must not, because
/// projected coordinates routinely exceed 10^6 and f32 has only ~7 decimal
/// digits of precision — enough to move a UTM easting by half a metre.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MapPos {
    pub x: f64,
    pub y: f64,
}

impl MapPos {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    pub fn distance(&self, other: MapPos) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// An axis-aligned bounding box in map coordinates.
///
/// An extent is *empty* when `min > max` on either axis; this is the identity
/// value for [`Extent::union`] and lets extents be accumulated without a
/// special "first iteration" case.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Default for Extent {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Extent {
    pub const EMPTY: Extent = Extent {
        min_x: f64::INFINITY,
        min_y: f64::INFINITY,
        max_x: f64::NEG_INFINITY,
        max_y: f64::NEG_INFINITY,
    };

    pub fn new(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Self {
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    /// Build an extent from two arbitrary corners, normalising the ordering.
    pub fn from_corners(a: MapPos, b: MapPos) -> Self {
        Self {
            min_x: a.x.min(b.x),
            min_y: a.y.min(b.y),
            max_x: a.x.max(b.x),
            max_y: a.y.max(b.y),
        }
    }

    pub fn is_empty(&self) -> bool {
        !(self.max_x >= self.min_x && self.max_y >= self.min_y)
    }

    /// An extent is usable for zooming only if it is non-empty, finite, and
    /// has positive area on at least one axis.
    pub fn is_valid(&self) -> bool {
        !self.is_empty()
            && self.min_x.is_finite()
            && self.min_y.is_finite()
            && self.max_x.is_finite()
            && self.max_y.is_finite()
    }

    pub fn width(&self) -> f64 {
        (self.max_x - self.min_x).max(0.0)
    }

    pub fn height(&self) -> f64 {
        (self.max_y - self.min_y).max(0.0)
    }

    pub fn center(&self) -> MapPos {
        MapPos::new(
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }

    pub fn union(&self, other: &Extent) -> Extent {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        Extent {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    pub fn intersects(&self, other: &Extent) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.min_x <= other.max_x
            && other.min_x <= self.max_x
            && self.min_y <= other.max_y
            && other.min_y <= self.max_y
    }

    pub fn contains(&self, p: MapPos) -> bool {
        !self.is_empty()
            && p.x >= self.min_x
            && p.x <= self.max_x
            && p.y >= self.min_y
            && p.y <= self.max_y
    }

    pub fn expand(&mut self, p: MapPos) {
        if !p.is_finite() {
            return;
        }
        self.min_x = self.min_x.min(p.x);
        self.min_y = self.min_y.min(p.y);
        self.max_x = self.max_x.max(p.x);
        self.max_y = self.max_y.max(p.y);
    }

    /// Grow the extent by `fraction` of its own size on every side.
    ///
    /// Degenerate extents (a single point, or a zero-width vertical line) are
    /// given an absolute pad instead, so that zooming to a point layer does
    /// not produce an infinite scale.
    pub fn padded(&self, fraction: f64) -> Extent {
        if self.is_empty() {
            return *self;
        }
        let (w, h) = (self.width(), self.height());
        let fallback = {
            let span = w.max(h);
            if span > 0.0 {
                span * 0.5
            } else {
                1.0
            }
        };
        let pad_x = if w > 0.0 { w * fraction } else { fallback };
        let pad_y = if h > 0.0 { h * fraction } else { fallback };
        Extent {
            min_x: self.min_x - pad_x,
            min_y: self.min_y - pad_y,
            max_x: self.max_x + pad_x,
            max_y: self.max_y + pad_y,
        }
    }
}

// ───────────────────────────── geometry ─────────────────────────────

/// A ring or line string: a sequence of vertices in map coordinates.
pub type Ring = Vec<MapPos>;

/// A polygon as OGC defines it: one exterior ring followed by zero or more
/// interior rings (holes).
#[derive(Clone, Debug, Default)]
pub struct Polygon {
    pub exterior: Ring,
    pub holes: Vec<Ring>,
}

/// The geometry of a single vector feature.
///
/// Multi-part geometries are flattened into the `*` plural variants at parse
/// time, so rendering never has to recurse.
#[derive(Clone, Debug)]
pub enum Geometry {
    Points(Vec<MapPos>),
    Lines(Vec<Ring>),
    Polygons(Vec<Polygon>),
    /// A geometry whose type is recognised but which carried no coordinates,
    /// or a `GeometryCollection` member we chose not to expand.
    Empty,
}

impl Geometry {
    pub fn extent(&self) -> Extent {
        let mut e = Extent::EMPTY;
        match self {
            Geometry::Points(ps) => ps.iter().for_each(|p| e.expand(*p)),
            Geometry::Lines(ls) => ls.iter().flatten().for_each(|p| e.expand(*p)),
            Geometry::Polygons(polys) => {
                for poly in polys {
                    poly.exterior.iter().for_each(|p| e.expand(*p));
                    poly.holes.iter().flatten().for_each(|p| e.expand(*p));
                }
            }
            Geometry::Empty => {}
        }
        e
    }

    /// Total vertex count — used to decide whether a layer needs
    /// simplification before it is handed to the renderer.
    pub fn vertex_count(&self) -> usize {
        match self {
            Geometry::Points(ps) => ps.len(),
            Geometry::Lines(ls) => ls.iter().map(|l| l.len()).sum(),
            Geometry::Polygons(polys) => polys
                .iter()
                .map(|p| p.exterior.len() + p.holes.iter().map(|h| h.len()).sum::<usize>())
                .sum(),
            Geometry::Empty => 0,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Geometry::Points(_) => "Point",
            Geometry::Lines(_) => "Line",
            Geometry::Polygons(_) => "Polygon",
            Geometry::Empty => "Empty",
        }
    }
}

/// Signed area of a ring, using the shoelace formula.
///
/// Positive means counter-clockwise in a y-up coordinate system. Map CRSs are
/// y-up (northing increases upward), so the sign is meaningful here; the
/// y-flip to screen space happens later, in `transform`.
pub fn signed_area(ring: &[MapPos]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut acc = 0.0;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        acc += (ring[j].x - ring[i].x) * (ring[j].y + ring[i].y);
        j = i;
    }
    acc * 0.5
}

/// Ring area, sign discarded.
pub fn ring_area(ring: &[MapPos]) -> f64 {
    signed_area(ring).abs()
}

/// Net area of a polygon: exterior minus holes, clamped at zero.
pub fn polygon_area(poly: &Polygon) -> f64 {
    let outer = ring_area(&poly.exterior);
    let inner: f64 = poly.holes.iter().map(|h| ring_area(h)).sum();
    (outer - inner).max(0.0)
}

/// Point-in-polygon by ray casting, holes respected.
///
/// Uses the standard crossing-number test; a point exactly on an edge may
/// report either way, which is acceptable for interactive feature picking.
pub fn point_in_polygon(poly: &Polygon, p: MapPos) -> bool {
    if !point_in_ring(&poly.exterior, p) {
        return false;
    }
    !poly.holes.iter().any(|h| point_in_ring(h, p))
}

fn point_in_ring(ring: &[MapPos], p: MapPos) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[j]);
        if (a.y > p.y) != (b.y > p.y) {
            let dy = b.y - a.y;
            if dy != 0.0 && p.x < (b.x - a.x) * (p.y - a.y) / dy + a.x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Shortest distance from `p` to a polyline, in map units.
pub fn distance_to_line(line: &[MapPos], p: MapPos) -> f64 {
    if line.is_empty() {
        return f64::INFINITY;
    }
    if line.len() == 1 {
        return line[0].distance(p);
    }
    line.windows(2)
        .map(|seg| distance_to_segment(seg[0], seg[1], p))
        .fold(f64::INFINITY, f64::min)
}

fn distance_to_segment(a: MapPos, b: MapPos, p: MapPos) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 {
        return a.distance(p);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    MapPos::new(a.x + t * dx, a.y + t * dy).distance(p)
}

// ───────────────────── Douglas–Peucker simplification ─────────────────────

/// Simplify a polyline with Douglas–Peucker, keeping the endpoints.
///
/// `tolerance` is in the same units as the coordinates. Called with a
/// tolerance of one screen pixel's worth of map units, this cuts the vertex
/// count of detailed administrative boundaries by one to two orders of
/// magnitude with no visible change.
pub fn simplify(points: &[MapPos], tolerance: f64) -> Vec<MapPos> {
    if points.len() < 3 || !(tolerance > 0.0) {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    // Iterative to avoid blowing the stack on pathological inputs.
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((first, last)) = stack.pop() {
        if last <= first + 1 {
            continue;
        }
        let mut worst = 0.0;
        let mut worst_idx = first;
        for i in (first + 1)..last {
            let d = distance_to_segment(points[first], points[last], points[i]);
            if d > worst {
                worst = d;
                worst_idx = i;
            }
        }
        if worst > tolerance {
            keep[worst_idx] = true;
            stack.push((first, worst_idx));
            stack.push((worst_idx, last));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// Simplify a closed ring, preserving closure and never dropping below a
/// drawable triangle.
pub fn simplify_ring(ring: &[MapPos], tolerance: f64) -> Vec<MapPos> {
    if ring.len() < 5 || !(tolerance > 0.0) {
        return ring.to_vec();
    }
    let out = simplify(ring, tolerance);
    if out.len() < 4 {
        ring.to_vec()
    } else {
        out
    }
}

// ───────────────────────── polygon triangulation ─────────────────────────

/// Triangulate a polygon with holes into a flat list of triangles.
///
/// Why this exists: egui can fill a *convex* polygon directly, but real GIS
/// polygons — coastlines, catchments, parcels — are concave and often have
/// holes. Filling a concave ring as if it were convex produces the
/// characteristic "fan" smear across the interior. So rings are reduced to
/// triangles first, and each triangle is then filled as the convex shape it
/// is.
///
/// Holes are removed first by cutting a bridge from each hole to the exterior
/// ring (the standard earcut approach), yielding a single simple polygon that
/// ear clipping can consume.
pub fn triangulate(poly: &Polygon) -> Vec<[MapPos; 3]> {
    if poly.exterior.len() < 3 {
        return Vec::new();
    }
    let ring = if poly.holes.is_empty() {
        open_ring(&poly.exterior)
    } else {
        match eliminate_holes(&poly.exterior, &poly.holes) {
            Some(r) => r,
            // Bridging failed (self-intersecting or malformed input). Fall
            // back to the exterior alone: a filled hole is a far less
            // alarming artefact than a missing feature.
            None => open_ring(&poly.exterior),
        }
    };
    ear_clip(&ring)
}

/// Drop a duplicated closing vertex, which GeoJSON rings always carry.
fn open_ring(ring: &[MapPos]) -> Ring {
    let mut r = ring.to_vec();
    while r.len() > 1 {
        let (first, last) = (r[0], r[r.len() - 1]);
        if (first.x - last.x).abs() < f64::EPSILON && (first.y - last.y).abs() < f64::EPSILON {
            r.pop();
        } else {
            break;
        }
    }
    r
}

fn eliminate_holes(exterior: &[MapPos], holes: &[Ring]) -> Option<Ring> {
    let mut outer = open_ring(exterior);
    if outer.len() < 3 {
        return None;
    }
    // Normalise winding: exterior CCW, holes CW. Consistent winding is what
    // makes the bridge non-self-intersecting.
    if signed_area(&outer) < 0.0 {
        outer.reverse();
    }

    // Process holes right-to-left so each bridge is cut into a ring that
    // already contains every hole to its right.
    let mut prepared: Vec<Ring> = holes
        .iter()
        .map(|h| {
            let mut h = open_ring(h);
            if h.len() >= 3 && signed_area(&h) > 0.0 {
                h.reverse();
            }
            h
        })
        .filter(|h| h.len() >= 3)
        .collect();
    prepared.sort_by(|a, b| {
        let ax = a.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        let bx = b.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        bx.partial_cmp(&ax).unwrap_or(std::cmp::Ordering::Equal)
    });

    for hole in prepared {
        outer = bridge_hole(outer, &hole)?;
    }
    Some(outer)
}

/// Splice one hole into the outer ring via a two-sided bridge.
fn bridge_hole(outer: Ring, hole: &[MapPos]) -> Option<Ring> {
    // Rightmost hole vertex: the bridge leaves from here heading +x, which is
    // guaranteed to exit the hole.
    let (h_idx, &h_pt) = hole
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(i, p)| (i, p))?;

    // Pick the outer vertex that both sees the hole and keeps the bridge
    // short. A visibility test alone can choose a vertex on the far side of
    // another part of the ring, so candidates are scored by length and the
    // best mutually-visible one wins.
    let mut candidates: Vec<(f64, usize)> = outer
        .iter()
        .enumerate()
        .map(|(i, p)| (p.distance(h_pt), i))
        .collect();
    candidates.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let o_idx = candidates
        .iter()
        .take(32)
        .find(|(_, i)| bridge_is_clear(&outer, hole, *i, h_idx))
        .map(|(_, i)| *i)
        .or_else(|| candidates.first().map(|(_, i)| *i))?;

    // outer[0..=o_idx] + hole[h_idx..] + hole[..=h_idx] + outer[o_idx..]
    let mut out = Vec::with_capacity(outer.len() + hole.len() + 2);
    out.extend_from_slice(&outer[..=o_idx]);
    out.extend(hole[h_idx..].iter().copied());
    out.extend(hole[..=h_idx].iter().copied());
    out.extend(outer[o_idx..].iter().copied());
    Some(out)
}

/// Does the bridge segment cross any edge it should not?
fn bridge_is_clear(outer: &[MapPos], hole: &[MapPos], o_idx: usize, h_idx: usize) -> bool {
    let (a, b) = (outer[o_idx], hole[h_idx]);
    let crosses = |ring: &[MapPos], skip: &[usize]| -> bool {
        (0..ring.len()).any(|i| {
            if skip.contains(&i) {
                return false;
            }
            let j = (i + 1) % ring.len();
            if skip.contains(&j) {
                return false;
            }
            segments_cross(a, b, ring[i], ring[j])
        })
    };
    let prev_o = (o_idx + outer.len() - 1) % outer.len();
    let prev_h = (h_idx + hole.len() - 1) % hole.len();
    !crosses(outer, &[o_idx, prev_o]) && !crosses(hole, &[h_idx, prev_h])
}

/// Strict segment intersection (shared endpoints and collinear touching do
/// not count as crossings).
fn segments_cross(p1: MapPos, p2: MapPos, p3: MapPos, p4: MapPos) -> bool {
    let d1 = cross(p3, p4, p1);
    let d2 = cross(p3, p4, p2);
    let d3 = cross(p1, p2, p3);
    let d4 = cross(p1, p2, p4);
    ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0))
}

/// Cross product of (b - a) × (c - a); the sign gives the turn direction.
fn cross(a: MapPos, b: MapPos, c: MapPos) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

/// Ear clipping for a simple polygon with no holes.
fn ear_clip(ring: &[MapPos]) -> Vec<[MapPos; 3]> {
    let n = ring.len();
    if n < 3 {
        return Vec::new();
    }
    let mut verts: Vec<MapPos> = ring.to_vec();
    if signed_area(&verts) < 0.0 {
        verts.reverse();
    }
    let mut out = Vec::with_capacity(n.saturating_sub(2));
    let mut idx: Vec<usize> = (0..verts.len()).collect();

    // Each successful clip removes one vertex; the guard bounds the work when
    // the input is degenerate and no ear can be found.
    let mut guard = idx.len() * idx.len() + 16;
    let mut i = 0usize;
    while idx.len() > 3 && guard > 0 {
        guard -= 1;
        let len = idx.len();
        let (ia, ib, ic) = (idx[i % len], idx[(i + 1) % len], idx[(i + 2) % len]);
        let (a, b, c) = (verts[ia], verts[ib], verts[ic]);
        if is_ear(&verts, &idx, a, b, c, ib) {
            out.push([a, b, c]);
            idx.remove((i + 1) % len);
            if i >= idx.len() {
                i = 0;
            }
        } else {
            i += 1;
            if i >= len * 2 {
                // A full sweep found no ear: bail out with what we have
                // rather than spin.
                break;
            }
        }
    }
    if idx.len() == 3 {
        out.push([verts[idx[0]], verts[idx[1]], verts[idx[2]]]);
    }
    out
}

fn is_ear(verts: &[MapPos], idx: &[usize], a: MapPos, b: MapPos, c: MapPos, b_idx: usize) -> bool {
    // Reflex vertices cannot be ears. Zero-area (collinear) corners are
    // clipped so that degenerate runs do not stall the loop.
    let area = cross(a, b, c);
    if area < 0.0 {
        return false;
    }
    if area == 0.0 {
        return true;
    }
    !idx.iter().any(|&k| {
        if k == b_idx {
            return false;
        }
        let p = verts[k];
        // A vertex sitting exactly on one of the ear's own corners is either
        // that corner or a bridge duplicate left by hole elimination. Neither
        // blocks the clip -- treating them as blockers starves the algorithm
        // of ears and it returns nothing at all.
        if p == a || p == b || p == c {
            return false;
        }
        point_in_triangle(a, b, c, p)
    })
}

fn point_in_triangle(a: MapPos, b: MapPos, c: MapPos, p: MapPos) -> bool {
    let d1 = cross(a, b, p);
    let d2 = cross(b, c, p);
    let d3 = cross(c, a, p);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(pts: &[(f64, f64)]) -> Ring {
        pts.iter().map(|&(x, y)| MapPos::new(x, y)).collect()
    }

    fn tri_area(t: &[MapPos; 3]) -> f64 {
        ((t[1].x - t[0].x) * (t[2].y - t[0].y) - (t[1].y - t[0].y) * (t[2].x - t[0].x)).abs() * 0.5
    }

    fn total_area(tris: &[[MapPos; 3]]) -> f64 {
        tris.iter().map(tri_area).sum()
    }

    #[test]
    fn empty_extent_is_union_identity() {
        let e = Extent::new(0.0, 0.0, 10.0, 10.0);
        assert!(Extent::EMPTY.is_empty());
        assert_eq!(Extent::EMPTY.union(&e), e);
        assert_eq!(e.union(&Extent::EMPTY), e);
    }

    #[test]
    fn extent_accumulates_from_empty() {
        let mut e = Extent::EMPTY;
        for p in [(3.0, 4.0), (-1.0, 9.0), (7.0, 0.0)] {
            e.expand(MapPos::new(p.0, p.1));
        }
        assert_eq!(e, Extent::new(-1.0, 0.0, 7.0, 9.0));
        assert_eq!(e.center(), MapPos::new(3.0, 4.5));
    }

    #[test]
    fn extent_ignores_non_finite_points() {
        let mut e = Extent::new(0.0, 0.0, 1.0, 1.0);
        e.expand(MapPos::new(f64::NAN, 5.0));
        e.expand(MapPos::new(f64::INFINITY, 5.0));
        assert_eq!(e, Extent::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn touching_extents_intersect() {
        let a = Extent::new(0.0, 0.0, 1.0, 1.0);
        let b = Extent::new(1.0, 1.0, 2.0, 2.0);
        let c = Extent::new(1.001, 0.0, 2.0, 1.0);
        assert!(a.intersects(&b));
        assert!(!a.intersects(&c));
        assert!(!a.intersects(&Extent::EMPTY));
    }

    #[test]
    fn padding_a_point_extent_stays_finite() {
        let p = Extent::new(5.0, 5.0, 5.0, 5.0);
        let padded = p.padded(0.05);
        assert!(padded.is_valid());
        assert!(padded.width() > 0.0 && padded.height() > 0.0);
    }

    #[test]
    fn padding_a_vertical_line_pads_both_axes() {
        // A north-south line has zero width; naive padding leaves it
        // infinitely thin and the map zooms to an unusable scale.
        let line = Extent::new(100.0, 0.0, 100.0, 50.0);
        let padded = line.padded(0.05);
        assert!(padded.width() > 0.0);
        assert!(padded.height() > 50.0);
    }

    #[test]
    fn shoelace_sign_follows_winding() {
        let ccw = ring(&[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
        let mut cw = ccw.clone();
        cw.reverse();
        assert!((signed_area(&ccw) - 16.0).abs() < 1e-9);
        assert!((signed_area(&cw) + 16.0).abs() < 1e-9);
        assert!((ring_area(&cw) - 16.0).abs() < 1e-9);
    }

    #[test]
    fn triangulating_a_square_conserves_area() {
        let poly = Polygon {
            exterior: ring(&[(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0), (0.0, 0.0)]),
            holes: vec![],
        };
        let tris = triangulate(&poly);
        assert_eq!(tris.len(), 2, "a square is two triangles");
        assert!((total_area(&tris) - 16.0).abs() < 1e-9);
    }

    #[test]
    fn triangulating_a_concave_shape_conserves_area() {
        // An L: the naive convex fill would smear across the notch.
        let poly = Polygon {
            exterior: ring(&[
                (0.0, 0.0),
                (6.0, 0.0),
                (6.0, 2.0),
                (2.0, 2.0),
                (2.0, 6.0),
                (0.0, 6.0),
            ]),
            holes: vec![],
        };
        let tris = triangulate(&poly);
        assert_eq!(tris.len(), 4, "n-gon yields n-2 triangles");
        assert!(
            (total_area(&tris) - 20.0).abs() < 1e-9,
            "expected 20, got {}",
            total_area(&tris)
        );
    }

    #[test]
    fn triangulating_a_polygon_with_a_hole_excludes_the_hole() {
        let poly = Polygon {
            exterior: ring(&[
                (0.0, 0.0),
                (10.0, 0.0),
                (10.0, 10.0),
                (0.0, 10.0),
                (0.0, 0.0),
            ]),
            holes: vec![ring(&[
                (3.0, 3.0),
                (3.0, 7.0),
                (7.0, 7.0),
                (7.0, 3.0),
                (3.0, 3.0),
            ])],
        };
        let tris = triangulate(&poly);
        let expected = 100.0 - 16.0;
        assert!(
            (total_area(&tris) - expected).abs() < 1e-6,
            "hole not cut out: expected {expected}, got {}",
            total_area(&tris)
        );
        // The hole's centre must not be covered by any triangle.
        let centre = MapPos::new(5.0, 5.0);
        assert!(!tris
            .iter()
            .any(|t| point_in_triangle(t[0], t[1], t[2], centre)));
    }

    #[test]
    fn triangulation_is_winding_agnostic() {
        let cw = ring(&[(0.0, 0.0), (0.0, 4.0), (4.0, 4.0), (4.0, 0.0)]);
        let tris = triangulate(&Polygon {
            exterior: cw,
            holes: vec![],
        });
        assert!((total_area(&tris) - 16.0).abs() < 1e-9);
    }

    #[test]
    fn degenerate_rings_produce_no_triangles() {
        for pts in [vec![], ring(&[(0.0, 0.0)]), ring(&[(0.0, 0.0), (1.0, 1.0)])] {
            let tris = triangulate(&Polygon {
                exterior: pts,
                holes: vec![],
            });
            assert!(tris.is_empty());
        }
    }

    #[test]
    fn point_in_polygon_respects_holes() {
        let poly = Polygon {
            exterior: ring(&[
                (0.0, 0.0),
                (10.0, 0.0),
                (10.0, 10.0),
                (0.0, 10.0),
                (0.0, 0.0),
            ]),
            holes: vec![ring(&[
                (3.0, 3.0),
                (3.0, 7.0),
                (7.0, 7.0),
                (7.0, 3.0),
                (3.0, 3.0),
            ])],
        };
        assert!(point_in_polygon(&poly, MapPos::new(1.0, 1.0)));
        assert!(!point_in_polygon(&poly, MapPos::new(5.0, 5.0)));
        assert!(!point_in_polygon(&poly, MapPos::new(-1.0, 5.0)));
        assert!((polygon_area(&poly) - 84.0).abs() < 1e-9);
    }

    #[test]
    fn simplify_keeps_endpoints_and_drops_collinear() {
        let line = ring(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (3.0, 0.0), (4.0, 0.0)]);
        let out = simplify(&line, 0.1);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], MapPos::new(0.0, 0.0));
        assert_eq!(out[1], MapPos::new(4.0, 0.0));
    }

    #[test]
    fn simplify_keeps_significant_deviation() {
        let line = ring(&[(0.0, 0.0), (2.0, 5.0), (4.0, 0.0)]);
        assert_eq!(simplify(&line, 0.1).len(), 3);
        assert_eq!(simplify(&line, 10.0).len(), 2);
    }

    #[test]
    fn simplify_ring_never_degenerates() {
        let r = ring(&[
            (0.0, 0.0),
            (1.0, 0.01),
            (2.0, 0.0),
            (2.0, 2.0),
            (0.0, 2.0),
            (0.0, 0.0),
        ]);
        // A tolerance large enough to collapse the ring must be refused.
        let out = simplify_ring(&r, 1000.0);
        assert!(out.len() >= 4, "ring collapsed to {} vertices", out.len());
    }

    #[test]
    fn distance_to_line_uses_perpendicular_not_vertices() {
        let line = ring(&[(0.0, 0.0), (10.0, 0.0)]);
        assert!((distance_to_line(&line, MapPos::new(5.0, 3.0)) - 3.0).abs() < 1e-9);
        assert!((distance_to_line(&line, MapPos::new(15.0, 0.0)) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn geometry_extent_covers_every_part() {
        let g = Geometry::Polygons(vec![
            Polygon {
                exterior: ring(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]),
                holes: vec![],
            },
            Polygon {
                exterior: ring(&[(10.0, 10.0), (11.0, 10.0), (11.0, 11.0)]),
                holes: vec![],
            },
        ]);
        assert_eq!(g.extent(), Extent::new(0.0, 0.0, 11.0, 11.0));
        assert_eq!(g.vertex_count(), 6);
    }
}
