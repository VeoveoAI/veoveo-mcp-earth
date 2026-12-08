//! Shapes on the globe: lines, areas and volumes a scene's entities may be, drawn in their
//! tint, white without one. A line is 2 CSS pixels wide at any distance and opaque; an area
//! is filled at 35% of its tint from both sides and outlined; a volume's walls and caps are
//! filled the same way, outlined at its floor and ceiling. Every mesh is `f32` metres along
//! ECEF's axes from its shape's anchor, placed against the floating origin every frame.
//!
//! An `absolute` shape is drawn where its positions are. A `clampToGround` shape is drawn as
//! columns that paint the tiles' surface (`ground.wesl`): they read the tiles' depth from the
//! surface view (`surface`), which draws the tiles alone, and reach every frame from the
//! lowest to the highest corner of the tiles drawn.
use bevy::{
    asset::{RenderAssetUsages, uuid_handle},
    camera::{primitives::Aabb, visibility::NoFrustumCulling},
    math::{DQuat, DVec3},
    mesh::{Indices, MeshVertexAttribute, MeshVertexBufferLayoutRef, PrimitiveTopology},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, CompareFunction, Face, RenderPipelineDescriptor, ShaderType,
        SpecializedMeshPipelineError, VertexFormat,
    },
    shader::{Shader, ShaderRef},
};
use earth_scene::{Shape, Tint};

use crate::{
    anchor::WorldFrame,
    shape_mesh::{self, FillMesh, GroundMesh, LineMesh},
    surface::SurfaceDepth,
};

const GROUND_SHADER: Handle<Shader> = uuid_handle!("8b1e4f0a-2c57-4d39-9a6e-71c3d5b2e804");
const LINE_SHADER: Handle<Shader> = uuid_handle!("2f6a9c13-7d4e-4b8a-a5f1-c0e93b7d6a21");

const ATTRIBUTE_UP: MeshVertexAttribute =
    MeshVertexAttribute::new("Ground_Up", 988_540_916, VertexFormat::Float32x4);
const ATTRIBUTE_OUT: MeshVertexAttribute =
    MeshVertexAttribute::new("Ground_Out", 988_540_917, VertexFormat::Float32x3);
const ATTRIBUTE_PLANE0: MeshVertexAttribute =
    MeshVertexAttribute::new("Ground_Plane0", 988_540_918, VertexFormat::Float32x4);
const ATTRIBUTE_PLANE1: MeshVertexAttribute =
    MeshVertexAttribute::new("Ground_Plane1", 988_540_919, VertexFormat::Float32x4);
const ATTRIBUTE_PLANE2: MeshVertexAttribute =
    MeshVertexAttribute::new("Ground_Plane2", 988_540_920, VertexFormat::Float32x4);
const ATTRIBUTE_OTHER: MeshVertexAttribute =
    MeshVertexAttribute::new("Line_Other", 988_540_921, VertexFormat::Float32x3);
const ATTRIBUTE_CORNER: MeshVertexAttribute =
    MeshVertexAttribute::new("Line_Corner", 988_540_922, VertexFormat::Float32x2);

/// A line's width, CSS pixels.
const LINE_CSS_PX: f64 = 2.0;
/// How much of its tint an area's fill shows.
const FILL_ALPHA: f32 = 0.35;
/// A shape's colour without a tint.
const UNTINTED: [u8; 3] = [0xff, 0xff, 0xff];
/// The range columns take before any tile is drawn, metres: below the lowest sea and dry
/// land, above the highest summit.
const LOWEST_M: f32 = -500.0;
const HIGHEST_M: f32 = 9_000.0;
/// How far beyond the tiles' range columns reach, metres.
const MARGIN_M: f32 = 10.0;

pub struct ShapesPlugin;

impl Plugin for ShapesPlugin {
    fn build(&self, app: &mut App) {
        let mut shaders = app.world_mut().resource_mut::<Assets<Shader>>();
        let _ = shaders.insert(
            GROUND_SHADER.id(),
            Shader::from_wesl(include_str!("ground.wesl"), "earth_viewer/ground.wesl"),
        );
        let _ = shaders.insert(
            LINE_SHADER.id(),
            Shader::from_wesl(include_str!("line.wesl"), "earth_viewer/line.wesl"),
        );
        app.add_plugins((
            MaterialPlugin::<GroundMaterial>::default(),
            MaterialPlugin::<LineMaterial>::default(),
        ))
        .add_systems(
            PostUpdate,
            stretch.after(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
        );
    }
}

/// A shape on the ground: its columns' colour, a line's width, and the heights they reach.
#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub struct GroundMaterial {
    #[uniform(0)]
    ground: GroundUniform,
    /// The tiles' depth, as the surface view drew them.
    #[texture(1, sample_type = "depth")]
    surface: Handle<Image>,
}

#[derive(ShaderType, Clone, Copy, Default, PartialEq)]
struct GroundUniform {
    color: Vec4,
    width_px: f32,
    low_m: f32,
    high_m: f32,
}

impl Material for GroundMaterial {
    fn vertex_shader() -> ShaderRef {
        GROUND_SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        GROUND_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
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
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            ATTRIBUTE_OUT.at_shader_location(1),
            ATTRIBUTE_PLANE0.at_shader_location(2),
            ATTRIBUTE_PLANE1.at_shader_location(3),
            ATTRIBUTE_PLANE2.at_shader_location(4),
            ATTRIBUTE_UP.at_shader_location(5),
        ])?];
        // Back faces alone: one fragment per pixel of a column, wherever the camera is.
        descriptor.primitive.cull_mode = Some(Face::Front);
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_write_enabled = Some(false);
            depth.depth_compare = Some(CompareFunction::GreaterEqual);
        }
        Ok(())
    }
}

/// A line a fixed width on screen in the air: its colour and width.
#[derive(Asset, TypePath, AsBindGroup, Clone)]
pub struct LineMaterial {
    #[uniform(0)]
    line: LineUniform,
}

#[derive(ShaderType, Clone, Copy, Default, PartialEq)]
struct LineUniform {
    color: Vec4,
    width_px: f32,
}

impl Material for LineMaterial {
    fn vertex_shader() -> ShaderRef {
        LINE_SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        LINE_SHADER.into()
    }

    // Its vertices are pushed on the screen, which a prepass's shader would not do.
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
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            ATTRIBUTE_OTHER.at_shader_location(1),
            ATTRIBUTE_CORNER.at_shader_location(2),
        ])?];
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// A shape's root: placed at its anchor against the floating origin every frame, its meshes
/// beneath it.
#[derive(Component)]
pub struct Anchored(pub DVec3);

/// The physical pixels of a CSS pixel.
fn device_pixel_ratio() -> f64 {
    web_sys::window()
        .map(|window| window.device_pixel_ratio())
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(1.0)
}

/// A tint as linear RGB with `alpha`.
fn color(tint: Option<Tint>, alpha: f32) -> Vec4 {
    let [r, g, b] = tint.map_or(UNTINTED, Tint::rgb);
    let linear = Color::srgb_u8(r, g, b).to_linear();
    Vec4::new(linear.red, linear.green, linear.blue, alpha)
}

fn ground_mesh(mesh: GroundMesh) -> Mesh {
    let [p0, p1, p2] = mesh.planes;
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, mesh.positions)
    .with_inserted_attribute(ATTRIBUTE_UP, mesh.ups)
    .with_inserted_attribute(ATTRIBUTE_OUT, mesh.outs)
    .with_inserted_attribute(ATTRIBUTE_PLANE0, p0)
    .with_inserted_attribute(ATTRIBUTE_PLANE1, p1)
    .with_inserted_attribute(ATTRIBUTE_PLANE2, p2)
    .with_inserted_indices(Indices::U32(mesh.indices))
}

fn line_mesh(mesh: LineMesh) -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, mesh.positions)
    .with_inserted_attribute(ATTRIBUTE_OTHER, mesh.others)
    .with_inserted_attribute(ATTRIBUTE_CORNER, mesh.corners)
    .with_inserted_indices(Indices::U32(mesh.indices))
}

fn fill_mesh(mesh: FillMesh) -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, mesh.positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, mesh.normals)
    .with_inserted_indices(Indices::U32(mesh.indices))
}

/// The assets a shape's meshes are made with.
#[derive(bevy::ecs::system::SystemParam)]
pub struct ShapeAssets<'w> {
    meshes: ResMut<'w, Assets<Mesh>>,
    ground: ResMut<'w, Assets<GroundMaterial>>,
    lines: ResMut<'w, Assets<LineMaterial>>,
    fills: ResMut<'w, Assets<StandardMaterial>>,
    surface: Res<'w, SurfaceDepth>,
}

/// Spawn a shape's root at its anchor with its meshes beneath it, in `tint`; its point, or
/// why it cannot be drawn.
pub fn spawn(
    commands: &mut Commands,
    assets: &mut ShapeAssets,
    shape: &Shape,
    tint: Option<Tint>,
) -> Result<(Entity, shape_mesh::ShapePoint), shape_mesh::ShapeError> {
    let (meshes, point) = shape_mesh::build(shape)?;
    let width_px = (LINE_CSS_PX * device_pixel_ratio()) as f32;
    let root = commands
        .spawn((
            Transform::IDENTITY,
            Visibility::default(),
            Anchored(meshes.anchor),
        ))
        .id();
    let mut children = Vec::new();
    if !meshes.fill.indices.is_empty() {
        let material = assets.fills.add(StandardMaterial {
            base_color: Color::LinearRgba(LinearRgba::from_vec4(color(tint, FILL_ALPHA))),
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            double_sided: true,
            cull_mode: None,
            fog_enabled: false,
            ..default()
        });
        children.push(
            commands
                .spawn((
                    Mesh3d(assets.meshes.add(fill_mesh(meshes.fill))),
                    MeshMaterial3d(material),
                ))
                .id(),
        );
    }
    if !meshes.lines.indices.is_empty() {
        let material = assets.lines.add(LineMaterial {
            line: LineUniform {
                color: color(tint, 1.0),
                width_px,
            },
        });
        children.push(
            commands
                .spawn((
                    Mesh3d(assets.meshes.add(line_mesh(meshes.lines))),
                    MeshMaterial3d(material),
                ))
                .id(),
        );
    }
    for (mesh, alpha, width_px) in [
        (meshes.ground_fill, FILL_ALPHA, 0.0),
        (meshes.ground_lines, 1.0, width_px),
    ] {
        if mesh.indices.is_empty() {
            continue;
        }
        let material = assets.ground.add(GroundMaterial {
            ground: GroundUniform {
                color: color(tint, alpha),
                width_px,
                low_m: LOWEST_M,
                high_m: HIGHEST_M,
            },
            surface: assets.surface.depth.clone(),
        });
        children.push(
            commands
                .spawn((
                    Mesh3d(assets.meshes.add(ground_mesh(mesh))),
                    MeshMaterial3d(material),
                    // A column's foot is on the ellipsoid and its top where the tiles reach.
                    NoFrustumCulling,
                    Reach(meshes.footprint, meshes.sag_m as f32),
                ))
                .id(),
        );
    }
    commands.entity(root).add_children(&children);
    Ok((root, point))
}

/// Where a ground shape lies, which the tiles that stretch its columns must reach.
#[derive(Component)]
pub struct Reach(shape_mesh::Footprint, f32);

/// Every shape at its anchor against this frame's origin. Runs after the camera is placed.
pub fn place(frame: Res<WorldFrame>, mut shapes: Query<(&Anchored, &mut Transform)>) {
    let rotation = DQuat::from_mat4(&frame.world_from_ecef)
        .as_quat()
        .normalize();
    for (anchor, mut transform) in &mut shapes {
        transform.translation = frame.world_from_ecef.transform_point3(anchor.0).as_vec3();
        transform.rotation = rotation;
    }
}

/// Every ground shape's columns stretched from the lowest to the highest corner of the
/// tiles drawn this frame that reach the shape, a margin beyond: each tile's surface lies
/// within its bounding box, so every pixel of tile a column could paint lies within its
/// height. Tiles elsewhere, such as the coarse ones at the horizon whose boxes stand
/// kilometres above the ground, do not stretch it.
#[allow(clippy::type_complexity)]
fn stretch(
    frame: Res<WorldFrame>,
    tiles: Query<(&Aabb, &GlobalTransform, &ViewVisibility), With<bevy_3d_tiles::TilePickMesh>>,
    shapes: Query<(&MeshMaterial3d<GroundMaterial>, &Reach)>,
    mut materials: ResMut<Assets<GroundMaterial>>,
) {
    if shapes.is_empty() {
        return;
    }
    let ecef_from_world = frame.world_from_ecef.inverse();
    // Each tile drawn: its centre's direction, its bounding sphere's angle, and its lowest
    // and highest corner.
    let drawn: Vec<(DVec3, f64, f64, f64)> = tiles
        .iter()
        .filter(|(_, _, visible)| visible.get())
        .map(|(aabb, transform, _)| {
            let affine = transform.affine();
            let (centre, half) = (Vec3::from(aabb.center), Vec3::from(aabb.half_extents));
            let (mut low, mut high) = (f64::MAX, f64::MIN);
            for k in 0..8 {
                let corner = centre
                    + half
                        * Vec3::new(
                            if k & 1 == 0 { -1.0 } else { 1.0 },
                            if k & 2 == 0 { -1.0 } else { 1.0 },
                            if k & 4 == 0 { -1.0 } else { 1.0 },
                        );
                let ecef =
                    ecef_from_world.transform_point3(affine.transform_point3(corner).as_dvec3());
                let length = ecef.length();
                let height = length - shape_mesh::radial(ecef / length, 0.0).length();
                low = low.min(height);
                high = high.max(height);
            }
            let middle =
                ecef_from_world.transform_point3(affine.transform_point3(centre).as_dvec3());
            let radius = affine.transform_vector3(half).length() as f64 / middle.length();
            (middle.normalize(), radius, low, high)
        })
        .collect();
    for (material, reach) in &shapes {
        let range = drawn
            .iter()
            .filter(|(dir, radius, _, _)| reach.0.meets(*dir, *radius))
            .fold(None, |range: Option<(f64, f64)>, &(_, _, low, high)| {
                Some(range.map_or((low, high), |(l, h)| (l.min(low), h.max(high))))
            });
        // The tiles' range, a margin beyond, and up by as much as the shape's chords sag.
        let (low, high) = range.map_or((LOWEST_M, HIGHEST_M), |(low, high)| {
            (
                (low as f32 - MARGIN_M).max(LOWEST_M),
                (high as f32 + MARGIN_M + reach.1).min(HIGHEST_M + reach.1),
            )
        });
        if materials
            .get(&material.0)
            .is_some_and(|m| m.ground.low_m != low || m.ground.high_m != high)
            && let Some(mut m) = materials.get_mut(&material.0)
        {
            m.ground.low_m = low;
            m.ground.high_m = high;
        }
    }
}
