//! Which entities' labels show. Labels are off by default: the selected entity's label and
//! the label of the entity under the pointer show. With every label on, the labels are
//! placed in order each frame, and one whose box would overlap a label already placed is
//! left out: its entity shows its dot alone. The order is the selected entity and the one
//! under the pointer, whose labels always show, then labels shown the frame before, then
//! the entities nearest the camera, so a label stays put while others pass it. A label left
//! out returns once its box clears the others by `CLEAR_PX`, so it does not blink at the
//! edge. A box is the label's drawn size, beside its dot as the page draws it.
use std::collections::BTreeSet;

/// How far a label left out must clear the others before it returns, CSS pixels.
pub const CLEAR_PX: f32 = 4.0;
/// Where the page starts a label right of its entity's point: half the dot and the gap
/// after it, for a dot and for a selected entity's larger dot, CSS pixels.
const START_PX: f32 = 11.0;
const SELECTED_START_PX: f32 = 13.0;

/// An entity whose point is on the screen.
#[derive(Debug, Clone)]
pub struct Candidate<'a> {
    pub id: &'a str,
    /// Its point, CSS pixels from the top left.
    pub at: (f32, f32),
    /// Its label's drawn width and height, CSS pixels.
    pub size: (f32, f32),
    pub selected: bool,
    /// Under the pointer.
    pub hovered: bool,
    /// Metres from the camera.
    pub distance: f64,
}

impl Candidate<'_> {
    /// Whose label shows whatever else does.
    fn pinned(&self) -> bool {
        self.selected || self.hovered
    }
}

/// A label's box, grown by `grow` on every side: left, top, right, bottom.
fn label_box(candidate: &Candidate, grow: f32) -> [f32; 4] {
    let (x, y) = candidate.at;
    let (width, height) = candidate.size;
    let start = x + if candidate.selected {
        SELECTED_START_PX
    } else {
        START_PX
    };
    [
        start - grow,
        y - height / 2.0 - grow,
        start + width + grow,
        y + height / 2.0 + grow,
    ]
}

fn overlap(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// The ids whose labels show this frame, given those that showed the frame before and
/// whether every label is on.
pub fn fitting(
    candidates: &[Candidate],
    before: &BTreeSet<String>,
    every: bool,
) -> BTreeSet<String> {
    let mut order: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| every || candidate.pinned())
        .collect();
    order.sort_by(|a, b| {
        b.selected
            .cmp(&a.selected)
            .then_with(|| b.hovered.cmp(&a.hovered))
            .then_with(|| before.contains(b.id).cmp(&before.contains(a.id)))
            .then_with(|| a.distance.total_cmp(&b.distance))
            .then_with(|| a.id.cmp(b.id))
    });
    let mut placed: Vec<[f32; 4]> = Vec::new();
    let mut shown = BTreeSet::new();
    for candidate in order {
        let grow = if before.contains(candidate.id) {
            0.0
        } else {
            CLEAR_PX
        };
        let wanted = label_box(candidate, grow);
        if candidate.pinned() || !placed.iter().any(|box_| overlap(&wanted, box_)) {
            placed.push(label_box(candidate, 0.0));
            shown.insert(candidate.id.to_owned());
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A label as the page draws "Red 1": 48 by 22 pixels.
    const SIZE: (f32, f32) = (48.0, 22.0);

    fn at(id: &str, x: f32, y: f32, distance: f64) -> Candidate<'_> {
        Candidate {
            id,
            at: (x, y),
            size: SIZE,
            selected: false,
            hovered: false,
            distance,
        }
    }

    fn ids(shown: &BTreeSet<String>) -> Vec<&str> {
        shown.iter().map(String::as_str).collect()
    }

    fn every(candidates: &[Candidate], before: &BTreeSet<String>) -> BTreeSet<String> {
        fitting(candidates, before, true)
    }

    #[test]
    fn labels_apart_all_show() {
        let shown = every(
            &[at("a", 100.0, 100.0, 50.0), at("b", 100.0, 200.0, 10.0)],
            &BTreeSet::new(),
        );
        assert_eq!(ids(&shown), ["a", "b"]);
    }

    #[test]
    fn of_two_overlapping_labels_the_nearer_shows() {
        let shown = every(
            &[
                at("far", 100.0, 100.0, 900.0),
                at("near", 110.0, 105.0, 300.0),
            ],
            &BTreeSet::new(),
        );
        assert_eq!(ids(&shown), ["near"]);
    }

    #[test]
    fn the_selected_label_always_shows() {
        let mut far = at("far", 100.0, 100.0, 900.0);
        far.selected = true;
        let near = at("near", 110.0, 105.0, 300.0);
        let shown = every(&[far.clone(), near.clone()], &BTreeSet::new());
        assert_eq!(ids(&shown), ["far"]);
        // Even over a label that showed before.
        let before = BTreeSet::from(["near".to_owned()]);
        assert_eq!(ids(&every(&[far, near], &before)), ["far"]);
    }

    #[test]
    fn a_shown_label_stays_while_a_nearer_one_passes_it() {
        let before = BTreeSet::from(["far".to_owned()]);
        let shown = every(
            &[
                at("far", 100.0, 100.0, 900.0),
                at("near", 110.0, 105.0, 300.0),
            ],
            &before,
        );
        assert_eq!(ids(&shown), ["far"]);
    }

    #[test]
    fn a_label_left_out_returns_only_once_clear() {
        // Two labels on one line, the second starting `gap` after the first ends.
        let pair = |gap: f32| {
            [
                at("a", 100.0, 100.0, 1.0),
                at("b", 100.0 + SIZE.0 + gap, 100.0, 2.0),
            ]
        };
        let before = BTreeSet::from(["a".to_owned()]);
        assert_eq!(ids(&every(&pair(2.0), &before)), ["a"], "2 px is not clear");
        assert_eq!(ids(&every(&pair(6.0), &before)), ["a", "b"], "6 px is");
        // Once shown, it stays down to touching.
        let both = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
        assert_eq!(ids(&every(&pair(0.5), &both)), ["a", "b"]);
    }

    #[test]
    fn a_tight_swarm_shows_one_label_per_place() {
        // Eight labels a few pixels apart, as a swarm seen from far away.
        let names: Vec<String> = (1..=8).map(|i| format!("red-{i}")).collect();
        let swarm: Vec<Candidate> = names
            .iter()
            .enumerate()
            .map(|(i, id)| at(id, 500.0 + i as f32 * 3.0, 300.0 + i as f32 * 2.0, i as f64))
            .collect();
        let shown = every(&swarm, &BTreeSet::new());
        assert_eq!(ids(&shown), ["red-1"], "the nearest");
    }

    #[test]
    fn a_selected_entitys_larger_dot_moves_its_label_right() {
        // `a` is placed first either way. `b`'s new label, grown by `CLEAR_PX`, ends at 112:
        // over `a`'s beside a plain dot, which starts at 111, and clear of it beside a
        // selected entity's dot, which starts at 113.
        let before = BTreeSet::from(["a".to_owned()]);
        let mut a = at("a", 100.0, 100.0, 9.0);
        let b = at("b", 49.0, 100.0, 1.0);
        assert_eq!(ids(&every(&[a.clone(), b.clone()], &before)), ["a"]);
        a.selected = true;
        assert_eq!(ids(&every(&[a, b], &before)), ["a", "b"]);
    }

    #[test]
    fn with_labels_off_only_the_selected_and_the_one_under_the_pointer_show() {
        let mut selected = at("selected", 100.0, 100.0, 900.0);
        selected.selected = true;
        let mut hovered = at("hovered", 110.0, 105.0, 800.0);
        hovered.hovered = true;
        let others = [
            at("near", 100.0, 300.0, 10.0),
            at("apart", 600.0, 600.0, 20.0),
        ];
        let mut all = vec![selected, hovered];
        all.extend(others);
        let before = BTreeSet::from(["near".to_owned()]);
        assert_eq!(
            ids(&fitting(&all, &before, false)),
            ["hovered", "selected"],
            "both, though they overlap, and nothing else"
        );
        assert_eq!(
            ids(&fitting(&all, &before, true)),
            ["apart", "hovered", "near", "selected"]
        );
    }
}
