use bevy::{camera::visibility::VisibilitySystems, prelude::*, transform::TransformSystems};
use veoveo_mcp_sim::{
    api::replay::Replay,
    link_visuals::{LinkAppearance, LinkInspector, LinkSample, VisibleGeometry},
};

use super::{Part, SimulationView, Source, element, text};
use crate::{
    EarthStatus, GeoAnchor, WorldFrame,
    globe::{Globe, PickTiles, surface_under},
    simulation_window::{SurfaceGap, loaded_tile_gap, sim_ground_gap},
};

const PANEL: &str = "simulation-inspection";
const SELECT: &str = "simulation-inspection-link";
const REFRESH: &str = "simulation-inspection-refresh";
const STATUS: &str = "simulation-inspection-status";
const VALUES: &str = "simulation-inspection-values";
const POSITION: &str = "simulation-inspection-position";
const ROTATION: &str = "simulation-inspection-rotation";
const GEOMETRY: &str = "simulation-inspection-geometry";
const COLLIDER: &str = "simulation-inspection-collider";
const VISUAL: &str = "simulation-inspection-visual";
const COLLIDER_GROUND: &str = "simulation-inspection-collider-ground";
const VISUAL_GROUND: &str = "simulation-inspection-visual-ground";

#[derive(Component)]
pub(super) struct InspectionCollider(pub Entity);

#[derive(PartialEq, Eq)]
struct Selection {
    index: usize,
    tick: u32,
    appearance: LinkAppearance,
}

struct Inspection {
    selection: Selection,
    sample: Option<LinkSample>,
}

type Terrain<'w, 's> = (Res<'w, Globe>, Res<'w, WorldFrame>, PickTiles<'w, 's>);

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PostUpdate,
        show_inspection
            .after(TransformSystems::Propagate)
            .after(VisibilitySystems::VisibilityPropagate)
            .run_if(resource_exists::<SimulationView>),
    );
}

pub(super) fn show_links(replay: &Replay) {
    let Some(select) = element(SELECT) else {
        return;
    };
    let Some(document) = select.owner_document() else {
        return;
    };
    let links = replay.vehicles.iter().flat_map(|vehicle| {
        vehicle
            .parts
            .iter()
            .map(|part| (&vehicle.entity, &part.link))
    });
    let mut found = false;
    for (index, (vehicle, link)) in links.enumerate() {
        let Ok(option) = document.create_element("option") else {
            return;
        };
        let _ = option.set_attribute("value", &index.to_string());
        option.set_text_content(Some(&format!("{vehicle} · {link}")));
        let _ = select.append_child(&option);
        found = true;
    }
    if found && let Some(panel) = element(PANEL) {
        let _ = panel.remove_attribute("hidden");
    }
}

fn show_inspection(
    view: Res<SimulationView>,
    status: Res<EarthStatus>,
    links: Query<(Entity, &Part, &InspectionCollider, &ChildOf)>,
    anchors: Query<&GlobalTransform, With<GeoAnchor>>,
    inspector: LinkInspector,
    (globe, world_frame, tiles): Terrain,
    mut cached: Local<Option<Inspection>>,
) {
    let open = element(PANEL).is_some_and(|panel| panel.has_attribute("open"));
    let Source::Recording(replay) = &view.source else {
        return;
    };
    if !open {
        if cached.take().is_some() {
            clear("Sampling link…");
            set_attribute(VALUES, "data-pending", true);
        }
        return;
    }
    let pending = element(VALUES).is_some_and(|values| values.has_attribute("data-pending"));
    let ready = !view.playing && *status == EarthStatus::Ready;
    set_attribute(SELECT, "disabled", !ready);
    set_attribute(REFRESH, "disabled", !ready);
    if !ready {
        let message = if view.playing {
            "Pause playback to inspect a link."
        } else {
            "The geographic view is unavailable."
        };
        if cached.take().is_some() || pending {
            clear(message);
        } else {
            text(STATUS, message);
        }
        return;
    }
    let Some(index) = element(SELECT)
        .and_then(|select| js_sys::Reflect::get(&select, &"value".into()).ok())
        .and_then(|value| value.as_string()?.parse::<usize>().ok())
    else {
        *cached = None;
        clear("Choose a vehicle link.");
        return;
    };
    let tick = view.sample.floor() as u32;
    let Some((link, _, collider, parent)) = links
        .iter()
        .find(|(_, part, _, _)| matches!(part, Part::Link(part_index) if *part_index == index))
    else {
        *cached = None;
        clear(&format!("Link unavailable at tick {tick}."));
        return;
    };
    let Ok(anchor) = anchors.get(parent.parent()) else {
        *cached = None;
        clear("The geographic anchor is unavailable.");
        return;
    };
    let selection = Selection {
        index,
        tick,
        appearance: inspector.appearance(link, collider.0),
    };
    let world_from_local = anchor.affine();
    let changed = cached
        .as_ref()
        .is_none_or(|cached| cached.selection != selection);
    if changed {
        let sample = replay
            .vehicles
            .iter()
            .flat_map(|vehicle| &vehicle.parts)
            .nth(index)
            .and_then(|part| {
                inspector.sample(link, collider.0, &part.geometry, world_from_local.inverse())
            });
        *cached = Some(Inspection { selection, sample });
    }
    if !changed && !pending {
        return;
    }
    let Some(sample) = cached.as_ref().and_then(|cached| cached.sample.as_ref()) else {
        clear(&format!("Link unavailable at tick {tick}."));
        return;
    };
    let ecef_from_local =
        world_frame.world_from_ecef.inverse() * Mat4::from(world_from_local).as_dmat4();
    let terrain_gap = |point| {
        loaded_tile_gap(point, ecef_from_local, |lat, lon| {
            surface_under(&globe, &tiles, lat, lon)
        })
    };
    let [x, y, z] = sample.translation_m;
    let [qx, qy, qz, qw] = sample.rotation_xyzw;
    text(POSITION, &format!("{x:.4}, {y:.4}, {z:.4} m"));
    text(ROTATION, &format!("{qx:.6}, {qy:.6}, {qz:.6}, {qw:.6}"));
    text(
        GEOMETRY,
        match sample.geometry {
            VisibleGeometry::Glb => "Loaded GLB",
            VisibleGeometry::Collider => "Collision primitive",
            VisibleGeometry::Absent => "No visible geometry",
        },
    );
    show_gap(COLLIDER, terrain_gap(sample.collider_lowest_m));
    show_gap(VISUAL, terrain_gap(sample.visual_lowest_m));
    let ground = replay.ground.as_ref();
    show_gap(
        COLLIDER_GROUND,
        sim_ground_gap(sample.collider_lowest_m, ground),
    );
    show_gap(
        VISUAL_GROUND,
        sim_ground_gap(sample.visual_lowest_m, ground),
    );
    text(STATUS, &format!("Held at tick {tick}"));
    set_attribute(VALUES, "data-pending", false);
    set_attribute(VALUES, "hidden", false);
}

fn show_gap(id: &str, gap: SurfaceGap) {
    match gap {
        SurfaceGap::MissingGeometry => text(id, "Geometry unavailable"),
        SurfaceGap::OutsideGround => text(id, "Outside Sim ground"),
        SurfaceGap::MissingTile => text(id, "No loaded tile at this point"),
        SurfaceGap::Measured(gap) => text(id, &format!("{gap:+.3} m")),
    }
}

fn clear(message: &str) {
    set_attribute(VALUES, "hidden", true);
    set_attribute(VALUES, "data-pending", false);
    for id in [
        POSITION,
        ROTATION,
        GEOMETRY,
        COLLIDER,
        VISUAL,
        COLLIDER_GROUND,
        VISUAL_GROUND,
    ] {
        text(id, "");
    }
    text(STATUS, message);
}

fn set_attribute(id: &str, name: &str, enabled: bool) {
    if let Some(element) = element(id)
        && element.has_attribute(name) != enabled
    {
        let _ = element.toggle_attribute_with_force(name, enabled);
    }
}
