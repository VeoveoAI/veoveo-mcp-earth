//! The geometry the globe draws a shape with, in `f64` and then as `f32` offsets from the
//! shape's anchor along ECEF's axes, so a mesh placed at its anchor against the floating
//! origin is exact to centimetres across a thousand kilometres.
//!
//! A shape on the ground is drawn as columns: each triangle of its area, and each segment of
//! its lines, standing on the ellipsoid, which the globe stretches every frame from the
//! lowest to the highest point of the tiles it draws. The globe paints a
//! pixel of a column only where the tiles' surface seen there lies inside the column's
//! planes, so a column's planes, not its faces, decide what is painted. Every plane passes
//! through the Earth's centre, so an edge follows its great circle at any length.
use bevy::math::DVec3;

use crate::geo;

/// The heights a column is wound at, metres: any low below any high gives the same faces.
const WIND_LOW_M: f64 = 0.0;
const WIND_HIGH_M: f64 = 1_000.0;
/// The longest edge a shape is drawn with, metres: a straight chord of it sags 2 m below
/// its arc.
pub const MAX_EDGE_M: f64 = 10_000.0;
/// The most triangles a shape's areas are cut into, and the most parts its lines and rings
/// are: a shape too large to keep 10 km edges within them takes longer ones, so a country
/// draws in bounded memory.
pub const MAX_TRIANGLES: f64 = 40_000.0;
pub const MAX_PARTS: f64 = 20_000.0;
/// The farthest a shape's point lies from its middle, degrees: the projection that
/// triangulates an area keeps great circles straight within a hemisphere.
pub const MAX_SPREAD_DEG: f64 = 80.0;

/// Why a shape cannot be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShapeError {
    /// A ring of fewer than three distinct points, or a line of fewer than two.
    TooFew,
    /// A point farther than [`MAX_SPREAD_DEG`] from the shape's middle.
    Spread,
}

/// Columns of a shape on the ground: each vertex's foot on the ellipsoid from the anchor,
/// its unit direction up the ray from the Earth's centre with `w` 0 at the column's foot and
/// 1 at its top, how far and which way it is pushed out by a line's width, and each
/// column's three planes, `xyz` a unit normal and `w` its offset, a point `p` from the
/// anchor being inside when `normal · p + w ≥ 0`.
#[derive(Debug, Clone, Default)]
pub struct GroundMesh {
    pub positions: Vec<[f32; 3]>,
    pub ups: Vec<[f32; 4]>,
    pub outs: Vec<[f32; 3]>,
    pub planes: [Vec<[f32; 4]>; 3],
    pub indices: Vec<u32>,
}

impl GroundMesh {
    fn vertex(
        &mut self,
        anchor: DVec3,
        dir: DVec3,
        top: bool,
        out: DVec3,
        planes: &[[f32; 4]; 3],
    ) -> u32 {
        let index = self.positions.len() as u32;
        self.positions
            .push((radial(dir, 0.0) - anchor).as_vec3().to_array());
        let up = dir.as_vec3();
        self.ups
            .push([up.x, up.y, up.z, if top { 1.0 } else { 0.0 }]);
        self.outs.push(out.as_vec3().to_array());
        for (kept, plane) in self.planes.iter_mut().zip(planes) {
            kept.push(*plane);
        }
        index
    }

    /// The faces of a convex solid over `first..first + count`, each wound to face out from
    /// its middle, where `at` is each vertex's place with its push.
    fn faces(&mut self, first: u32, at: &[DVec3], faces: &[[usize; 3]]) {
        let middle = at.iter().copied().sum::<DVec3>() / at.len() as f64;
        for &[a, b, c] in faces {
            let normal = (at[b] - at[a]).cross(at[c] - at[a]);
            let outward = normal.dot(at[a] - middle) >= 0.0;
            let (b, c) = if outward { (b, c) } else { (c, b) };
            self.indices
                .extend([first + a as u32, first + b as u32, first + c as u32]);
        }
    }
}

/// The unit direction from the Earth's centre to a point of the surface.
pub fn direction(lat: f64, lon: f64) -> DVec3 {
    geo::ecef(lat, lon, 0.0).normalize()
}

/// The point `height` metres above the ellipsoid along the ray from the Earth's centre in
/// unit direction `dir`. Columns stand on these rays, so their sides lie in planes through
/// the centre.
pub fn radial(dir: DVec3, height: f64) -> DVec3 {
    let a2 = geo::A * geo::A;
    let b2 = geo::B * geo::B;
    let surface = 1.0 / ((dir.x * dir.x + dir.y * dir.y) / a2 + dir.z * dir.z / b2).sqrt();
    dir * (surface + height)
}

/// A plane through the Earth's centre with unit `normal`, as seen from `anchor`.
fn plane(normal: DVec3, anchor: DVec3) -> [f32; 4] {
    [
        normal.x as f32,
        normal.y as f32,
        normal.z as f32,
        normal.dot(anchor) as f32,
    ]
}

/// The gnomonic projection about a shape's middle: great circles are straight lines in it,
/// so triangles cut in it have great-circle edges.
#[derive(Debug, Clone, Copy)]
pub struct Gnomonic {
    centre: DVec3,
    east: DVec3,
    north: DVec3,
}

impl Gnomonic {
    /// The projection about the mean of `dirs`, if every one lies within
    /// [`MAX_SPREAD_DEG`] of it.
    pub fn about(dirs: impl Iterator<Item = DVec3> + Clone) -> Result<Self, ShapeError> {
        let centre = dirs.clone().sum::<DVec3>().normalize_or_zero();
        if centre == DVec3::ZERO {
            return Err(ShapeError::Spread);
        }
        let least = MAX_SPREAD_DEG.to_radians().cos();
        if dirs.into_iter().any(|dir| dir.dot(centre) < least) {
            return Err(ShapeError::Spread);
        }
        let pole = if centre.z.abs() < 0.9 {
            DVec3::Z
        } else {
            DVec3::X
        };
        let east = pole.cross(centre).normalize();
        let north = centre.cross(east);
        Ok(Self {
            centre,
            east,
            north,
        })
    }

    pub fn project(&self, dir: DVec3) -> [f64; 2] {
        let along = dir.dot(self.centre);
        [dir.dot(self.east) / along, dir.dot(self.north) / along]
    }

    pub fn unproject(&self, [u, v]: [f64; 2]) -> DVec3 {
        (self.centre + self.east * u + self.north * v).normalize()
    }
}

/// The angle between two unit directions, radians.
fn angle(a: DVec3, b: DVec3) -> f64 {
    a.cross(b).length().atan2(a.dot(b))
}

/// How many parts an arc of `radians` is cut into so none is longer than `edge` radians.
fn parts(radians: f64, edge: f64) -> usize {
    ((radians / edge).ceil() as usize).max(1)
}

/// The longest edge, radians, a shape of `area` steradians and `length` radians of lines
/// and rings is drawn with: [`MAX_EDGE_M`], or longer when that would cut it into more than
/// [`MAX_TRIANGLES`] triangles or [`MAX_PARTS`] parts.
pub fn edge_for(area: f64, length: f64) -> f64 {
    // Halving across the longest edge leaves triangles of about an eighth of the square of
    // the edge it stops at.
    (MAX_EDGE_M / geo::A)
        .max((8.0 * area / MAX_TRIANGLES).sqrt())
        .max(length / MAX_PARTS)
}

/// How far, metres, a straight chord of `edge` radians sags below its arc.
pub fn sag_m(edge: f64) -> f64 {
    let chord = edge * geo::A;
    chord * chord / (8.0 * geo::A)
}

/// The area, steradians, a triangle of unit directions spans on the unit sphere.
fn spherical_area([a, b, c]: [DVec3; 3]) -> f64 {
    let triple = a.dot(b.cross(c)).abs();
    2.0 * triple.atan2(1.0 + a.dot(b) + b.dot(c) + c.dot(a))
}

/// A corner in the gnomonic projection: where, and its altitude.
type Flat = ([f64; 2], f64);

/// An area's rings as triangles of their corners, uncut.
fn earcut_triangles(rings: &[Vec<Corner>]) -> Result<(Gnomonic, Vec<[Flat; 3]>), ShapeError> {
    let Some(outer) = rings.first() else {
        return Err(ShapeError::TooFew);
    };
    if rings.iter().any(|ring| ring.len() < 3) {
        return Err(ShapeError::TooFew);
    }
    let projection = Gnomonic::about(outer.iter().map(|corner| corner.0))?;
    let mut flat = Vec::new();
    let mut altitudes = Vec::new();
    let mut holes = Vec::new();
    for (index, ring) in rings.iter().enumerate() {
        if index > 0 {
            holes.push(flat.len() as u32);
        }
        for &(dir, alt) in ring {
            if dir.dot(projection.centre) <= 0.0 {
                return Err(ShapeError::Spread);
            }
            flat.push(projection.project(dir));
            altitudes.push(alt);
        }
    }
    let mut indices: Vec<u32> = Vec::new();
    earcut::Earcut::new().earcut(flat.iter().copied(), &holes, &mut indices);
    let triangles = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|triangle| {
            [0, 1, 2].map(|k| (flat[triangle[k] as usize], altitudes[triangle[k] as usize]))
        })
        .collect();
    Ok((projection, triangles))
}

/// The area, steradians, an area's rings enclose.
pub fn area_of(rings: &[Vec<Corner>]) -> Result<f64, ShapeError> {
    let (projection, triangles) = earcut_triangles(rings)?;
    Ok(triangles
        .iter()
        .map(|triangle| spherical_area(triangle.map(|(at, _)| projection.unproject(at))))
        .sum())
}

/// A corner of an area or a point of a line: a unit direction from the Earth's centre and an
/// altitude, metres above the ellipsoid.
pub type Corner = (DVec3, f64);

/// The triangles of an area: its outline, then its holes, each a list of corners without
/// the closing repeat. Each triangle is halved across its longest edge until no edge is
/// longer than `edge` radians, its corners' altitudes spread evenly over its parts; the
/// halving is done in the gnomonic projection, so every edge stays a great circle.
pub fn triangles(rings: &[Vec<Corner>], edge: f64) -> Result<Vec<[Corner; 3]>, ShapeError> {
    let (projection, flat) = earcut_triangles(rings)?;
    let length = |a: [f64; 2], b: [f64; 2]| angle(projection.unproject(a), projection.unproject(b));
    let mut out = Vec::new();
    let mut pending: Vec<[Flat; 3]> = flat;
    while let Some(triangle) = pending.pop() {
        let lengths = [0, 1, 2].map(|k| length(triangle[k].0, triangle[(k + 1) % 3].0));
        let (longest, &most) = lengths
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap_or((0, &0.0));
        if most <= edge {
            out.push(triangle.map(|(at, alt)| (projection.unproject(at), alt)));
            continue;
        }
        let (a, b, c) = (
            triangle[longest],
            triangle[(longest + 1) % 3],
            triangle[(longest + 2) % 3],
        );
        let middle = (
            [(a.0[0] + b.0[0]) / 2.0, (a.0[1] + b.0[1]) / 2.0],
            (a.1 + b.1) / 2.0,
        );
        pending.push([a, middle, c]);
        pending.push([middle, b, c]);
    }
    Ok(out)
}

/// The great circle from `a` to `b` cut into parts of at most `edge` radians: the points
/// from `a` to `b`, both included.
pub fn arc(a: DVec3, b: DVec3, edge: f64) -> Vec<DVec3> {
    let total = angle(a, b);
    let n = parts(total, edge);
    if total < 1e-12 {
        return vec![a, b];
    }
    let axis = a.cross(b).normalize();
    let toward = axis.cross(a);
    (0..=n)
        .map(|k| {
            let theta = total * k as f64 / n as f64;
            a * theta.cos() + toward * theta.sin()
        })
        .collect()
}

/// A triangle of an area on the ground, as a column from the anchor.
pub fn ground_triangle(mesh: &mut GroundMesh, anchor: DVec3, [a, b, c]: [DVec3; 3]) {
    let edge = |from: DVec3, to: DVec3, other: DVec3| {
        let normal = from.cross(to).normalize();
        let normal = if normal.dot(other) < 0.0 {
            -normal
        } else {
            normal
        };
        plane(normal, anchor)
    };
    let planes = [edge(a, b, c), edge(b, c, a), edge(c, a, b)];
    let mut at = Vec::with_capacity(6);
    let first = mesh.positions.len() as u32;
    for dir in [a, b, c] {
        for (top, height) in [(false, WIND_LOW_M), (true, WIND_HIGH_M)] {
            mesh.vertex(anchor, dir, top, DVec3::ZERO, &planes);
            at.push(radial(dir, height) - anchor);
        }
    }
    // Low and high at a are 0 and 1, at b 2 and 3, at c 4 and 5.
    mesh.faces(
        first,
        &at,
        &[
            [0, 2, 4],
            [1, 3, 5],
            [0, 2, 3],
            [0, 3, 1],
            [2, 4, 5],
            [2, 5, 3],
            [4, 0, 1],
            [4, 1, 5],
        ],
    );
}

/// A segment of a line on the ground, as a box about its great circle from the anchor,
/// which the globe widens by the line's width at each vertex's distance. Its planes are the
/// great circle's and the two ends'.
pub fn ground_segment(mesh: &mut GroundMesh, anchor: DVec3, a: DVec3, b: DVec3) {
    let normal = a.cross(b).normalize_or_zero();
    if normal == DVec3::ZERO {
        return;
    }
    // Along the segment: at `a` toward `b`, and at `b` onward past it.
    let toward_b = normal.cross(a).normalize();
    let past_b = normal.cross(b).normalize();
    let planes = [
        plane(normal, anchor),
        plane(toward_b, anchor),
        plane(-past_b, anchor),
    ];
    let first = mesh.positions.len() as u32;
    // Wound with every vertex pushed a metre out, the box a line of any width is.
    let mut pushed = Vec::with_capacity(8);
    for (dir, along) in [(a, -toward_b), (b, past_b)] {
        for (top, height) in [(false, WIND_LOW_M), (true, WIND_HIGH_M)] {
            for side in [-1.0, 1.0] {
                let out = normal * side + along;
                mesh.vertex(anchor, dir, top, out, &planes);
                pushed.push(radial(dir, height) - anchor + out);
            }
        }
    }
    // At a: low −, low +, high −, high + are 0 to 3; at b, 4 to 7.
    mesh.faces(
        first,
        &pushed,
        &[
            [0, 1, 3],
            [0, 3, 2],
            [4, 5, 7],
            [4, 7, 6],
            [0, 4, 6],
            [0, 6, 2],
            [1, 5, 7],
            [1, 7, 3],
            [0, 1, 5],
            [0, 5, 4],
            [2, 3, 7],
            [2, 7, 6],
        ],
    );
}

/// A line on the ground through `points`, unit directions, as boxes from the anchor, cut
/// into parts of at most `edge` radians.
pub fn ground_line(mesh: &mut GroundMesh, anchor: DVec3, points: &[DVec3], edge: f64) {
    for pair in points.windows(2) {
        let cut = arc(pair[0], pair[1], edge);
        for part in cut.windows(2) {
            ground_segment(mesh, anchor, part[0], part[1]);
        }
    }
}

/// The ECEF point `alt` metres above the ellipsoid, along its normal, at the surface point in
/// unit direction `dir`.
pub fn at_altitude(dir: DVec3, alt: f64) -> DVec3 {
    let (lat, lon, _) = geo::geodetic(radial(dir, 0.0));
    geo::ecef(lat, lon, alt)
}

/// Lines a fixed width on screen: each part a quad whose four vertices hold their own end and
/// the part's other end, from the anchor, and which side (−1 or 1) and which end (−1 the
/// start, 1 the end) of the part they are. The globe pushes each vertex out on the screen.
#[derive(Debug, Clone, Default)]
pub struct LineMesh {
    pub positions: Vec<[f32; 3]>,
    pub others: Vec<[f32; 3]>,
    pub corners: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

impl LineMesh {
    /// The part from `a` to `b`, ECEF.
    pub fn part(&mut self, anchor: DVec3, a: DVec3, b: DVec3) {
        if (b - a).length() < 1e-6 {
            return;
        }
        let (a, b) = (
            (a - anchor).as_vec3().to_array(),
            (b - anchor).as_vec3().to_array(),
        );
        let first = self.positions.len() as u32;
        for (this, other, end) in [(a, b, -1.0), (b, a, 1.0)] {
            for side in [-1.0, 1.0] {
                self.positions.push(this);
                self.others.push(other);
                self.corners.push([side, end]);
            }
        }
        // Start −, start +, end −, end + are 0 to 3.
        self.indices.extend([0, 1, 3, 0, 3, 2].map(|k| first + k));
    }

    /// A line through `points`, each edge cut along its great circle into parts of at most
    /// `edge` radians, its altitude changing evenly along it.
    pub fn line(&mut self, anchor: DVec3, points: &[Corner], edge: f64) {
        for pair in points.windows(2) {
            let ((a, a_alt), (b, b_alt)) = (pair[0], pair[1]);
            let cut = arc(a, b, edge);
            let last = (cut.len() - 1).max(1) as f64;
            let at: Vec<DVec3> = cut
                .iter()
                .enumerate()
                .map(|(k, dir)| at_altitude(*dir, a_alt + (b_alt - a_alt) * k as f64 / last))
                .collect();
            for part in at.windows(2) {
                self.part(anchor, part[0], part[1]);
            }
        }
    }
}

/// Surfaces a shape fills: positions from the anchor, each with its local up, and triangles.
#[derive(Debug, Clone, Default)]
pub struct FillMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl FillMesh {
    fn vertex(&mut self, anchor: DVec3, point: DVec3, dir: DVec3) -> u32 {
        let index = self.positions.len() as u32;
        self.positions.push((point - anchor).as_vec3().to_array());
        self.normals.push(dir.as_vec3().to_array());
        index
    }

    /// The triangles of an area at their corners' altitudes.
    pub fn area(&mut self, anchor: DVec3, triangles: &[[Corner; 3]]) {
        for triangle in triangles {
            for (dir, alt) in triangle {
                let index = self.vertex(anchor, at_altitude(*dir, *alt), *dir);
                self.indices.push(index);
            }
        }
    }

    /// The wall along a ring, closed, from `floor` to `ceiling`, each edge cut along its
    /// great circle into parts of at most `edge` radians.
    pub fn wall(&mut self, anchor: DVec3, ring: &[DVec3], floor: f64, ceiling: f64, edge: f64) {
        for k in 0..ring.len() {
            let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
            for part in arc(a, b, edge).windows(2) {
                let (p, q) = (part[0], part[1]);
                let corners = [
                    self.vertex(anchor, at_altitude(p, floor), p),
                    self.vertex(anchor, at_altitude(q, floor), q),
                    self.vertex(anchor, at_altitude(q, ceiling), q),
                    self.vertex(anchor, at_altitude(p, ceiling), p),
                ];
                self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| corners[i]));
            }
        }
    }
}

/// The points `radius` metres from a centre along great circles, without the closing
/// repeat: at least 64, and no edge longer than [`MAX_EDGE_M`].
pub fn circle(lat: f64, lon: f64, radius: f64) -> Vec<(f64, f64)> {
    let around = std::f64::consts::TAU * radius;
    let n = ((around / MAX_EDGE_M).ceil() as usize).max(64);
    (0..n)
        .map(|k| earth_scene::geo::destination(lat, lon, k as f64 * 360.0 / n as f64, radius))
        .collect()
}

/// Where a shape's dot and label are: its first position, at an altitude, or on the surface
/// beneath it when `alt` is `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapePoint {
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
}

/// Where a shape lies on the Earth: the unit direction of its middle from the Earth's
/// centre, and the angle, radians, within which every point of it lies.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Footprint {
    pub centre: DVec3,
    pub reach: f64,
}

impl Footprint {
    /// Whether a cap about `dir`, `radius` radians wide, reaches into it.
    pub fn meets(&self, dir: DVec3, radius: f64) -> bool {
        angle(self.centre, dir) <= self.reach + radius
    }
}

/// The footprint of a shape's positions, a circle's reaching its radius.
pub fn footprint(shape: &earth_scene::Shape) -> Footprint {
    let dirs: Vec<DVec3> = shape
        .geometry
        .positions()
        .iter()
        .map(|position| direction(position.lat, position.lon))
        .collect();
    let centre = dirs.iter().copied().sum::<DVec3>().normalize_or_zero();
    let reach = dirs
        .iter()
        .map(|dir| angle(centre, *dir))
        .fold(0.0, f64::max);
    let circle = match shape.geometry {
        earth_scene::Geometry::Circle { radius, .. } => radius / earth_scene::geo::MEAN_RADIUS_M,
        _ => 0.0,
    };
    // A milliradian beyond, about 6 km: a line's width and the ellipsoid's departure from
    // the sphere the angles are measured on.
    Footprint {
        centre,
        reach: reach + circle + 1e-3,
    }
}

/// Everything a shape is drawn with, from its anchor: its first position on the ellipsoid.
#[derive(Debug, Clone, Default)]
pub struct ShapeMeshes {
    pub anchor: DVec3,
    pub footprint: Footprint,
    /// How far, metres, its longest chords sag below their arcs: a ground shape's columns
    /// reach that much above the tiles.
    pub sag_m: f64,
    pub fill: FillMesh,
    pub lines: LineMesh,
    pub ground_fill: GroundMesh,
    pub ground_lines: GroundMesh,
}

/// A ring's corners without its closing repeat.
fn open(
    ring: &[earth_scene::Position],
    alt: impl Fn(&earth_scene::Position) -> f64,
) -> Vec<Corner> {
    let mut corners: Vec<Corner> = ring
        .iter()
        .map(|position| (direction(position.lat, position.lon), alt(position)))
        .collect();
    if corners.len() > 1 && corners.first().map(|c| c.0) == corners.last().map(|c| c.0) {
        corners.pop();
    }
    corners
}

/// The meshes of a shape, and its point.
pub fn build(shape: &earth_scene::Shape) -> Result<(ShapeMeshes, ShapePoint), ShapeError> {
    use earth_scene::{AltitudeMode, Geometry};
    let ground = shape.altitude_mode == AltitudeMode::ClampToGround;
    let first = shape.geometry.first();
    let mut meshes = ShapeMeshes {
        anchor: geo::ecef(first.lat, first.lon, 0.0),
        footprint: footprint(shape),
        ..ShapeMeshes::default()
    };
    let point = ShapePoint {
        lat: first.lat,
        lon: first.lon,
        alt: match shape.volume {
            Some((floor, _)) => Some(floor),
            None if ground => None,
            None => Some(first.alt.unwrap_or(0.0)),
        },
    };
    let altitude = |position: &earth_scene::Position| position.alt.unwrap_or(0.0);
    let lines: Vec<Vec<Corner>> = match &shape.geometry {
        Geometry::LineString(line) => vec![open_line(line, altitude)],
        Geometry::MultiLineString(lines) => lines.iter().map(|l| open_line(l, altitude)).collect(),
        _ => Vec::new(),
    };
    let areas: Vec<Vec<Vec<Corner>>> = match &shape.geometry {
        Geometry::Polygon(rings) => vec![rings.iter().map(|r| open(r, altitude)).collect()],
        Geometry::MultiPolygon(polygons) => polygons
            .iter()
            .map(|rings| rings.iter().map(|r| open(r, altitude)).collect())
            .collect(),
        Geometry::Circle { center, radius } => {
            let alt = altitude(center);
            vec![vec![
                circle(center.lat, center.lon, *radius)
                    .into_iter()
                    .map(|(lat, lon)| (direction(lat, lon), alt))
                    .collect(),
            ]]
        }
        _ => Vec::new(),
    };
    let anchor = meshes.anchor;
    // One edge length for the whole shape, from its size.
    let length_of = |points: &[Corner], closed: bool| -> f64 {
        let open: f64 = points
            .windows(2)
            .map(|pair| angle(pair[0].0, pair[1].0))
            .sum();
        match (closed, points.first(), points.last()) {
            (true, Some(first), Some(last)) => open + angle(last.0, first.0),
            _ => open,
        }
    };
    let mut area = 0.0;
    let mut length: f64 = lines.iter().map(|line| length_of(line, false)).sum();
    for rings in &areas {
        area += area_of(rings)?;
        length += rings.iter().map(|ring| length_of(ring, true)).sum::<f64>();
    }
    let edge = edge_for(area, length);
    meshes.sag_m = sag_m(edge);
    for line in &lines {
        if ground {
            let dirs: Vec<DVec3> = line.iter().map(|corner| corner.0).collect();
            ground_line(&mut meshes.ground_lines, anchor, &dirs, edge);
        } else {
            meshes.lines.line(anchor, line, edge);
        }
    }
    for rings in &areas {
        let closed = |ring: &Vec<Corner>, alt: Option<f64>| -> Vec<Corner> {
            let mut closed: Vec<Corner> = ring
                .iter()
                .map(|&(dir, a)| (dir, alt.unwrap_or(a)))
                .collect();
            closed.push(closed[0]);
            closed
        };
        match (ground, shape.volume) {
            (true, _) => {
                for triangle in triangles(rings, edge)? {
                    ground_triangle(&mut meshes.ground_fill, anchor, triangle.map(|c| c.0));
                }
                for ring in rings {
                    let dirs: Vec<DVec3> = closed(ring, None).iter().map(|c| c.0).collect();
                    ground_line(&mut meshes.ground_lines, anchor, &dirs, edge);
                }
            }
            (false, Some((floor, ceiling))) => {
                for height in [floor, ceiling] {
                    let level: Vec<Vec<Corner>> = rings
                        .iter()
                        .map(|ring| ring.iter().map(|&(dir, _)| (dir, height)).collect())
                        .collect();
                    meshes.fill.area(anchor, &triangles(&level, edge)?);
                }
                for ring in rings {
                    let dirs: Vec<DVec3> = ring.iter().map(|c| c.0).collect();
                    meshes.fill.wall(anchor, &dirs, floor, ceiling, edge);
                    for height in [floor, ceiling] {
                        meshes.lines.line(anchor, &closed(ring, Some(height)), edge);
                    }
                }
            }
            (false, None) => {
                meshes.fill.area(anchor, &triangles(rings, edge)?);
                for ring in rings {
                    meshes.lines.line(anchor, &closed(ring, None), edge);
                }
            }
        }
    }
    Ok((meshes, point))
}

/// A line's points as corners.
fn open_line(
    line: &[earth_scene::Position],
    alt: impl Fn(&earth_scene::Position) -> f64,
) -> Vec<Corner> {
    line.iter()
        .map(|position| (direction(position.lat, position.lon), alt(position)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_country_on_the_ground_draws_in_bounded_parts_with_columns_tall_enough() {
        let text =
            include_str!("../../earth-scene/tests/data/countries-fiji-russia-sweden.geojson");
        let countries: serde_json::Value = serde_json::from_str(text).unwrap();
        for feature in countries["features"].as_array().unwrap() {
            let mut geometry = feature["geometry"].clone();
            geometry["altitudeMode"] = serde_json::Value::from("clampToGround");
            let shape = earth_scene::Shape::read(&geometry).unwrap();
            let started = std::time::Instant::now();
            let (meshes, _) = build(&shape).unwrap();
            let columns = meshes.ground_fill.positions.len() / 6;
            let boxes = meshes.ground_lines.positions.len() / 8;
            let name = &feature["properties"]["ADMIN"];
            assert!(
                columns as f64 <= 2.0 * MAX_TRIANGLES,
                "{name}: {columns} columns"
            );
            assert!(boxes as f64 <= 2.0 * MAX_PARTS, "{name}: {boxes} boxes");
            assert!(
                started.elapsed().as_secs_f64() < 5.0,
                "{name}: {:?}",
                started.elapsed()
            );
            // Longer edges than 10 km only where the shape is too large for them, and its
            // columns reach as far above the tiles as its chords sag.
            assert!(meshes.sag_m >= sag_m(MAX_EDGE_M / geo::A) - 1e-9, "{name}");
            eprintln!(
                "{name}: {columns} columns, {boxes} boxes, chords sag {:.0} m",
                meshes.sag_m
            );
        }
        // A county keeps its 10 km edges.
        let county = include_str!("../../earth-scene/tests/data/stockholm-county.geojson");
        let county: serde_json::Value = serde_json::from_str(county).unwrap();
        let mut geometry = county["features"][0]["geometry"].clone();
        geometry["altitudeMode"] = serde_json::Value::from("clampToGround");
        let (meshes, _) = build(&earth_scene::Shape::read(&geometry).unwrap()).unwrap();
        assert!((meshes.sag_m - sag_m(MAX_EDGE_M / geo::A)).abs() < 1e-9);
    }

    #[test]
    fn halving_keeps_every_edge_within_its_length_and_the_area_whole() {
        let ring: Vec<Corner> = [(59.0, 11.0), (59.0, 24.0), (69.0, 24.0), (69.0, 11.0)]
            .iter()
            .map(|&(lat, lon)| (direction(lat, lon), 0.0))
            .collect();
        let rings = vec![ring];
        let whole = area_of(&rings).unwrap();
        for edge_km in [10.0, 50.0, 200.0] {
            let edge = edge_km * 1000.0 / geo::A;
            let cut = triangles(&rings, edge).unwrap();
            for [a, b, c] in &cut {
                for (p, q) in [(a, b), (b, c), (c, a)] {
                    assert!(angle(p.0, q.0) <= edge * 1.0001, "{edge_km} km");
                }
            }
            let sum: f64 = cut.iter().map(|t| spherical_area(t.map(|c| c.0))).sum();
            assert!(
                (sum - whole).abs() / whole < 1e-3,
                "{edge_km} km: {sum} of {whole}"
            );
        }
    }

    #[test]
    fn a_footprint_holds_its_shape_and_meets_only_caps_that_reach_it() {
        let text = include_str!("../../earth-scene/tests/data/stockholm-county.geojson");
        let county: serde_json::Value = serde_json::from_str(text).unwrap();
        let mut geometry = county["features"][0]["geometry"].clone();
        geometry["altitudeMode"] = serde_json::Value::from("clampToGround");
        let shape = earth_scene::Shape::read(&geometry).unwrap();
        let print = footprint(&shape);
        for position in shape.geometry.positions() {
            assert!(print.meets(direction(position.lat, position.lon), 0.0));
        }
        // Gothenburg's tiles are 400 km away; a tile over Uppsala's edge of the county is not.
        assert!(!print.meets(direction(57.7089, 11.9746), 0.01));
        assert!(print.meets(direction(59.80, 17.70), 0.0));
        assert!(
            print.reach < 1.2_f64.to_radians(),
            "{}",
            print.reach.to_degrees()
        );
    }

    fn side(plane: [f32; 4], local: DVec3) -> f64 {
        f64::from(plane[0]) * local.x
            + f64::from(plane[1]) * local.y
            + f64::from(plane[2]) * local.z
            + f64::from(plane[3])
    }

    fn inside(planes: &[[f32; 4]; 3], local: DVec3) -> bool {
        planes.iter().all(|p| side(*p, local) >= 0.0)
    }

    fn corners(points: &[(f64, f64)]) -> Vec<Corner> {
        points
            .iter()
            .map(|&(lat, lon)| (direction(lat, lon), 0.0))
            .collect()
    }

    #[test]
    fn a_column_holds_the_ground_inside_its_triangle_and_not_outside() {
        let (a, b, c) = (
            direction(59.30, 18.00),
            direction(59.30, 18.10),
            direction(59.36, 18.05),
        );
        let anchor = geo::ecef(59.30, 18.00, 0.0);
        let mut mesh = GroundMesh::default();
        ground_triangle(&mut mesh, anchor, [a, b, c]);
        let planes = [0, 1, 2].map(|k| mesh.planes[k][0]);
        for (lat, lon, height, expected) in [
            (59.32, 18.05, 30.0, true),
            (59.32, 18.05, 8_000.0, true),
            (59.29, 18.05, 30.0, false),
            (59.33, 18.00, 30.0, false),
        ] {
            let local = geo::ecef(lat, lon, height) - anchor;
            assert_eq!(inside(&planes, local), expected, "{lat} {lon} {height}");
        }
        assert_eq!(mesh.positions.len(), 6);
        assert_eq!(mesh.indices.len(), 24);
    }

    #[test]
    fn an_area_with_a_hole_leaves_the_hole_unpainted() {
        let outer = corners(&[(59.2, 17.9), (59.2, 18.2), (59.4, 18.2), (59.4, 17.9)]);
        let hole = corners(&[(59.28, 18.0), (59.32, 18.0), (59.32, 18.1), (59.28, 18.1)]);
        let cut = triangles(&[outer, hole], MAX_EDGE_M / geo::A).unwrap();
        let anchor = geo::ecef(59.2, 17.9, 0.0);
        let mut mesh = GroundMesh::default();
        for triangle in &cut {
            ground_triangle(&mut mesh, anchor, triangle.map(|c| c.0));
        }
        let covering = |lat: f64, lon: f64| {
            let local = geo::ecef(lat, lon, 25.0) - anchor;
            (0..mesh.positions.len() / 6)
                .filter(|&k| inside(&[0, 1, 2].map(|p| mesh.planes[p][k * 6]), local))
                .count()
        };
        assert_eq!(covering(59.25, 17.95), 1, "the area");
        assert_eq!(covering(59.30, 18.05), 0, "the hole");
        assert_eq!(covering(59.45, 18.05), 0, "outside");
        // Every edge of every part is at most the longest allowed.
        for [a, b, c] in &cut {
            for (p, q) in [(a, b), (b, c), (c, a)] {
                assert!(angle(p.0, q.0) * geo::A <= MAX_EDGE_M * 1.01);
            }
        }
    }

    #[test]
    fn a_long_edge_follows_its_great_circle_and_does_not_cut_through_the_ground() {
        // Stockholm to Gothenburg, 400 km: the arc's middle stays at the surface.
        let (a, b) = (direction(59.33, 18.07), direction(57.71, 11.97));
        let points = arc(a, b, MAX_EDGE_M / geo::A);
        assert!(points.len() > 40);
        for pair in points.windows(2) {
            let chord_middle = (radial(pair[0], 0.0) + radial(pair[1], 0.0)) / 2.0;
            let (_, _, height) = geo::geodetic(chord_middle);
            assert!(height > -2.0, "a chord sags {height} m");
        }
    }

    #[test]
    fn a_shape_wider_than_a_hemisphere_is_refused() {
        let ring = corners(&[(0.0, 0.0), (0.0, 120.0), (0.0, -120.0)]);
        assert_eq!(
            triangles(&[ring], MAX_EDGE_M / geo::A),
            Err(ShapeError::Spread)
        );
    }

    #[test]
    fn a_line_s_box_holds_the_points_within_its_width_and_between_its_ends() {
        let (a, b) = (direction(59.30, 18.00), direction(59.30, 18.05));
        let anchor = geo::ecef(59.30, 18.00, 0.0);
        let mut mesh = GroundMesh::default();
        ground_segment(&mut mesh, anchor, a, b);
        let planes = [0, 1, 2].map(|k| mesh.planes[k][0]);
        // A point is on the line within `half` metres of its great circle and between its ends.
        let on = |lat: f64, lon: f64, half: f64| {
            let local = geo::ecef(lat, lon, 20.0) - anchor;
            side(planes[0], local).abs() <= half
                && side(planes[1], local) >= -half
                && side(planes[2], local) >= -half
        };
        let (north, _) = earth_scene::geo::destination(59.30, 18.025, 0.0, 3.0);
        assert!(on(59.30, 18.025, 1.0), "on its middle");
        assert!(on(north, 18.025, 5.0), "3 m off, within a 5 m half width");
        assert!(!on(north, 18.025, 2.0), "3 m off, beyond a 2 m half width");
        assert!(!on(59.30, 18.06, 5.0), "beyond its end");
        assert!(!on(59.30, 17.99, 5.0), "before its start");
        assert_eq!(mesh.positions.len(), 8);
        assert_eq!(mesh.indices.len(), 36);
    }

    fn shape(text: &str) -> earth_scene::Shape {
        earth_scene::Shape::read(&serde_json::from_str(text).unwrap()).unwrap()
    }

    fn height(anchor: DVec3, position: [f32; 3]) -> f64 {
        geo::geodetic(anchor + Vec3::from_array(position).as_dvec3()).2
    }

    use bevy::math::Vec3;

    #[test]
    fn absolute_shapes_put_their_vertices_at_their_altitudes() {
        // A line climbing from 600 m to 900 m over 30 km: evenly along its parts.
        let (line, point) = build(&shape(
            r#"{"type":"LineString","coordinates":[[18.0,59.3,600.0],[18.5,59.3,900.0]]}"#,
        ))
        .unwrap();
        assert_eq!(point.alt, Some(600.0));
        let heights: Vec<f64> = line
            .lines
            .positions
            .iter()
            .map(|p| height(line.anchor, *p))
            .collect();
        assert!(heights.len() >= 4 * 3, "a 28 km line is cut into parts");
        assert!(
            heights.iter().all(|h| (599.9..=900.1).contains(h)),
            "{heights:?}"
        );
        assert!(line.fill.positions.is_empty() && line.ground_lines.positions.is_empty());

        // An area at 500 m with a hole: every vertex at 500 m, outlined at 500 m.
        let (area, _) = build(&shape(
            r#"{"type":"Polygon","coordinates":[[[18.0,59.2,500.0],[18.3,59.2,500.0],[18.3,59.4,500.0],[18.0,59.4,500.0],[18.0,59.2,500.0]],[[18.1,59.28,500.0],[18.2,59.28,500.0],[18.2,59.32,500.0],[18.1,59.28,500.0]]]}"#,
        ))
        .unwrap();
        assert!(!area.fill.indices.is_empty() && !area.lines.indices.is_empty());
        for position in area.fill.positions.iter().chain(&area.lines.positions) {
            assert!((height(area.anchor, *position) - 500.0).abs() < 0.05);
        }

        // A volume between −100 m and 1,200 m: its caps and walls at those heights alone.
        let (volume, point) = build(&shape(
            r#"{"type":"Circle","center":[17.9186,59.6519],"radius":9000.0,"floor":-100.0,"ceiling":1200.0}"#,
        ))
        .unwrap();
        assert_eq!(point.alt, Some(-100.0));
        let mut floor = 0;
        let mut ceiling = 0;
        for position in &volume.fill.positions {
            let h = height(volume.anchor, *position);
            if (h + 100.0).abs() < 0.05 {
                floor += 1;
            } else if (h - 1200.0).abs() < 0.05 {
                ceiling += 1;
            } else {
                panic!("a volume's vertex at {h} m");
            }
        }
        assert!(floor > 0 && floor == ceiling);
        // The circle's ring lies at its radius from its centre.
        for (lat, lon) in circle(59.6519, 17.9186, 9000.0) {
            let off = earth_scene::geo::distance(59.6519, 17.9186, lat, lon);
            assert!((off - 9000.0).abs() < 1e-6);
        }
        assert_eq!(circle(59.6519, 17.9186, 9000.0).len(), 64);
        assert!(circle(59.6519, 17.9186, 500_000.0).len() > 300);
    }

    #[test]
    fn a_ground_shape_is_columns_and_its_point_is_on_the_surface() {
        let county: serde_json::Value = serde_json::from_str(include_str!(
            "../../earth-scene/tests/data/stockholm-county.geojson"
        ))
        .unwrap();
        let mut geometry = county["features"][0]["geometry"].clone();
        geometry["altitudeMode"] = serde_json::Value::from("clampToGround");
        let shape = earth_scene::Shape::read(&geometry).unwrap();
        let (meshes, point) = build(&shape).unwrap();
        assert_eq!(point.alt, None);
        assert!(meshes.fill.positions.is_empty() && meshes.lines.positions.is_empty());
        assert_eq!(meshes.ground_fill.positions.len() % 6, 0);
        assert!(meshes.ground_fill.positions.len() > 6 * 800);
        assert!(!meshes.ground_lines.positions.is_empty());
    }

    #[test]
    fn a_point_draws_no_mesh_and_is_its_own_point() {
        let places: serde_json::Value = serde_json::from_str(include_str!(
            "../../earth-scene/tests/data/places-nordic.geojson"
        ))
        .unwrap();
        for feature in places["features"].as_array().unwrap() {
            let mut geometry = feature["geometry"].clone();
            geometry["altitudeMode"] = serde_json::Value::from("clampToGround");
            let shape = earth_scene::Shape::read(&geometry).unwrap();
            let (meshes, point) = build(&shape).unwrap();
            for empty in [
                meshes.fill.positions.is_empty(),
                meshes.lines.positions.is_empty(),
                meshes.ground_fill.positions.is_empty(),
                meshes.ground_lines.positions.is_empty(),
            ] {
                assert!(empty, "{geometry}");
            }
            assert_eq!(point.alt, None, "on the ground: the surface beneath it");
            assert_eq!(point.lon, geometry["coordinates"][0].as_f64().unwrap());
            assert!(footprint(&shape).reach < 2e-3);
        }
        let high = earth_scene::Shape::read(&serde_json::json!({
            "type": "Point", "coordinates": [18.0546, 59.3275, 106.0]
        }))
        .unwrap();
        let (_, point) = build(&high).unwrap();
        assert_eq!(point.alt, Some(106.0), "in the air: at its altitude");
    }
}
