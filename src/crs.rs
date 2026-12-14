//! Coordinate reference system identification and validation.
//!
//! The previous version exposed the target CRS as a free-text box whose
//! contents went straight to `gdalwarp -t_srs`. A typo surfaced as a GDAL
//! error several seconds into a reprojection, which is a poor way to learn
//! you wrote "EPGS:4326". This module parses and classifies a CRS string
//! before any work starts, and knows enough about the common codes to answer
//! the two questions the rest of the program keeps asking:
//!
//!   * is this CRS geographic (degrees) or projected (linear units)?
//!   * how many metres is one unit?
//!
//! Those two facts decide whether a buffer distance means metres or degrees,
//! and whether the scale bar can be drawn at all.

use crate::geo::MapPos;
use crate::transform;

/// How coordinates in a CRS are measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrsKind {
    /// Longitude/latitude in degrees.
    Geographic,
    /// Linear units on a projected plane.
    Projected,
    /// Earth-centred earth-fixed metres, or another non-mappable system.
    Geocentric,
    /// Recognised syntax, unknown semantics — treated conservatively.
    Unknown,
}

/// A coordinate reference system as GeoverseGIS understands it.
#[derive(Clone, Debug, PartialEq)]
pub struct Crs {
    /// Canonical authority string, e.g. `EPSG:32748`.
    pub code: String,
    /// Human-readable name where known, otherwise the code.
    pub name: String,
    pub kind: CrsKind,
    /// Size of one coordinate unit in metres. Degrees report the length of
    /// one degree of latitude, which is only an approximation but is the
    /// right order of magnitude for choosing tolerances.
    pub meters_per_unit: f64,
    /// Unit label for display.
    pub unit: &'static str,
}

impl Default for Crs {
    fn default() -> Self {
        Crs::wgs84()
    }
}

impl Crs {
    pub fn wgs84() -> Self {
        Self {
            code: "EPSG:4326".into(),
            name: "WGS 84".into(),
            kind: CrsKind::Geographic,
            meters_per_unit: DEGREE_IN_METERS,
            unit: "degrees",
        }
    }

    pub fn web_mercator() -> Self {
        Self {
            code: "EPSG:3857".into(),
            name: "WGS 84 / Pseudo-Mercator".into(),
            kind: CrsKind::Projected,
            meters_per_unit: 1.0,
            unit: "m",
        }
    }

    pub fn utm(zone: u8, north: bool) -> Self {
        let epsg = if north { 32600 } else { 32700 } + zone as u32;
        Self {
            code: format!("EPSG:{epsg}"),
            name: format!("WGS 84 / UTM zone {zone}{}", if north { 'N' } else { 'S' }),
            kind: CrsKind::Projected,
            meters_per_unit: 1.0,
            unit: "m",
        }
    }

    pub fn is_geographic(&self) -> bool {
        self.kind == CrsKind::Geographic
    }

    /// Numeric EPSG code, when the CRS is identified by one.
    pub fn epsg(&self) -> Option<u32> {
        let rest = self.code.strip_prefix("EPSG:")?;
        rest.parse().ok()
    }

    /// The UTM zone this CRS *is*, if it is one of the WGS 84 UTM codes.
    pub fn utm_zone(&self) -> Option<(u8, bool)> {
        let epsg = self.epsg()?;
        match epsg {
            32601..=32660 => Some(((epsg - 32600) as u8, true)),
            32701..=32760 => Some(((epsg - 32700) as u8, false)),
            _ => None,
        }
    }

    /// Convert a position in this CRS to longitude/latitude, where GeoverseGIS can
    /// do so without calling GDAL.
    ///
    /// Returns `None` for CRSs outside the small set handled natively; the
    /// caller then simply omits the lat/lon readout rather than showing a
    /// wrong one.
    pub fn to_lon_lat(&self, p: MapPos) -> Option<(f64, f64)> {
        match self.epsg() {
            Some(4326) => Some((p.x, p.y)),
            Some(3857) | Some(900913) | Some(3785) => {
                Some(transform::web_mercator_inverse(p.x, p.y))
            }
            _ => {
                let (zone, north) = self.utm_zone()?;
                Some(transform::tm_inverse(
                    p.x,
                    p.y,
                    transform::TmParams::utm(zone, north),
                ))
            }
        }
    }

    /// Inverse of [`Crs::to_lon_lat`].
    pub fn from_lon_lat(&self, lon: f64, lat: f64) -> Option<MapPos> {
        match self.epsg() {
            Some(4326) => Some(MapPos::new(lon, lat)),
            Some(3857) | Some(900913) | Some(3785) => {
                Some(transform::web_mercator_forward(lon, lat))
            }
            _ => {
                let (zone, north) = self.utm_zone()?;
                Some(transform::tm_forward(
                    lon,
                    lat,
                    transform::TmParams::utm(zone, north),
                ))
            }
        }
    }
}

/// Mean length of one degree of latitude on WGS 84, in metres.
pub const DEGREE_IN_METERS: f64 = 111_319.49;

/// Why a CRS string was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrsError {
    Empty,
    /// The authority looks like a misspelling of EPSG.
    MisspelledAuthority(String),
    /// `EPSG:` with a non-numeric or out-of-range code.
    BadEpsgCode(String),
    /// Nothing recognisable at all.
    Unrecognised(String),
}

impl std::fmt::Display for CrsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CrsError::Empty => write!(f, "No CRS given"),
            CrsError::MisspelledAuthority(s) => {
                write!(
                    f,
                    "\"{s}\" looks like a misspelling of EPSG — try EPSG:4326"
                )
            }
            CrsError::BadEpsgCode(s) => write!(
                f,
                "\"{s}\" is not a valid EPSG code; expected digits, as in EPSG:32748"
            ),
            CrsError::Unrecognised(s) => write!(
                f,
                "\"{s}\" is not a CRS GeoverseGIS can check. Use an EPSG code, a +proj= string, \
                 a WKT definition, or the path to a .prj file"
            ),
        }
    }
}

impl std::error::Error for CrsError {}

/// Parse and classify a CRS string.
///
/// Accepts the forms GDAL accepts — `EPSG:xxxx`, `urn:ogc:def:crs:EPSG::xxxx`,
/// a bare numeric code, a PROJ string, WKT, or a filesystem path — and
/// rejects the near-misses early with an actionable message.
pub fn parse(input: &str) -> Result<Crs, CrsError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(CrsError::Empty);
    }
    let upper = raw.to_ascii_uppercase();

    // urn:ogc:def:crs:EPSG::4326
    if let Some(tail) = upper.strip_prefix("URN:OGC:DEF:CRS:EPSG:") {
        let digits: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
        return epsg_from_str(&digits, raw);
    }

    // EPSG:4326 and the usual finger-slips.
    if let Some((authority, code)) = upper.split_once(':') {
        match authority {
            "EPSG" => return epsg_from_str(code.trim(), raw),
            // Only flag transpositions of the letters in EPSG, not every
            // four-letter authority: ESRI, IAU and OGC are all real.
            "EPGS" | "ESPG" | "EPSG " | "EPS" | "SRID" => {
                return Err(CrsError::MisspelledAuthority(raw.to_string()))
            }
            "ESRI" | "IAU" | "IAU2000" | "IGNF" | "OGC" | "NKG" | "PROJ" => {
                return Ok(Crs {
                    code: raw.to_string(),
                    name: raw.to_string(),
                    kind: CrsKind::Unknown,
                    meters_per_unit: 1.0,
                    unit: "unknown",
                })
            }
            _ => {}
        }
    }

    // A bare number is almost always an EPSG code.
    if raw.chars().all(|c| c.is_ascii_digit()) {
        return epsg_from_str(raw, raw);
    }

    // PROJ pipeline or proj-string.
    if raw.starts_with("+proj=") || raw.starts_with("+init=") {
        let geographic = raw.contains("+proj=longlat") || raw.contains("+proj=latlong");
        return Ok(Crs {
            code: raw.to_string(),
            name: "PROJ string".into(),
            kind: if geographic {
                CrsKind::Geographic
            } else {
                CrsKind::Projected
            },
            meters_per_unit: if geographic { DEGREE_IN_METERS } else { 1.0 },
            unit: if geographic { "degrees" } else { "m" },
        });
    }

    // WKT 1 or WKT 2.
    const WKT_HEADS: [&str; 7] = [
        "PROJCS",
        "GEOGCS",
        "PROJCRS",
        "GEOGCRS",
        "COMPD_CS",
        "COMPOUNDCRS",
        "BOUNDCRS",
    ];
    if WKT_HEADS.iter().any(|h| upper.starts_with(h)) {
        let geographic = upper.starts_with("GEOGCS") || upper.starts_with("GEOGCRS");
        return Ok(Crs {
            code: raw.to_string(),
            name: wkt_name(raw).unwrap_or_else(|| "WKT definition".into()),
            kind: if geographic {
                CrsKind::Geographic
            } else {
                CrsKind::Projected
            },
            meters_per_unit: if geographic { DEGREE_IN_METERS } else { 1.0 },
            unit: if geographic { "degrees" } else { "m" },
        });
    }

    // A .prj sidecar or any readable file GDAL can interpret.
    if raw.ends_with(".prj") || raw.ends_with(".wkt") || std::path::Path::new(raw).is_file() {
        return Ok(Crs {
            code: raw.to_string(),
            name: format!("Definition from {raw}"),
            kind: CrsKind::Unknown,
            meters_per_unit: 1.0,
            unit: "unknown",
        });
    }

    Err(CrsError::Unrecognised(raw.to_string()))
}

fn epsg_from_str(code: &str, original: &str) -> Result<Crs, CrsError> {
    let code = code.trim();
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(CrsError::BadEpsgCode(original.to_string()));
    }
    let n: u32 = code
        .parse()
        .map_err(|_| CrsError::BadEpsgCode(original.to_string()))?;
    if n == 0 || n > 1_000_000 {
        return Err(CrsError::BadEpsgCode(original.to_string()));
    }
    Ok(from_epsg(n))
}

/// Build a [`Crs`] from a numeric EPSG code, classifying it from the ranges
/// and the well-known table.
///
/// Codes outside the table are still accepted — GDAL has the full registry
/// and GeoverseGIS should not refuse a valid CRS just because it is not listed here
/// — but they are marked `Unknown`, which makes unit-sensitive tools ask for
/// confirmation instead of guessing.
pub fn from_epsg(code: u32) -> Crs {
    if let Some((name, kind, unit, mpu)) = well_known(code) {
        return Crs {
            code: format!("EPSG:{code}"),
            name: name.to_string(),
            kind,
            meters_per_unit: mpu,
            unit,
        };
    }
    // WGS 84 UTM.
    if let Some((zone, north)) = match code {
        32601..=32660 => Some(((code - 32600) as u8, true)),
        32701..=32760 => Some(((code - 32700) as u8, false)),
        _ => None,
    } {
        return Crs::utm(zone, north);
    }
    // Common projected ranges, used only to pick the unit; the name stays
    // generic because we have no registry.
    // Order matters: the geographic block sits inside the projected range,
    // so it must be matched first. Getting this backwards classifies every
    // unlisted geographic CRS as projected, and a buffer asked for "in
    // metres" is then silently applied in degrees.
    let kind = match code {
        4000..=4999 => CrsKind::Geographic,
        2000..=3999 | 5000..=32766 | 102_000..=103_999 => CrsKind::Projected,
        _ => CrsKind::Unknown,
    };
    let (unit, mpu) = match kind {
        CrsKind::Geographic => ("degrees", DEGREE_IN_METERS),
        CrsKind::Projected => ("m", 1.0),
        _ => ("unknown", 1.0),
    };
    Crs {
        code: format!("EPSG:{code}"),
        name: format!("EPSG:{code}"),
        kind,
        meters_per_unit: mpu,
        unit,
    }
}

/// The codes that come up constantly in practice, so the UI can name them.
fn well_known(code: u32) -> Option<(&'static str, CrsKind, &'static str, f64)> {
    use CrsKind::{Geocentric, Geographic, Projected};
    Some(match code {
        4326 => ("WGS 84", Geographic, "degrees", DEGREE_IN_METERS),
        4979 => ("WGS 84 (3D)", Geographic, "degrees", DEGREE_IN_METERS),
        4978 => ("WGS 84 (geocentric)", Geocentric, "m", 1.0),
        4258 => ("ETRS89", Geographic, "degrees", DEGREE_IN_METERS),
        4269 => ("NAD83", Geographic, "degrees", DEGREE_IN_METERS),
        4267 => ("NAD27", Geographic, "degrees", DEGREE_IN_METERS),
        4283 => ("GDA94", Geographic, "degrees", DEGREE_IN_METERS),
        7844 => ("GDA2020", Geographic, "degrees", DEGREE_IN_METERS),
        4319 => (
            "Regional geographic",
            Geographic,
            "degrees",
            DEGREE_IN_METERS,
        ),
        3857 => ("WGS 84 / Pseudo-Mercator", Projected, "m", 1.0),
        3395 => ("WGS 84 / World Mercator", Projected, "m", 1.0),
        6933 => ("WGS 84 / NSIDC EASE-Grid 2.0 Global", Projected, "m", 1.0),
        54009 => ("World Mollweide", Projected, "m", 1.0),
        54030 => ("World Robinson", Projected, "m", 1.0),
        3035 => ("ETRS89-extended / LAEA Europe", Projected, "m", 1.0),
        5070 | 5071 => ("NAD83 / Conus Albers", Projected, "m", 1.0),
        2163 => ("US National Atlas Equal Area", Projected, "m", 1.0),
        27700 => ("OSGB36 / British National Grid", Projected, "m", 1.0),
        2154 => ("RGF93 / Lambert-93", Projected, "m", 1.0),
        25832 => ("ETRS89 / UTM zone 32N", Projected, "m", 1.0),
        25833 => ("ETRS89 / UTM zone 33N", Projected, "m", 1.0),
        28992 => ("Amersfoort / RD New", Projected, "m", 1.0),
        3414 => ("SVY21 / Singapore TM", Projected, "m", 1.0),
        // Indonesia
        23830..=23845 => ("DGN95 / Indonesia TM-3", Projected, "m", 1.0),
        4238 => ("ID74", Geographic, "degrees", DEGREE_IN_METERS),
        // Japan
        6668 => ("JGD2011", Geographic, "degrees", DEGREE_IN_METERS),
        6669..=6687 => ("JGD2011 / Japan Plane Rectangular", Projected, "m", 1.0),
        // US survey feet show up in state plane data and ruin metric buffers
        // if assumed to be metres.
        2227..=2230 => (
            "NAD83 / California (ftUS)",
            Projected,
            "US survey ft",
            1200.0 / 3937.0,
        ),
        _ => return None,
    })
}

/// Pull the leading quoted name out of a WKT string.
fn wkt_name(wkt: &str) -> Option<String> {
    let start = wkt.find('"')? + 1;
    let rest = &wkt[start..];
    let end = rest.find('"')?;
    let name = rest[..end].trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// A metric CRS suitable for measuring near a given longitude/latitude.
///
/// Buffering, length and area are meaningless in degrees; this picks the UTM
/// zone containing the position so those operations have a defensible answer.
/// Beyond 84 degrees of latitude UTM is undefined, so the polar case falls
/// back to a world equal-area projection.
pub fn metric_crs_for(lon: f64, lat: f64) -> Crs {
    if lat.abs() > 84.0 {
        // NSIDC EASE-Grid 2.0 Global: equal-area, defined to the poles.
        return from_epsg(6933);
    }
    let zone = transform::utm_zone(lon, lat);
    Crs::utm(zone, lat >= 0.0)
}

/// The CRS codes offered in the project-CRS picker.
pub const COMMON_CRS: &[(&str, &str)] = &[
    ("EPSG:4326", "WGS 84 (lat/lon)"),
    ("EPSG:3857", "Pseudo-Mercator (web maps)"),
    ("EPSG:4258", "ETRS89 — GRS 80 ellipsoid"),
    ("EPSG:4269", "NAD83 — GRS 80 ellipsoid"),
    ("EPSG:4267", "NAD27 — Clarke 1866 ellipsoid"),
    ("EPSG:32748", "UTM 48S — Java, Sumatra"),
    ("EPSG:32749", "UTM 49S — Central Indonesia"),
    ("EPSG:32750", "UTM 50S — Borneo, Sulawesi"),
    ("EPSG:32652", "UTM 52N — N. Philippines, Japan"),
    ("EPSG:32653", "UTM 53N — Japan"),
    ("EPSG:3035", "LAEA Europe"),
    ("EPSG:5070", "Albers — contiguous USA"),
    ("EPSG:27700", "British National Grid"),
    ("EPSG:6933", "EASE-Grid 2.0 Global (equal area)"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_wgs84_utm_zones_round_trip() {
        for zone in 1..=60 {
            for north in [false, true] {
                let value = Crs::utm(zone, north);
                assert_eq!(parse(&value.code).unwrap(), value);
                assert_eq!(value.kind, CrsKind::Projected);
            }
        }
    }

    #[test]
    fn parses_epsg_forms() {
        for s in [
            "EPSG:4326",
            "epsg:4326",
            " EPSG:4326 ",
            "4326",
            "urn:ogc:def:crs:EPSG::4326",
        ] {
            let crs = parse(s).unwrap_or_else(|e| panic!("{s} rejected: {e}"));
            assert_eq!(crs.epsg(), Some(4326), "{s}");
            assert!(crs.is_geographic(), "{s}");
        }
    }

    #[test]
    fn rejects_the_classic_typo_with_a_useful_message() {
        let err = parse("EPGS:4326").unwrap_err();
        assert!(matches!(err, CrsError::MisspelledAuthority(_)));
        assert!(err.to_string().contains("EPSG:4326"));
        assert!(matches!(
            parse("ESPG:3857").unwrap_err(),
            CrsError::MisspelledAuthority(_)
        ));
    }

    #[test]
    fn rejects_bad_codes_and_empty_input() {
        assert_eq!(parse("").unwrap_err(), CrsError::Empty);
        assert_eq!(parse("   ").unwrap_err(), CrsError::Empty);
        assert!(matches!(
            parse("EPSG:abcd").unwrap_err(),
            CrsError::BadEpsgCode(_)
        ));
        assert!(matches!(
            parse("EPSG:").unwrap_err(),
            CrsError::BadEpsgCode(_)
        ));
        assert!(matches!(
            parse("EPSG:0").unwrap_err(),
            CrsError::BadEpsgCode(_)
        ));
        assert!(matches!(
            parse("not a crs").unwrap_err(),
            CrsError::Unrecognised(_)
        ));
    }

    #[test]
    fn accepts_other_real_authorities() {
        for s in ["ESRI:102008", "IAU:49900", "OGC:CRS84"] {
            assert!(parse(s).is_ok(), "{s} should be passed through to GDAL");
        }
    }

    #[test]
    fn parses_proj_and_wkt() {
        let p = parse("+proj=longlat +datum=WGS84 +no_defs").unwrap();
        assert!(p.is_geographic());
        let p = parse("+proj=utm +zone=48 +south +datum=WGS84").unwrap();
        assert_eq!(p.kind, CrsKind::Projected);

        let wkt = r#"PROJCS["WGS 84 / UTM zone 48S",GEOGCS["WGS 84"]]"#;
        let w = parse(wkt).unwrap();
        assert_eq!(w.kind, CrsKind::Projected);
        assert_eq!(w.name, "WGS 84 / UTM zone 48S");

        let gwkt = r#"GEOGCRS["WGS 84",DATUM[...]]"#;
        assert!(parse(gwkt).unwrap().is_geographic());
    }

    #[test]
    fn utm_codes_are_recognised_both_ways() {
        let s = from_epsg(32748);
        assert_eq!(s.utm_zone(), Some((48, false)));
        assert_eq!(s.name, "WGS 84 / UTM zone 48S");
        assert_eq!(s.meters_per_unit, 1.0);

        let n = from_epsg(32633);
        assert_eq!(n.utm_zone(), Some((33, true)));
        assert_eq!(n.name, "WGS 84 / UTM zone 33N");

        assert_eq!(from_epsg(4326).utm_zone(), None);
    }

    #[test]
    fn survey_feet_are_not_metres() {
        // Assuming metres here would make a 100-unit buffer 30 m too small.
        let ca = from_epsg(2227);
        assert!(ca.unit.contains("ft"));
        assert!((ca.meters_per_unit - 0.304_800_609_6).abs() < 1e-9);
    }

    #[test]
    fn unlisted_geographic_codes_are_not_mistaken_for_projected() {
        // SIRGAS 2000, SAD69 and others are geographic but are not in the
        // well-known table. Classifying them as projected turns a 100 metre
        // buffer into a 100 degree one.
        for code in [4674, 4618, 4612, 4230] {
            let c = from_epsg(code);
            assert_eq!(c.kind, CrsKind::Geographic, "EPSG:{code}");
            assert_eq!(c.unit, "degrees", "EPSG:{code}");
            assert!(c.meters_per_unit > 1000.0, "EPSG:{code}");
        }
        // Codes on either side of the geographic block stay projected.
        for code in [3395, 5070, 25832, 28992, 2056] {
            assert_eq!(from_epsg(code).kind, CrsKind::Projected, "EPSG:{code}");
        }
    }

    #[test]
    fn indonesian_datum_1974_keeps_its_name() {
        let c = from_epsg(4238);
        assert_eq!(c.name, "ID74");
        assert!(c.is_geographic());
    }

    #[test]
    fn unknown_codes_are_accepted_but_flagged() {
        let c = from_epsg(999_999);
        assert_eq!(c.code, "EPSG:999999");
        assert_eq!(c.kind, CrsKind::Unknown);
    }

    #[test]
    fn lon_lat_round_trips_for_natively_supported_crs() {
        let cases = [
            (Crs::wgs84(), 106.8456, -6.2088),
            (Crs::web_mercator(), 106.8456, -6.2088),
            (Crs::utm(48, false), 106.8456, -6.2088),
            (Crs::utm(33, true), 15.0, 45.0),
        ];
        for (crs, lon, lat) in cases {
            let p = crs.from_lon_lat(lon, lat).expect("forward");
            let (l2, b2) = crs.to_lon_lat(p).expect("inverse");
            assert!(
                (l2 - lon).abs() < 1e-7 && (b2 - lat).abs() < 1e-7,
                "{} round trip {lon},{lat} -> {l2},{b2}",
                crs.code
            );
        }
    }

    #[test]
    fn unsupported_crs_returns_none_rather_than_a_wrong_answer() {
        let c = from_epsg(27700);
        assert!(c.to_lon_lat(MapPos::new(500_000.0, 200_000.0)).is_none());
    }

    #[test]
    fn metric_crs_follows_the_position() {
        assert_eq!(metric_crs_for(106.8, -6.2).code, "EPSG:32748");
        assert_eq!(metric_crs_for(-74.0, 40.7).code, "EPSG:32618");
        // Above 84 N, UTM is undefined.
        assert_eq!(metric_crs_for(0.0, 88.0).code, "EPSG:6933");
        assert_eq!(metric_crs_for(0.0, -88.0).code, "EPSG:6933");
    }

    #[test]
    fn every_offered_crs_parses() {
        for (code, label) in COMMON_CRS {
            let crs = parse(code).unwrap_or_else(|e| panic!("{code} ({label}): {e}"));
            assert!(crs.epsg().is_some(), "{code}");
        }
    }
}
