use engine_terrain_gen::LatLon;
use std::f64::consts::PI;

// WGS84.
const A: f64 = 6378137.0;
const F: f64 = 1.0 / 298.257223563;

/// Ellipsoidal transverse Mercator: Krüger series to the third order of the flattening,
/// accurate to a millimetre within 3000 km of the central meridian.
#[derive(Clone, Copy)]
struct TransverseMercator {
    /// Central meridian in degrees.
    lon: f64,
    scale: f64,
}
const N: f64 = F / (2.0 - F);
const RADIUS: f64 = A / (1.0 + N) * (1.0 + N * N / 4.0 + N * N * N * N / 64.0);
const ALPHA: [f64; 3] = [
    N / 2.0 - 2.0 / 3.0 * N * N + 5.0 / 16.0 * N * N * N,
    13.0 / 48.0 * N * N - 3.0 / 5.0 * N * N * N,
    61.0 / 240.0 * N * N * N,
];
const BETA: [f64; 3] = [
    N / 2.0 - 2.0 / 3.0 * N * N + 37.0 / 96.0 * N * N * N,
    N * N / 48.0 + N * N * N / 15.0,
    17.0 / 480.0 * N * N * N,
];
const DELTA: [f64; 3] = [
    2.0 * N - 2.0 / 3.0 * N * N - 2.0 * N * N * N,
    7.0 / 3.0 * N * N - 8.0 / 5.0 * N * N * N,
    56.0 / 15.0 * N * N * N,
];
impl TransverseMercator {
    /// Easting and northing from the central meridian and the equator.
    fn forward(self, p: LatLon) -> [f64; 2] {
        let e = 2.0 * N.sqrt() / (1.0 + N);
        let sin = p.lat.to_radians().sin();
        let t = (sin.atanh() - e * (e * sin).atanh()).sinh();
        let lon = (p.lon - self.lon).to_radians();
        let xi = t.atan2(lon.cos());
        let eta = (lon.sin() / t.hypot(1.0)).atanh();
        let (mut x, mut y) = (eta, xi);
        for (j, a) in ALPHA.iter().enumerate() {
            let k = 2.0 * (j + 1) as f64;
            x += a * (k * xi).cos() * (k * eta).sinh();
            y += a * (k * xi).sin() * (k * eta).cosh();
        }
        [self.scale * RADIUS * x, self.scale * RADIUS * y]
    }
    /// The longitude is continuous around the central meridian and may leave ±180°.
    fn inverse(self, [x, y]: [f64; 2]) -> LatLon {
        let xi = y / (self.scale * RADIUS);
        let eta = x / (self.scale * RADIUS);
        let (mut u, mut v) = (xi, eta);
        for (j, b) in BETA.iter().enumerate() {
            let k = 2.0 * (j + 1) as f64;
            u -= b * (k * xi).sin() * (k * eta).cosh();
            v -= b * (k * xi).cos() * (k * eta).sinh();
        }
        let chi = (u.sin() / v.cosh()).asin();
        let mut lat = chi;
        for (j, d) in DELTA.iter().enumerate() {
            lat += d * (2.0 * (j + 1) as f64 * chi).sin();
        }
        LatLon {
            lat: lat.to_degrees(),
            lon: self.lon + v.sinh().atan2(u.cos()).to_degrees(),
        }
    }
}

/// Local metres of an area: X east, -Z north, zero at its center.
#[derive(Clone, Copy)]
pub(crate) struct Local {
    projection: TransverseMercator,
    northing: f64,
}
impl Local {
    pub fn new(center: LatLon) -> Self {
        let projection = TransverseMercator {
            lon: center.lon,
            scale: 1.0,
        };
        Self {
            projection,
            northing: projection.forward(center)[1],
        }
    }
    pub fn to_geographic(self, [x, z]: [f64; 2]) -> LatLon {
        self.projection.inverse([x, self.northing - z])
    }
    pub fn to_local(self, p: LatLon) -> [f64; 2] {
        let [x, y] = self.projection.forward(p);
        [x, self.northing - y]
    }
}

/// Coordinate systems of height files. ETRS89 and NAD83 are treated as WGS84.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Crs {
    Geographic,
    WebMercator,
    Utm { zone: u32, south: bool },
}
impl Crs {
    pub fn from_epsg(code: u32) -> Option<Self> {
        let north = |zone| Some(Self::Utm { zone, south: false });
        match code {
            4326 | 4258 | 4269 => Some(Self::Geographic),
            3857 => Some(Self::WebMercator),
            32601..=32660 => north(code - 32600),
            32701..=32760 => Some(Self::Utm {
                zone: code - 32700,
                south: true,
            }),
            25828..=25838 => north(code - 25800),
            26901..=26923 => north(code - 26900),
            _ => None,
        }
    }
    fn utm(zone: u32) -> TransverseMercator {
        TransverseMercator {
            lon: f64::from(zone) * 6.0 - 183.0,
            scale: 0.9996,
        }
    }
    pub fn project(self, p: LatLon) -> [f64; 2] {
        match self {
            Self::Geographic => [p.lon, p.lat],
            Self::WebMercator => [A * p.lon.to_radians(), A * p.lat.to_radians().sin().atanh()],
            Self::Utm { zone, south } => {
                let [x, y] = Self::utm(zone).forward(p);
                [x + 500_000.0, y + if south { 1e7 } else { 0.0 }]
            }
        }
    }
    pub fn unproject(self, [x, y]: [f64; 2]) -> LatLon {
        match self {
            Self::Geographic => LatLon { lat: y, lon: x },
            Self::WebMercator => LatLon {
                lat: (y / A).sinh().atan().to_degrees(),
                lon: (x / A).to_degrees(),
            },
            Self::Utm { zone, south } => {
                Self::utm(zone).inverse([x - 500_000.0, y - if south { 1e7 } else { 0.0 }])
            }
        }
    }
    /// Horizontal distance after which coordinates repeat.
    pub fn period(self) -> Option<f64> {
        match self {
            Self::Geographic => Some(360.0),
            Self::WebMercator => Some(2.0 * PI * A),
            Self::Utm { .. } => None,
        }
    }
}
