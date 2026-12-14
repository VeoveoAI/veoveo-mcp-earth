//! The basemap stays unlit. Its simulation material samples Bevy's rover shadow maps.

fn cast_shadows(normal_depth: bool, visuals: usize, pending: u32, unavailable: u32) -> bool {
    normal_depth && visuals > pending.saturating_add(unavailable) as usize
}

fn receives_shadows(root: u64, set: u64, unlit: bool, opaque: bool) -> bool {
    root == set && unlit && opaque
}

#[cfg(target_arch = "wasm32")]
mod render {
    use bevy::{
        asset::uuid_handle,
        pbr::{ExtendedMaterial, MaterialExtension},
        platform::collections::HashMap,
        prelude::*,
        render::render_resource::AsBindGroup,
        shader::{Shader, ShaderRef},
    };
    use bevy_3d_tiles::{TileGeometry, Tiles3dSet, Tiles3dSets};

    use crate::globe::Globe;

    /// The sun sees only admitted GLB meshes during normal-depth simulation.
    pub(crate) const CASTER_LAYER: usize = 9;
    const TILE_SHADER: Handle<Shader> = uuid_handle!("ba16ca5e-067f-473b-8230-fd3654cd58dc");

    #[derive(Resource, Default)]
    pub(crate) struct SimulationShadows {
        pub(crate) visuals: usize,
        active: bool,
    }

    impl SimulationShadows {
        pub(crate) fn update(
            &mut self,
            normal_depth: bool,
            pending: u32,
            unavailable: u32,
        ) -> bool {
            self.active = super::cast_shadows(normal_depth, self.visuals, pending, unavailable);
            self.active
        }
    }

    pub(crate) fn install(app: &mut App) {
        let mut shaders = app.world_mut().resource_mut::<Assets<Shader>>();
        let _ = shaders.insert(
            TILE_SHADER.id(),
            Shader::from_wesl(
                include_str!("simulation_tile.wesl"),
                "earth_viewer/simulation_tile.wesl",
            ),
        );
        app.init_resource::<SimulationShadows>()
            .add_plugins(MaterialPlugin::<ShadowedTile>::default())
            .add_systems(Update, extend_basemap.after(Tiles3dSet::Drive));
    }

    #[derive(Asset, TypePath, AsBindGroup, Clone)]
    struct TileShadow {}

    impl MaterialExtension for TileShadow {
        fn fragment_shader() -> ShaderRef {
            TILE_SHADER.into()
        }

        fn enable_shadows() -> bool {
            false
        }
    }

    type ShadowedTile = ExtendedMaterial<StandardMaterial, TileShadow>;

    fn extend_basemap(
        (shadows, globe, sets): (Res<SimulationShadows>, Res<Globe>, Res<Tiles3dSets>),
        tiles: Query<(Entity, &TileGeometry, &MeshMaterial3d<StandardMaterial>)>,
        materials: Res<Assets<StandardMaterial>>,
        mut events: MessageReader<AssetEvent<StandardMaterial>>,
        mut extended: ResMut<Assets<ShadowedTile>>,
        mut shared: Local<HashMap<AssetId<StandardMaterial>, Handle<ShadowedTile>>>,
        mut commands: Commands,
    ) {
        // The tile cache owns the base handles. An extension shares each base's textures and
        // drops its cached handle when that base leaves the tile cache.
        for event in events.read() {
            if let AssetEvent::Unused { id } | AssetEvent::Removed { id } = event {
                shared.remove(id);
            }
        }
        if !shadows.active {
            return;
        }
        let Some(root) = globe.basemap_id(&sets) else {
            return;
        };
        for (entity, tile, material) in &tiles {
            let Some(base) = materials.get(&material.0) else {
                continue;
            };
            if !super::receives_shadows(
                root,
                tile.set_id,
                base.unlit,
                base.alpha_mode == AlphaMode::Opaque,
            ) {
                continue;
            }
            let handle = shared.entry(material.0.id()).or_insert_with(|| {
                extended.add(ShadowedTile {
                    base: base.clone(),
                    extension: TileShadow {},
                })
            });
            commands
                .entity(entity)
                .remove::<MeshMaterial3d<StandardMaterial>>()
                .insert(MeshMaterial3d(handle.clone()));
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) use render::{CASTER_LAYER, SimulationShadows, install};

#[cfg(test)]
mod tests {
    use super::{cast_shadows, receives_shadows};

    #[test]
    fn only_normal_depth_with_an_available_visual_enables_the_sun_shadow_pass() {
        assert!(cast_shadows(true, 3, 1, 1));
        assert!(!cast_shadows(true, 2, 1, 1));
        assert!(!cast_shadows(true, 0, 0, 0));
        assert!(!cast_shadows(false, 3, 0, 0));
    }

    #[test]
    fn only_opaque_unlit_basemap_primitives_get_the_receiver_material() {
        assert!(receives_shadows(4, 4, true, true));
        assert!(!receives_shadows(4, 5, true, true));
        assert!(!receives_shadows(4, 4, false, true));
        assert!(!receives_shadows(4, 4, true, false));
    }
}
