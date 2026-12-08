//! When the page shows an entity: the driver's clock mapped onto the page's real clock by
//! the smallest gap seen between a pose's `t` and its arrival, and a delay behind that
//! which covers how late its poses lately arrive. A pose is late by its gap less the
//! smallest one, and the delay must cover that plus the time since the pose before it, or
//! the entity would reach its newest pose and wait. The need holds for 10 seconds after a
//! pose raised it and then halves every 10 seconds, and the shown delay follows it at a
//! tenth of real time, so the shown time never steps back. A feed that paused, as a hidden
//! page's does, resumes: the clock starts over from its next pose, keeping the offset, so
//! the pause is taken neither for lateness nor for the time between poses.

use bevy::time::{Real, Time};

/// The page's real time as this frame runs, seconds since the app started. Not `Time<Real>`'s
/// elapsed time, which is when the previous frame finished drawing: after the page was
/// hidden, that is from before it was hidden, and a pose taken in the first frame back
/// would seem to arrive before it was sent.
pub fn page_now(time: &Time<Real>) -> f64 {
    time.startup().elapsed().as_secs_f64()
}

/// The least an entity is shown behind its newest pose, seconds.
pub const MIN_DELAY_S: f64 = 0.1;
/// How long the delay poses need holds after a pose raised it, and then takes to halve,
/// seconds.
const HOLDS_S: f64 = 10.0;
const HALVES_S: f64 = 10.0;
/// How fast the shown delay follows its need: seconds of delay per second of real time.
const SLEW: f64 = 0.1;

/// One entity's clock.
#[derive(Debug, Clone, Default)]
pub struct Timing {
    /// The smallest page time minus driver time seen.
    offset: Option<f64>,
    /// The newest pose's driver time.
    newest: Option<f64>,
    /// The most delay a pose lately needed, and when a pose raised it, page time.
    need: f64,
    need_at: f64,
    /// The delay shown at `shown_at`, page time.
    delay: Option<f64>,
    shown_at: f64,
}

impl Timing {
    /// A pose of driver time `t` arrived at page time `now`.
    pub fn arrived(&mut self, t: f64, now: f64) {
        let gap = now - t;
        let offset = self.offset.map_or(gap, |offset| offset.min(gap));
        self.offset = Some(offset);
        let since = self.newest.map_or(0.0, |newest| (t - newest).max(0.0));
        self.newest = Some(self.newest.map_or(t, |newest| newest.max(t)));
        let need = gap - offset + since;
        if need >= self.need_at(now) {
            self.need = need;
            self.need_at = now;
        }
    }

    fn need_at(&self, now: f64) -> f64 {
        let released = (now - self.need_at - HOLDS_S).max(0.0);
        self.need * 0.5f64.powf(released / HALVES_S)
    }

    /// The feed paused, and of its poses meanwhile only the newest follows: the clock starts
    /// over from the next pose, keeping how the driver's times map onto the page's.
    pub fn resume(&mut self) {
        *self = Self {
            offset: self.offset,
            ..Self::default()
        };
    }

    /// The driver time to show at page time `now`; none before the first pose. Called once
    /// a frame: the delay moves toward its need by the time since the last call.
    pub fn shown(&mut self, now: f64) -> Option<f64> {
        let offset = self.offset?;
        let need = self.need_at(now).max(MIN_DELAY_S);
        let delay = match self.delay {
            None => need,
            Some(delay) => {
                let step = SLEW * (now - self.shown_at).max(0.0);
                delay + (need - delay).clamp(-step, step)
            }
        };
        self.delay = Some(delay);
        self.shown_at = now;
        Some(now - offset - delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Poses every `every` seconds of driver time for `seconds`, each arriving `late(i)`
    /// after the fastest, or never when that is none; the page draws at 120 frames a
    /// second. The driver times the entity was shown at, and how many frames after the
    /// first `settle` seconds found no pose at or after that time.
    fn run(
        every: f64,
        seconds: f64,
        settle: f64,
        late: impl Fn(usize) -> Option<f64>,
    ) -> (Vec<f64>, usize) {
        let mut timing = Timing::default();
        let mut poses: Vec<(f64, f64)> = (0..)
            .map(|i| i as f64 * every)
            .take_while(|t| *t < seconds)
            .enumerate()
            .filter_map(|(i, t)| late(i).map(|late| (t, t + 0.05 + late)))
            .collect();
        poses.sort_by(|a, b| a.1.total_cmp(&b.1));
        let (mut shown, mut waiting) = (Vec::new(), 0);
        let mut next = 0;
        for frame in 0..(seconds * 120.0) as usize {
            let now = frame as f64 / 120.0;
            while next < poses.len() && poses[next].1 <= now {
                timing.arrived(poses[next].0, now);
                next += 1;
            }
            if let Some(at) = timing.shown(now) {
                // Within a nanosecond is the same moment, past floating point's rounding.
                if now > settle && !poses[..next].iter().any(|pose| pose.0 >= at - 1e-9) {
                    waiting += 1;
                }
                shown.push(at);
            }
        }
        (shown, waiting)
    }

    #[test]
    fn a_steady_stream_is_shown_the_least_behind() {
        let mut timing = Timing::default();
        for i in 0..300 {
            let t = f64::from(i) / 30.0;
            timing.arrived(t, t + 0.05);
        }
        let at = timing.shown(10.0 + 0.05).unwrap();
        assert!((10.0 - at - MIN_DELAY_S).abs() < 1e-9, "{at}");
    }

    #[test]
    fn late_poses_raise_the_delay_until_none_is_waited_for() {
        // As measured through the deployed path: every sixth pose up to 90 ms late, and two
        // in every fifteen lost.
        let late = |i: usize| -> Option<f64> {
            match (i % 15, i % 6) {
                (7 | 8, _) => None,
                (_, 0) => Some(0.09),
                _ => Some(0.0),
            }
        };
        let (_, steady) = run(1.0 / 30.0, 30.0, 0.0, |i| {
            Some(if i % 6 == 0 { 0.05 } else { 0.0 })
        });
        assert_eq!(
            steady, 0,
            "lateness within the least delay is never waited for"
        );
        let (shown, waiting) = run(1.0 / 30.0, 30.0, 3.0, late);
        assert_eq!(waiting, 0, "after three seconds no frame waits");
        for pair in shown.windows(2) {
            assert!(pair[1] >= pair[0], "the shown time never steps back");
        }
    }

    #[test]
    fn the_delay_comes_back_down_when_the_stream_steadies() {
        let mut timing = Timing::default();
        timing.arrived(0.0, 0.05);
        timing.arrived(1.0 / 30.0, 0.05 + 1.0 / 30.0 + 0.3);
        let mut now = 0.5;
        let mut first = None;
        while now < 60.0 {
            let at = timing.shown(now).unwrap();
            first.get_or_insert(now - at);
            now += 1.0 / 120.0;
        }
        let late = now - timing.shown(now).unwrap() - 0.05;
        assert!(first.unwrap() > 0.3, "{first:?}");
        assert!((late - MIN_DELAY_S).abs() < 1e-3, "{late}");
    }

    #[test]
    fn a_resumed_feed_is_shown_the_least_behind_from_its_next_pose() {
        // 30 poses a second, each 50 ms after its time, for 10 seconds; then 60 seconds in
        // which the page drew nothing and kept only the newest pose; then the feed again.
        let every = 1.0 / 30.0;
        let arrives = |i: usize| i as f64 * every + 0.05;
        let mut timing = Timing::default();
        let mut next = 0;
        for frame in 0..1200 {
            let now = f64::from(frame) / 120.0;
            while arrives(next) <= now {
                timing.arrived(next as f64 * every, now);
                next += 1;
            }
            timing.shown(now);
        }
        let back = 70.0;
        while arrives(next + 1) <= back {
            next += 1;
        }
        timing.resume();
        timing.arrived(next as f64 * every, back);
        next += 1;
        let mut before = f64::MIN;
        for frame in 0..1200 {
            let now = back + f64::from(frame) / 120.0;
            while arrives(next) <= now {
                timing.arrived(next as f64 * every, now);
                next += 1;
            }
            let at = timing.shown(now).unwrap();
            let newest = (next - 1) as f64 * every;
            assert!(at <= newest + 1e-9, "waits at {now}: {at} past {newest}");
            assert!(
                newest - at <= MIN_DELAY_S + 1e-9,
                "behind at {now}: {at} of {newest}"
            );
            assert!(at >= before, "steps back at {now}");
            before = at;
        }
    }

    #[test]
    fn the_page_s_time_is_now_and_not_when_the_last_frame_finished() {
        // The last frame finished a second after start, and the page was then hidden for a
        // minute: Bevy's real time still says one second.
        let startup = bevy::platform::time::Instant::now() - std::time::Duration::from_secs(61);
        let mut time = Time::<Real>::new(startup);
        time.update_with_instant(startup);
        time.update_with_instant(startup + std::time::Duration::from_secs(1));
        assert!((time.elapsed_secs_f64() - 1.0).abs() < 1e-9);
        assert!(page_now(&time) >= 61.0, "{}", page_now(&time));
    }
}
