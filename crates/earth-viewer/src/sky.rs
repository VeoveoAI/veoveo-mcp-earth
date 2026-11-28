//! The sky behind the tiles (`sky.wesl`): a gradient from the length of each view ray
//! inside a thin shell of air over the Earth, drawn at the far plane so any tile covers it.
//! The host sets [`SkyView`] from the camera every frame.
use bevy::{
    asset::{RenderAssetUsages, uuid_handle},
    camera::visibility::NoFrustumCulling,
    mesh::{MeshVertexBufferLayoutRef, PrimitiveTopology},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::{Shader, ShaderRef},
};

const SHADER: Handle<Shader> = uuid_handle!("3c1f7a52-8e0d-4b6a-9f3e-5d2b7c41e9a8");

/// Where the sky is seen from: the local vertical in the world frame, and the height above
/// the ellipsoid in metres.
#[derive(Resource, Clone, Copy, PartialEq, Default, Debug)]
pub struct SkyView {
    pub up: Vec3,
    pub height_m: f32,
}

pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        let _ = app.world_mut().resource_mut::<Assets<Shader>>().insert(
            SHADER.id(),
            Shader::from_wesl(include_str!("sky.wesl"), "earth_viewer/sky.wesl"),
        );
        app.add_plugins(MaterialPlugin::<SkyMaterial>::default())
            .init_resource::<SkyView>()
            .add_systems(Startup, spawn)
            .add_systems(PostUpdate, follow);
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone)]
struct SkyMaterial {
    #[uniform(0)]
    sky: SkyUniform,
}

#[derive(ShaderType, Clone, Copy, Default, PartialEq)]
struct SkyUniform {
    up: Vec3,
    height: f32,
}

impl Material for SkyMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.vertex.buffers = vec![
            layout
                .0
                .get_layout(&[Mesh::ATTRIBUTE_POSITION.at_shader_location(0)])?,
        ];
        descriptor.primitive.cull_mode = None;
        // At the far plane, under whatever the tiles drew, and never in their way.
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_write_enabled = Some(false);
        }
        Ok(())
    }
}

#[derive(Resource)]
struct Sky(Handle<SkyMaterial>);

fn spawn(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<SkyMaterial>>,
) {
    let triangle = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![[-1.0, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]],
    );
    let material = materials.add(SkyMaterial {
        sky: SkyUniform::default(),
    });
    commands.spawn((
        Mesh3d(meshes.add(triangle)),
        MeshMaterial3d(material.clone()),
        Transform::IDENTITY,
        NoFrustumCulling,
    ));
    commands.insert_resource(Sky(material));
}

fn follow(view: Res<SkyView>, sky: Option<Res<Sky>>, mut materials: ResMut<Assets<SkyMaterial>>) {
    let Some(sky) = sky else {
        return;
    };
    let next = SkyUniform {
        up: view.up,
        height: view.height_m,
    };
    if materials
        .get(&sky.0)
        .is_some_and(|material| material.sky != next)
        && let Some(mut material) = materials.get_mut(&sky.0)
    {
        material.sky = next;
    }
}
