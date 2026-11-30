//! Which entities' labels fit on the screen. Each frame the labels are placed in order, and
//! one whose box would overlap a label already placed is left out: its entity shows its
//! dot alone. The order is the selected entity, then labels shown the frame before, then
//! the entities nearest the camera, so a label stays put while others pass it. A label left
//! out returns once its box clears the others by `CLEAR_PX`, so it does not blink at the
//! edge. A box is measured from the label's length, as the page draws it beside the dot.
use std::collections::BTreeSet;

/// How far a label left out must clear the others before it returns, CSS pixels.
pub const CLEAR_PX: f32 = 4.0;
/// The page's label beside its dot: where it starts right of the point, its height, the
/// width of a character at its 12 px and its padding and edge, CSS pixels. A character is
/// taken at the widest common width, so a box is never smaller than its label.
const START_PX: f32 = 11.0;
const HEIGHT_PX: f32 = 20.0;
const CHAR_PX: f32 = 7.5;
const FRAME_PX: f32 = 17.0;

/// An entity whose point is on the screen.
#[derive(Debug, Clone)]
pub struct Candidate<'a> {
    pub id: &'a str,
    /// Its point, CSS pixels from the top left.
    pub at: (f32, f32),
    /// Characters in its label.
    pub chars: usize,
    pub selected: bool,
    /// Metres from the camera.
    pub distance: f64,
}

/// A label's box: left, top, right, bottom.
fn label_box(candidate: &Candidate, grow: f32) -> [f32; 4] {
    let (x, y) = candidate.at;
    let width = FRAME_PX + CHAR_PX * candidate.chars as f32;
    [
        x + START_PX - grow,
        y - HEIGHT_PX / 2.0 - grow,
        x + START_PX + width + grow,
        y + HEIGHT_PX / 2.0 + grow,
    ]
}

fn overlap(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// The ids whose labels show this frame, given those that showed the frame before.
pub fn fitting(candidates: &[Candidate], before: &BTreeSet<String>) -> BTreeSet<String> {
    let mut order: Vec<&Candidate> = candidates.iter().collect();
    order.sort_by(|a, b| {
        b.selected
            .cmp(&a.selected)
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
        if candidate.selected || !placed.iter().any(|box_| overlap(&wanted, box_)) {
            placed.push(label_box(candidate, 0.0));
            shown.insert(candidate.id.to_owned());
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, x: f32, y: f32, distance: f64) -> Candidate<'_> {
        Candidate {
            id,
            at: (x, y),
            chars: 5,
            selected: false,
            distance,
        }
    }

    fn ids(shown: &BTreeSet<String>) -> Vec<&str> {
        shown.iter().map(String::as_str).collect()
    }

    #[test]
    fn labels_apart_all_show() {
        let shown = fitting(
            &[at("a", 100.0, 100.0, 50.0), at("b", 100.0, 200.0, 10.0)],
            &BTreeSet::new(),
        );
        assert_eq!(ids(&shown), ["a", "b"]);
    }

    #[test]
    fn of_two_overlapping_labels_the_nearer_shows() {
        let shown = fitting(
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
        let shown = fitting(&[far.clone(), near.clone()], &BTreeSet::new());
        assert_eq!(ids(&shown), ["far"]);
        // Even over a label that showed before.
        let before = BTreeSet::from(["near".to_owned()]);
        assert_eq!(ids(&fitting(&[far, near], &before)), ["far"]);
    }

    #[test]
    fn a_shown_label_stays_while_a_nearer_one_passes_it() {
        let before = BTreeSet::from(["far".to_owned()]);
        let shown = fitting(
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
        let width = FRAME_PX + CHAR_PX * 5.0;
        // Two labels on one line, the second starting `gap` after the first ends.
        let pair = |gap: f32| {
            [
                at("a", 100.0, 100.0, 1.0),
                at("b", 100.0 + width + gap, 100.0, 2.0),
            ]
        };
        let before = BTreeSet::from(["a".to_owned()]);
        assert_eq!(
            ids(&fitting(&pair(2.0), &before)),
            ["a"],
            "2 px is not clear"
        );
        assert_eq!(ids(&fitting(&pair(6.0), &before)), ["a", "b"], "6 px is");
        // Once shown, it stays down to touching.
        let both = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
        assert_eq!(ids(&fitting(&pair(0.5), &both)), ["a", "b"]);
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
        let shown = fitting(&swarm, &BTreeSet::new());
        assert_eq!(ids(&shown), ["red-1"], "the nearest");
    }
}
