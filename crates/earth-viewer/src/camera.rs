//! The camera in ECEF, in `f64`, and CesiumJS's moves for a 3D globe: spin the globe
//! under the pointer, zoom toward a point, tilt and turn around a point, look around
//! from where the camera is, and glide from one view to another. The camera looks along
//! its −Z with +Y up, as Bevy's does.
use bevy::math::{DMat3, DQuat, DVec3};

use crate::geo;

/// How close a zoom gets to the point it zooms toward, metres.
pub const NEAREST_M: f64 = 2.0;
/// The highest the camera goes, metres above the ellipsoid.
pub const HIGHEST_M: f64 = 40_000_000.0;
/// Passes that place a zoomed camera so the point it zooms toward stays under the pointer.
const ZOOM_PASSES: usize = 20;
/// The lowest a tilt takes the camera above the horizon of the point it turns around,
/// and how close to straight down it goes, radians.
const TILT_LOWEST: f64 = 0.02;
const TILT_HIGHEST: f64 = std::f64::consts::FRAC_PI_2 - 0.005;
/// How close to straight up or down a look gets, radians.
const LOOK_LIMIT: f64 = 0.01;
const MIN_ALT_M: f64 = -1_000.0;
const MAX_ALT_M: f64 = 100_000.0;
const MIN_RANGE_M: f64 = 1.0;
const MAX_RANGE_M: f64 = 40_000_000.0;

/// Where the camera is and how it is turned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// ECEF metres.
    pub pos: DVec3,
    /// From the camera's axes to ECEF.
    pub rot: DQuat,
}

/// A view: the point looked at in geodetic degrees and, when known, its metres above the
/// ellipsoid; the camera's distance from it in metres; heading and pitch in degrees in
/// the point's east-north-up frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
    pub range: f64,
    pub heading: f64,
    pub pitch: f64,
}

impl View {
    /// The whole Earth, when the page names no view.
    pub const WHOLE_EARTH: Self = Self {
        lat: 20.0,
        lon: 0.0,
        alt: Some(0.0),
        range: 20_000_000.0,
        heading: 0.0,
        pitch: -90.0,
    };

    /// The globe's query, as the server's `View::query` writes it before the markers.
    pub fn query(&self) -> String {
        let mut query = format!("lat={}&lon={}", self.lat, self.lon);
        if let Some(alt) = self.alt {
            query.push_str(&format!("&alt={alt}"));
        }
        let heading = canonical_heading(self.heading);
        query.push_str(&format!(
            "&range={}&heading={heading}&pitch={}",
            self.range, self.pitch
        ));
        query
    }

    /// The browser accepts the public view fields, including the missing-altitude
    /// opening behavior. Recover older coarse-surface links before applying altitude bounds.
    fn parse_address(get: impl Fn(&str) -> Option<String>) -> Option<AddressView> {
        let number = |key: &str| get(key)?.parse::<f64>().ok().filter(|v| v.is_finite());
        let mut view = Self {
            lat: number("lat")?,
            lon: number("lon")?,
            alt: number("alt"),
            range: number("range").unwrap_or(1_500.0),
            heading: number("heading").unwrap_or(0.0),
            pitch: number("pitch").unwrap_or(-45.0),
        };
        if view.valid_angles_and_range()
            && !view.valid_altitude()
            && ["range", "heading", "pitch"]
                .iter()
                .all(|key| number(key).is_some())
            && let Some(recovered) = view.recover_buried_target()
        {
            return Some(recovered);
        }
        // Keep the page's existing forgiving handling of manually edited addresses.
        // This is separate from the strict bounds in the public tool contract.
        view.lat = view.lat.clamp(-90.0, 90.0);
        view.lon = view.lon.clamp(-180.0, 180.0);
        view.alt = view.alt.map(|alt| alt.clamp(MIN_ALT_M, MAX_ALT_M));
        view.range = view.range.clamp(MIN_RANGE_M, MAX_RANGE_M);
        view.heading = canonical_heading(view.heading);
        view.pitch = view.pitch.clamp(-90.0, 0.0);
        Some(AddressView { view, roll: None })
    }

    fn recover_buried_target(&self) -> Option<AddressView> {
        // Only complete, plausible old geometry is eligible. A deeply buried target
        // must lie inside the ellipsoid, with an eye outside it. Never repair an invalid
        // pose by first clamping its target altitude, which would move the eye.
        let alt = self.alt?;
        if !(-geo::B * (1.0 - geo::E2)..MIN_ALT_M).contains(&alt) {
            return None;
        }
        let pose = Pose::from_view(*self, 0.0);
        if !(0.0..=HIGHEST_M + MAX_ALT_M).contains(&pose.height()) {
            return None;
        }
        let depth = geo::ray_ellipsoid(pose.pos, pose.forward())?;
        if depth > self.range {
            return None;
        }
        pose.ellipsoid_view_at(depth)
            .map(|view| AddressView::for_pose(view, &pose))
    }

    fn valid_angles_and_range(&self) -> bool {
        (-90.0..=90.0).contains(&self.lat)
            && (-180.0..=180.0).contains(&self.lon)
            && (MIN_RANGE_M..=MAX_RANGE_M).contains(&self.range)
            && (0.0..=360.0).contains(&self.heading)
            && (-90.0..=0.0).contains(&self.pitch)
    }

    fn valid_altitude(&self) -> bool {
        self.alt
            .is_none_or(|alt| (MIN_ALT_M..=MAX_ALT_M).contains(&alt))
    }

    /// The point looked at, in ECEF, at `alt` or else at `fallback` metres.
    pub fn target(&self, fallback: f64) -> DVec3 {
        geo::ecef(self.lat, self.lon, self.alt.unwrap_or(fallback))
    }

    pub fn look(&self, fallback: f64) -> Look {
        Look {
            target: self.target(fallback),
            range: self.range,
            heading: self.heading,
            pitch: self.pitch,
        }
    }
}

fn canonical_heading(degrees: f64) -> f64 {
    let heading = degrees.rem_euclid(360.0);
    if heading == 360.0 || heading == 0.0 {
        0.0
    } else {
        heading
    }
}

/// The browser's look-at address, with the extra rotation around the line of sight
/// when its six public view fields cannot describe the free camera's orientation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AddressView {
    pub(crate) view: View,
    pub(crate) roll: Option<f64>,
}

impl AddressView {
    pub(crate) fn from_query(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let mut address = View::parse_address(&get)?;
        let complete = ["lat", "lon", "alt", "range", "heading", "pitch"]
            .iter()
            .all(|key| {
                get(key)
                    .and_then(|value| value.parse::<f64>().ok())
                    .is_some_and(f64::is_finite)
            });
        if complete && address.roll.is_none() {
            address.roll = get("roll")
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|roll| *roll != 0.0 && (-180.0..=180.0).contains(roll));
        }
        Some(address)
    }

    pub(crate) fn query(&self) -> String {
        let mut query = self.view.query();
        if let Some(roll) = self.roll {
            query.push_str(&format!("&roll={roll}"));
        }
        query
    }

    pub(crate) fn pose(&self, fallback: f64) -> Pose {
        let mut pose = Pose::from_view(self.view, fallback);
        if let Some(roll) = self.roll {
            pose.rot =
                (DQuat::from_axis_angle(pose.forward(), roll.to_radians()) * pose.rot).normalize();
        }
        pose
    }

    fn for_pose(view: View, pose: &Pose) -> Self {
        let restored = Pose::from_view(view, 0.0);
        let roll = if (restored.forward() - pose.forward()).length_squared() <= 1e-20 {
            let right = restored.right();
            let actual = pose.right();
            let angle = right
                .cross(actual)
                .dot(restored.forward())
                .atan2(right.dot(actual));
            (angle.abs() > 1e-10).then(|| angle.to_degrees())
        } else {
            None
        };
        Self { view, roll }
    }
}

/// A camera looking at an ECEF point from `range` metres, facing `heading` and looking
/// `pitch` below the point's horizon, degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub target: DVec3,
    pub range: f64,
    pub heading: f64,
    pub pitch: f64,
}

impl Look {
    /// The look `s` of the way from `self` to `to`, 0 to 1: the point along the great
    /// circle at an interpolated height, the distance interpolated geometrically and raised
    /// mid-way to keep both points in sight on a long move, heading the short way round.
    pub fn toward(&self, to: &Look, s: f64) -> Look {
        // The points' ellipsoid normals, interpolated along the great circle between them,
        // give the point's latitude and longitude exactly at both ends.
        let (from_dir, to_dir) = (geo::up(self.target), geo::up(to.target));
        let angle = from_dir.angle_between(to_dir);
        let dir = if angle < 1e-9 {
            to_dir
        } else {
            (from_dir * ((1.0 - s) * angle).sin() + to_dir * (s * angle).sin()) / angle.sin()
        };
        let lat = dir.z.clamp(-1.0, 1.0).asin().to_degrees();
        let lon = dir.y.atan2(dir.x).to_degrees();
        let height = lerp(geo::geodetic(self.target).2, geo::geodetic(to.target).2, s);
        let base = (self.range.ln() + (to.range.ln() - self.range.ln()) * s).exp();
        let apart = angle * geo::A;
        let hop = (apart - base.max(self.range).max(to.range)).max(0.0);
        let turn = (to.heading - self.heading + 540.0).rem_euclid(360.0) - 180.0;
        Look {
            target: geo::ecef(lat, lon, height),
            range: base + hop * (std::f64::consts::PI * s).sin(),
            heading: (self.heading + turn * s).rem_euclid(360.0),
            pitch: lerp(self.pitch, to.pitch, s),
        }
    }
}

fn lerp(a: f64, b: f64, s: f64) -> f64 {
    a + (b - a) * s
}

/// Ease in and out: 0 at 0, 1 at 1, flat at both.
pub fn ease(s: f64) -> f64 {
    let s = s.clamp(0.0, 1.0);
    s * s * (3.0 - 2.0 * s)
}

impl Pose {
    /// The camera looking at `look.target` from `look.range` metres, facing `look.heading`
    /// clockwise from north and `look.pitch` below the target's horizon, with its own
    /// horizon level.
    pub fn look_at(look: &Look) -> Self {
        let (lat, lon, _) = geo::geodetic(look.target);
        let (east, north, up) = geo::enu(lat, lon);
        let (sin_h, cos_h) = look.heading.to_radians().sin_cos();
        let (sin_p, cos_p) = look.pitch.to_radians().sin_cos();
        let level = north * cos_h + east * sin_h;
        let forward = level * cos_p + up * sin_p;
        let right = east * cos_h - north * sin_h;
        let camera_up = right.cross(forward);
        let mut pose = Self {
            pos: look.target - forward * look.range,
            rot: DQuat::from_mat3(&DMat3::from_cols(right, camera_up, -forward)).normalize(),
        };
        pose.level();
        pose
    }

    /// The camera at a view, its point at `fallback` metres when the view has no `alt`.
    pub fn from_view(view: View, fallback: f64) -> Self {
        Self::look_at(&view.look(fallback))
    }

    pub fn forward(&self) -> DVec3 {
        self.rot * DVec3::NEG_Z
    }

    pub fn right(&self) -> DVec3 {
        self.rot * DVec3::X
    }

    /// The view of the camera looking at `target`, a point on its centre ray, in the
    /// target's frame: pitch kept within −90 to 0 and heading within 0 to 360.
    pub fn view_of(&self, target: DVec3) -> View {
        let mut view = self.unconstrained_view(target);
        view.pitch = view.pitch.clamp(-90.0, 0.0);
        view
    }

    fn unconstrained_view(&self, target: DVec3) -> View {
        let (lat, lon, alt) = geo::geodetic(target);
        let (east, north, up) = geo::enu(lat, lon);
        let forward = self.forward();
        let rise = forward.dot(up);
        let eastward = forward.dot(east);
        let northward = forward.dot(north);
        let horizontal = eastward.hypot(northward);
        // Straight down, the forward has no heading: the camera's right keeps it.
        let heading = if horizontal > 1e-12 {
            eastward.atan2(northward)
        } else {
            let right = self.right();
            (-right.dot(north)).atan2(right.dot(east))
        };
        View {
            lat,
            lon,
            alt: Some(alt),
            range: (target - self.pos).length(),
            heading: canonical_heading(heading.to_degrees()),
            pitch: rise.atan2(horizontal).to_degrees(),
        }
    }

    /// A bounded view on the actual double-precision centre ray. Only the depth
    /// comes from the rendered surface. Its fields describe the eye and direction
    /// together, including when a different point on the ray is necessary.
    fn bounded_ray_view(&self, depth: f64) -> Option<View> {
        if !(MIN_RANGE_M - 1e-6..=MAX_RANGE_M + 1e-6).contains(&depth) {
            return None;
        }
        let depth = depth.clamp(MIN_RANGE_M, MAX_RANGE_M);
        let mut view = self.unconstrained_view(self.pos + self.forward() * depth);
        view.range = depth;
        if let Some(alt) = view.alt
            && (MIN_ALT_M - 1e-6..=MAX_ALT_M + 1e-6).contains(&alt)
        {
            view.alt = Some(alt.clamp(MIN_ALT_M, MAX_ALT_M));
        }
        // At tangency, the last bits of the ellipsoid solve can put pitch slightly
        // above zero; the public range includes the horizontal ray itself.
        if (0.0..=1e-10).contains(&view.pitch) {
            view.pitch = 0.0;
        }
        (view.valid_angles_and_range() && view.valid_altitude()).then_some(view)
    }

    fn ellipsoid_view_at(&self, depth: f64) -> Option<View> {
        let mut view = self.bounded_ray_view(depth)?;
        // The analytic surface is at zero altitude by construction.
        view.alt = Some(0.0);
        Some(view)
    }

    /// The public link for the current pose. A coarse triangle may be buried deep
    /// below the true surface; prefer a bounded point on the same ray in that case.
    /// A sky ray with no bounded point has only an approximate public look-at view.
    pub(crate) fn address_view(&self, picked_depth: Option<f64>) -> Option<AddressView> {
        if !self.pos.is_finite() || !self.forward().is_finite() {
            return None;
        }
        if let Some(view) = picked_depth.and_then(|depth| self.bounded_ray_view(depth)) {
            return Some(AddressView::for_pose(view, self));
        }
        if let Some(view) = geo::ray_ellipsoid(self.pos, self.forward())
            .and_then(|depth| self.ellipsoid_view_at(depth))
        {
            return Some(AddressView::for_pose(view, self));
        }
        let depth = self.height().clamp(MIN_RANGE_M, MAX_RANGE_M);
        if let Some(view) = self.bounded_ray_view(depth) {
            return Some(AddressView::for_pose(view, self));
        }
        let mut view = self.view_of(self.pos + self.forward() * depth);
        view.alt = view.alt.map(|alt| alt.clamp(MIN_ALT_M, MAX_ALT_M));
        view.range = depth;
        (view.valid_angles_and_range() && view.valid_altitude())
            .then_some(AddressView { view, roll: None })
    }

    /// Suppress address churn from roundoff when a stationary camera is levelled or
    /// tiles refine. Compare to the last published pose, so real movement accumulates.
    pub(crate) fn same_address_pose(&self, other: &Self) -> bool {
        (self.pos - other.pos).length_squared() <= 1e-12
            && (self.forward() - other.forward()).length_squared() <= 1e-24
            && (self.right() - other.right()).length_squared() <= 1e-24
    }

    /// The heading the camera faces where it stands, degrees clockwise from north.
    pub fn heading(&self) -> f64 {
        let (east, north, up) = {
            let (lat, lon, _) = geo::geodetic(self.pos);
            geo::enu(lat, lon)
        };
        let forward = self.forward();
        let heading = if forward.dot(up).abs() < 0.9999 {
            forward.dot(east).atan2(forward.dot(north))
        } else {
            let right = self.right();
            (-right.dot(north)).atan2(right.dot(east))
        };
        heading.to_degrees().rem_euclid(360.0)
    }

    /// Move over the ground at the camera's height: `forward` metres along the heading and
    /// `right` metres across it, carrying the camera's turn with the ground beneath it.
    pub fn pan(&mut self, forward: f64, right: f64) {
        let up = geo::up(self.pos);
        // Looking straight down, the forward's level part is rounding noise: ahead is the
        // top of the screen.
        let level = |v: DVec3| v - up * v.dot(up);
        let ahead = if self.forward().dot(up).abs() < 0.9999 {
            level(self.forward())
        } else {
            level(self.rot * DVec3::Y)
        }
        .normalize();
        let across = ahead.cross(up);
        let height = self.height();
        let (lat, lon, _) = geo::geodetic(self.pos + ahead * forward + across * right);
        let moved = geo::ecef(lat, lon, height);
        let turn = DQuat::from_rotation_arc(up, geo::up(moved));
        self.pos = moved;
        self.rot = (turn * self.rot).normalize();
    }

    /// Height above the ellipsoid, metres.
    pub fn height(&self) -> f64 {
        geo::geodetic(self.pos).2
    }

    /// Turn the camera with the globe about its centre so that `grabbed`, the point that
    /// was under the pointer, is where `under_pointer` is now: the globe follows the hand.
    pub fn spin(&mut self, grabbed: DVec3, under_pointer: DVec3) {
        let (Some(from), Some(to)) = (under_pointer.try_normalize(), grabbed.try_normalize())
        else {
            return;
        };
        let turn = DQuat::from_rotation_arc(from, to);
        self.pos = turn * self.pos;
        self.rot = (turn * self.rot).normalize();
    }

    /// Move toward `target` by `share` of the distance to it, stopping [`NEAREST_M`]
    /// short; a negative share moves away, up to [`HIGHEST_M`]. The camera keeps its
    /// heading, pitch and level horizon in the east-north-up frame where it arrives, and
    /// `target` stays where the camera saw it, so the point stays under the pointer.
    pub fn zoom_toward(&mut self, target: DVec3, share: f64) {
        let offset = target - self.pos;
        let distance = offset.length();
        let Some(dir) = offset.try_normalize() else {
            return;
        };
        let range = distance - (distance * share).min(distance - NEAREST_M);
        // The target's direction in the camera's own axes, which the zoom keeps. Where the
        // camera arrives decides how its turn is carried, and that turn where it arrives:
        // each pass brings the two closer, by about the share of the camera's distance from
        // the Earth's centre that it is from the target.
        let seen = self.rot.inverse() * dir;
        let mut pos = target - dir * range;
        for _ in 0..ZOOM_PASSES {
            pos = target - carried(self.pos, pos) * self.rot * seen * range;
        }
        self.arrive(pos);
    }

    /// Move along `dir` by `distance`, as a zoom toward the sky does, keeping the camera's
    /// heading, pitch and level horizon where it arrives.
    pub fn zoom_along(&mut self, dir: DVec3, distance: f64) {
        self.arrive(self.pos + dir * distance);
    }

    /// Stand at `pos`, between [`NEAREST_M`] and [`HIGHEST_M`] above the ellipsoid, carrying
    /// the camera's turn there; elsewhere stay.
    fn arrive(&mut self, pos: DVec3) {
        if (NEAREST_M..=HIGHEST_M).contains(&geo::geodetic(pos).2) {
            self.rot = (carried(self.pos, pos) * self.rot).normalize();
            self.pos = pos;
        }
    }

    /// Turn about the up of `pivot` by `yaw` and tilt about the camera's right through
    /// `pivot` by `pitch`, radians, keeping the camera above the pivot's horizon.
    pub fn tilt(&mut self, pivot: DVec3, yaw: f64, pitch: f64) {
        let up = geo::up(pivot);
        let turn = DQuat::from_axis_angle(up, yaw);
        let mut offset = turn * (self.pos - pivot);
        let mut rot = turn * self.rot;
        let tilt = DQuat::from_axis_angle(rot * DVec3::X, pitch);
        let tilted = tilt * offset;
        let elevation = tilted.normalize().dot(up).clamp(-1.0, 1.0).asin();
        if (TILT_LOWEST..=TILT_HIGHEST).contains(&elevation) {
            offset = tilted;
            rot = tilt * rot;
        }
        self.pos = pivot + offset;
        self.rot = rot.normalize();
    }

    /// Look around from where the camera is: turn about local up by `yaw` and about the
    /// camera's right by `pitch`, radians, short of straight up or down.
    pub fn look(&mut self, yaw: f64, pitch: f64) {
        let up = geo::up(self.pos);
        let mut rot = DQuat::from_axis_angle(up, yaw) * self.rot;
        let tilted = DQuat::from_axis_angle(rot * DVec3::X, pitch) * rot;
        let angle = (tilted * DVec3::NEG_Z).dot(up).clamp(-1.0, 1.0).acos();
        if (LOOK_LIMIT..=std::f64::consts::PI - LOOK_LIMIT).contains(&angle) {
            rot = tilted;
        }
        self.rot = rot.normalize();
    }

    /// Keep the horizon level: the camera's right stays horizontal where it stands. A
    /// camera looking straight up or down keeps its heading as it is.
    pub fn level(&mut self) {
        let up = geo::up(self.pos);
        let forward = self.forward();
        if forward.dot(up).abs() > 0.999 {
            return;
        }
        let right = forward.cross(up).normalize();
        let camera_up = right.cross(forward);
        self.rot = DQuat::from_mat3(&DMat3::from_cols(right, camera_up, -forward)).normalize();
    }
}

/// The turn from the east-north-up frame over `from` to the one over `to`: a camera
/// carried by it faces the same heading and pitch, with its horizon as level, where it
/// arrives.
fn carried(from: DVec3, to: DVec3) -> DQuat {
    let frame = |p: DVec3| {
        let (lat, lon, _) = geo::geodetic(p);
        let (east, north, up) = geo::enu(lat, lon);
        DMat3::from_cols(east, north, up)
    };
    DQuat::from_mat3(&(frame(to) * frame(from).transpose()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) -> bool {
        (a - b).abs() <= tolerance
    }

    /// A camera standing at `height` over a point, facing `heading` and looking `pitch`
    /// below its own horizon.
    fn standing(lat: f64, lon: f64, height: f64, heading: f64, pitch: f64) -> Pose {
        let mut pose = Pose::look_at(&Look {
            target: geo::ecef(lat, lon, height),
            range: 1.0,
            heading,
            pitch,
        });
        pose.pos = geo::ecef(lat, lon, height);
        pose
    }

    fn view(lat: f64, lon: f64, alt: f64, range: f64, heading: f64, pitch: f64) -> View {
        View {
            lat,
            lon,
            alt: Some(alt),
            range,
            heading,
            pitch,
        }
    }

    #[test]
    fn a_view_round_trips_through_the_pose() {
        for view in [
            view(59.3293, 18.0686, 25.0, 1_500.0, 0.0, -45.0),
            view(48.8584, 2.2945, 35.0, 600.0, 300.0, -25.0),
            view(-33.86, 151.21, 0.0, 30_000.0, 135.0, -90.0),
            view(4.711, -74.0721, 2_600.0, 250_000.0, 80.0, -10.0),
            View::WHOLE_EARTH,
        ] {
            let pose = Pose::from_view(view, 0.0);
            let target = view.target(0.0);
            // The point is at the centre of the screen, `range` away.
            let to = (target - pose.pos).normalize();
            assert!(to.dot(pose.forward()) > 1.0 - 1e-12, "{view:?}");
            let back = pose.view_of(target);
            assert!(close(back.lat, view.lat, 1e-9), "{view:?} {back:?}");
            assert!(close(back.lon, view.lon, 1e-9), "{view:?} {back:?}");
            assert!(
                close(back.alt.unwrap(), view.alt.unwrap(), 1e-3),
                "{view:?} {back:?}"
            );
            assert!(close(back.range, view.range, 1e-3), "{view:?} {back:?}");
            let turn = (back.heading - view.heading + 180.0).rem_euclid(360.0) - 180.0;
            assert!(turn.abs() < 1e-6, "{view:?} {back:?}");
            assert!(close(back.pitch, view.pitch, 1e-6), "{view:?} {back:?}");
            // The camera's own horizon is level.
            assert!(pose.right().dot(geo::up(pose.pos)).abs() < 1e-9, "{view:?}");
        }
    }

    #[test]
    fn a_view_looks_at_its_point_not_down_from_over_it() {
        // Earth's old default: 1,500 m over the point at pitch −45 left the point out of a
        // 60° field of view. Looked at, it is at the centre, 1,500 m away.
        let paris = view(48.8584, 2.2945, 35.0, 1_500.0, 0.0, -45.0);
        let pose = Pose::from_view(paris, 0.0);
        let (lat, _, height) = geo::geodetic(pose.pos);
        assert!(
            lat < 48.8584,
            "the camera stands back, south of a north-facing point"
        );
        assert!(
            close(height, 35.0 + 1_500.0 * 45f64.to_radians().sin(), 1.0),
            "{height}"
        );
    }

    #[test]
    fn the_query_matches_the_servers() {
        assert_eq!(
            view(48.8584, 2.2945, 35.0, 600.0, 300.0, -25.0).query(),
            "lat=48.8584&lon=2.2945&alt=35&range=600&heading=300&pitch=-25"
        );
        let mut unknown = view(48.8584, 2.2945, 0.0, 600.0, 300.0, -25.0);
        unknown.alt = None;
        assert_eq!(
            unknown.query(),
            "lat=48.8584&lon=2.2945&range=600&heading=300&pitch=-25"
        );
    }

    #[test]
    fn a_glide_starts_and_ends_at_its_looks_and_rises_between_far_ones() {
        let stockholm = view(59.3293, 18.0686, 0.0, 1_500.0, 350.0, -45.0).look(0.0);
        let paris = view(48.8584, 2.2945, 0.0, 800.0, 10.0, -30.0).look(0.0);
        let start = stockholm.toward(&paris, 0.0);
        let end = stockholm.toward(&paris, 1.0);
        assert!((start.target - stockholm.target).length() < 1e-3);
        assert!((end.target - paris.target).length() < 1e-3);
        assert!(close(start.range, 1_500.0, 1e-6) && close(end.range, 800.0, 1e-6));
        assert!(
            close(end.heading, 10.0, 1e-9),
            "the short way round: {}",
            end.heading
        );
        let middle = stockholm.toward(&paris, 0.5);
        assert!(middle.range > 500_000.0, "{}", middle.range);
        assert!(close(geo::geodetic(middle.target).2, 0.0, 1e-3));
        assert!(close(stockholm.toward(&paris, 0.25).heading, 355.0, 1e-9));
        assert!(close(stockholm.toward(&paris, 0.75).heading, 5.0, 1e-9));
    }

    #[test]
    fn a_pan_looking_straight_down_moves_toward_the_top_of_the_screen() {
        for heading in [0.0, 90.0, 200.0] {
            let mut pose = Pose::look_at(&Look {
                target: geo::ecef(48.858, 2.295, 0.0),
                range: 1_600.0,
                heading,
                pitch: -90.0,
            });
            let start = pose.pos;
            pose.pan(1_000.0, 0.0);
            let (east, north, _) = geo::enu(48.858, 2.295);
            let moved = (pose.pos - start).normalize();
            let facing = north * heading.to_radians().cos() + east * heading.to_radians().sin();
            assert!(
                moved.dot(facing) > 0.999,
                "{heading}: {}",
                moved.dot(facing)
            );
        }
    }

    #[test]
    fn only_exact_north_is_canonicalized() {
        assert!(
            view(1.0, 2.0, 0.0, 10.0, 360.0, -30.0)
                .query()
                .contains("&heading=0&")
        );
        assert!(
            view(1.0, 2.0, 0.0, 10.0, 359.97, -30.0)
                .query()
                .contains("&heading=359.97&")
        );
    }

    fn parse_address(query: &str) -> Option<AddressView> {
        AddressView::from_query(|key| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find_map(|(name, value)| (name == key).then(|| value.to_owned()))
        })
    }

    fn same_pose(actual: &Pose, restored: &Pose) {
        assert!(
            (actual.pos - restored.pos).length() < 1e-3,
            "{actual:?} {restored:?}"
        );
        assert!(
            (actual.forward() - restored.forward()).length() < 1e-9,
            "forward: {actual:?} {restored:?}"
        );
        assert!(
            (actual.right() - restored.right()).length() < 1e-9,
            "right: {actual:?} {restored:?}"
        );
    }

    #[test]
    fn exact_browser_fields_round_trip_without_losing_the_eye() {
        for original in [
            view(
                47.6205233,
                -122.3493219,
                31.7,
                13_456_789.123,
                37.654321,
                -63.456789,
            ),
            view(
                89.99999999,
                -179.99999999,
                100_000.0,
                40_000_000.0,
                359.99999997,
                -89.999999,
            ),
            view(-90.0, 180.0, -1_000.0, 1.0, 0.00000003, -90.0),
            view(
                0.000000000001,
                -0.000000000002,
                0.000000003,
                1.000000002,
                0.0,
                -0.000000003,
            ),
        ] {
            let query = original.query();
            let parsed = parse_address(&query).unwrap();
            assert_eq!(parsed.view, original, "{query}");
            assert_eq!(parsed.query(), query);
            assert!(parsed.roll.is_none());
            same_pose(&Pose::from_view(original, 0.0), &parsed.pose(0.0));
        }
    }

    #[test]
    fn a_buried_tile_chord_reanchors_on_the_same_ray_and_legacy_link_recovers() {
        let old = view(19.999997, 0.0, -20_238.2, 20_020_238.3, 0.0, -90.0);
        let pose = Pose::from_view(old, 0.0);
        let address = pose.address_view(Some(old.range)).unwrap();
        assert_eq!(address.view.alt, Some(0.0), "{address:?}");
        assert!(
            (address.view.range - 20_000_000.1).abs() < 1e-3,
            "{address:?}"
        );
        let recovered =
            parse_address("lat=19.999997&lon=0&alt=-20238.2&range=20020238.3&heading=0&pitch=-90")
                .unwrap();
        same_pose(&pose, &address.pose(0.0));
        same_pose(&pose, &recovered.pose(0.0));
        let reloaded = parse_address(&recovered.query()).unwrap();
        assert_eq!(recovered, reloaded);
        same_pose(&pose, &reloaded.pose(0.0));
    }

    #[test]
    fn refined_or_missing_tile_depths_keep_the_same_camera() {
        let original = view(
            47.6205233,
            -122.3493219,
            31.7,
            13_456_789.123,
            37.654321,
            -63.456789,
        );
        let pose = Pose::from_view(original, 0.0);
        let surface = geo::ray_ellipsoid(pose.pos, pose.forward()).unwrap();
        for depth in [
            None,
            Some(surface + 6000.0),
            Some(surface + 10.0),
            Some(original.range),
            Some(50_000_000.0),
        ] {
            let address = pose.address_view(depth).unwrap();
            assert!(address.view.valid_altitude() && address.view.valid_angles_and_range());
            same_pose(&pose, &parse_address(&address.query()).unwrap().pose(0.0));
        }
    }

    #[test]
    fn spun_nadir_links_preserve_both_direction_and_roll() {
        for axis in [DVec3::Y, DVec3::new(0.2, 1.0, 0.3).normalize()] {
            let mut pose = Pose::from_view(View::WHOLE_EARTH, 0.0);
            let from = geo::ecef(20.0, 0.0, 0.0);
            let to = DQuat::from_axis_angle(axis, 0.08) * from;
            pose.spin(to, from);
            pose.level();
            let address = pose.address_view(None).unwrap();
            assert!(address.roll.is_some(), "{address:?}");
            let restored = parse_address(&address.query()).unwrap();
            same_pose(&pose, &restored.pose(0.0));
            assert_eq!(restored.query(), address.query());
        }
        let regular = Pose::from_view(View::WHOLE_EARTH, 0.0)
            .address_view(None)
            .unwrap();
        assert!(regular.roll.is_none(), "{regular:?}");
        let mut stationary = regular.pose(0.0);
        let initial = stationary;
        stationary.level();
        assert!(stationary.same_address_pose(&initial));
    }

    #[test]
    fn malformed_and_partial_browser_fields_still_have_bounded_defaults() {
        assert!(parse_address("lat=NaN&lon=0").is_none());
        assert!(parse_address("lat=1&lon=Infinity").is_none());
        let partial =
            parse_address("lat=1&lon=2&heading=-1&range=NaN&alt=Infinity&roll=23").unwrap();
        assert_eq!(
            partial.view,
            View {
                lat: 1.0,
                lon: 2.0,
                alt: None,
                range: 1500.0,
                heading: 359.0,
                pitch: -45.0
            }
        );
        assert!(partial.roll.is_none());
        let invalid =
            parse_address("lat=20&lon=0&alt=-20238.2&range=1&heading=0&pitch=-90").unwrap();
        assert_eq!(
            invalid.view.alt,
            Some(MIN_ALT_M),
            "no recovery from an eye inside the Earth"
        );
        let bad_roll =
            parse_address("lat=20&lon=0&alt=0&range=10&heading=0&pitch=-90&roll=999").unwrap();
        assert!(bad_roll.roll.is_none());
    }

    #[test]
    fn sky_views_get_a_bounded_approximation() {
        let pose = standing(20.0, 15.0, 20_000_000.0, 17.0, 45.0);
        assert!(geo::ray_ellipsoid(pose.pos, pose.forward()).is_none());
        let address = pose.address_view(None).unwrap();
        assert!(address.view.valid_angles_and_range() && address.view.valid_altitude());
        assert_eq!(parse_address(&address.query()).unwrap(), address);
    }

    #[test]
    fn a_pan_keeps_the_height_and_the_heading() {
        let mut pose = standing(59.33, 18.07, 800.0, 30.0, -35.0);
        let heading = pose.heading();
        let start = pose.pos;
        pose.pan(1_000.0, 0.0);
        assert!(close(pose.height(), 800.0, 1e-3));
        assert!(close((pose.pos - start).length(), 1_000.0, 1.0));
        assert!(
            close(pose.heading(), heading, 0.05),
            "{} {heading}",
            pose.heading()
        );
        let (_, north, _) = geo::enu(59.33, 18.07);
        assert!(
            (pose.pos - start).normalize().dot(north) > 0.8,
            "moved ahead, north-east"
        );
    }

    #[test]
    fn a_spin_brings_the_grabbed_point_under_the_pointer() {
        let mut pose = standing(10.0, 10.0, 5_000_000.0, 0.0, -90.0);
        let grabbed = geo::ecef(10.0, 10.0, 0.0);
        // The controller meets the pointer's ray with the sphere through the grabbed point.
        let under_pointer = geo::ecef(12.0, 9.0, 0.0).normalize() * grabbed.length();
        let radius = pose.pos.length();
        // Seen from the camera, the direction to the pointer's point before the spin is
        // the direction to the grabbed point after it.
        let before = (under_pointer - pose.pos).normalize();
        let before_local = pose.rot.inverse() * before;
        pose.spin(grabbed, under_pointer);
        let after_local = pose.rot.inverse() * (grabbed - pose.pos).normalize();
        assert!((before_local - after_local).length() < 1e-9);
        assert!(
            close(pose.pos.length(), radius, 1e-6),
            "a spin about the centre keeps the distance to it"
        );
    }

    #[test]
    fn a_zoom_stops_short_of_its_target_and_below_the_ceiling() {
        let mut pose = standing(0.0, 0.0, 100.0, 0.0, -90.0);
        let target = geo::ecef(0.0, 0.0, 0.0);
        pose.zoom_toward(target, 0.5);
        assert!(close((target - pose.pos).length(), 50.0, 1e-6));
        pose.zoom_toward(target, 1.0);
        assert!(close((target - pose.pos).length(), NEAREST_M, 1e-6));
        let mut high = standing(0.0, 0.0, 39_000_000.0, 0.0, -90.0);
        let before = high.pos;
        high.zoom_toward(target, -0.5);
        assert_eq!(high.pos, before, "no zoom out past the ceiling");
    }

    #[test]
    fn a_zoom_toward_a_point_off_centre_keeps_north_and_the_point_under_the_pointer() {
        // North up, looking almost straight down or ahead, the wheel zooms notch after
        // notch toward a point well off the centre of the screen: over Asia from 8,000 km,
        // over Yunnan from 100 km, over Stockholm from 1 km.
        for (lat, lon, height, pitch, target) in [
            (23.36, 101.86, 8_000_000.0, -77.0, (38.0, 126.0)),
            (23.36, 101.86, 100_000.0, -60.0, (23.8, 102.2)),
            (59.33, 18.07, 1_000.0, -40.0, (59.335, 18.08)),
        ] {
            let mut pose = standing(lat, lon, height, 0.0, pitch);
            let target = geo::ecef(target.0, target.1, 0.0);
            let seen = |pose: &Pose| (pose.rot.inverse() * (target - pose.pos)).normalize();
            let pitch_of = |pose: &Pose| pose.forward().dot(geo::up(pose.pos)).asin().to_degrees();
            let first = (target - pose.pos).length();
            for _ in 0..12 {
                let before = seen(&pose);
                pose.zoom_toward(target, 0.15);
                let heading = pose.heading();
                assert!(
                    heading.min(360.0 - heading) < 1e-6,
                    "{height}: the heading turned to {heading}"
                );
                assert!(
                    close(pitch_of(&pose), pitch, 1e-6),
                    "{height}: the pitch became {}",
                    pitch_of(&pose)
                );
                assert!(
                    pose.right().dot(geo::up(pose.pos)).abs() < 1e-9,
                    "{height}: the horizon rolled"
                );
                let drift = before.dot(seen(&pose)).clamp(-1.0, 1.0).acos().to_degrees();
                // A hundredth of a degree: under a fifth of a pixel of a 60° view 1,000 px tall.
                assert!(
                    drift < 1e-2,
                    "{height}: the point moved {drift} degrees from the pointer"
                );
            }
            let last = (target - pose.pos).length();
            assert!(
                close(last, first * 0.85f64.powi(12), first * 1e-9),
                "{height}: {last} of {first}"
            );
        }
    }

    #[test]
    fn a_tilt_keeps_the_distance_and_stays_above_the_horizon() {
        let pivot = geo::ecef(59.33, 18.07, 0.0);
        let mut pose = standing(59.32, 18.07, 1_000.0, 0.0, -45.0);
        let distance = (pose.pos - pivot).length();
        pose.tilt(pivot, 0.7, 0.2);
        assert!(close((pose.pos - pivot).length(), distance, 1e-6));
        for _ in 0..200 {
            pose.tilt(pivot, 0.0, 0.05);
        }
        let elevation = (pose.pos - pivot).normalize().dot(geo::up(pivot)).asin();
        assert!(elevation >= TILT_LOWEST - 1e-9, "{elevation}");
        for _ in 0..200 {
            pose.tilt(pivot, 0.0, -0.05);
        }
        let elevation = (pose.pos - pivot).normalize().dot(geo::up(pivot)).asin();
        assert!(elevation <= TILT_HIGHEST + 1e-9, "{elevation}");
    }

    #[test]
    fn a_look_turns_in_place_and_keeps_the_horizon_level() {
        let mut pose = standing(59.33, 18.07, 300.0, 0.0, -30.0);
        let at = pose.pos;
        pose.look(0.5, 0.1);
        pose.level();
        assert_eq!(pose.pos, at);
        assert!(
            close(pose.heading(), 360.0 - 0.5f64.to_degrees(), 1e-6),
            "{}",
            pose.heading()
        );
        assert!(pose.right().dot(geo::up(pose.pos)).abs() < 1e-9);
    }
}
