//! The surface view: a second camera that sees the tiles alone, placed with the globe's
//! camera every frame, whose depth Earth copies into a texture the window's size after its
//! main pass. Ground shapes read the surface there, so nothing but the tiles is ever painted:
//! not a model, and not a host's mesh, whatever its material. The tiles are in the surface
//! view's render layer as well as the globe's; everything else is in the globe's alone. The
//! surface view draws the tiles a second time, and its colour is never shown. It draws only
//! in frames with a ground shape in the scene, the only reader of its depth.
use bevy::{
    camera::{RenderTarget, primitives::Frustum, visibility::RenderLayers},
    core_pipeline::{
        Core3dSystems,
        schedule::Core3d,
        tonemapping::{DebandDither, Tonemapping},
    },
    image::ImageSampler,
    prelude::*,
    render::{
        RenderApp,
        extract_component::{ExtractComponent, ExtractComponentPlugin},
        extract_resource::{ExtractResource, ExtractResourcePlugin},
        render_asset::RenderAssets,
        render_resource::{
            Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
        },
        renderer::{RenderContext, ViewQuery},
        texture::GpuImage,
        view::{Msaa, ViewDepthStencilTexture},
    },
    window::PrimaryWindow,
};
use bevy_3d_tiles::TilePickMesh;

use crate::{globe::EarthCamera, shapes::GroundMaterial};

/// The render layer of the tiles' second drawing.
const SURFACE_LAYER: usize = 7;

/// The texture ground shapes read the surface from, and the surface view's colour target.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SurfaceDepth {
    pub depth: Handle<Image>,
    target: Handle<Image>,
}

/// The surface view's camera.
#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct SurfaceView;

pub struct SurfacePlugin;

impl Plugin for SurfacePlugin {
    fn build(&self, app: &mut App) {
        let (depth, target) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            (images.add(depth_image(1, 1)), images.add(target_image()))
        };
        app.insert_resource(SurfaceDepth { depth, target })
            .add_plugins((
                ExtractComponentPlugin::<SurfaceView>::default(),
                ExtractResourcePlugin::<SurfaceDepth>::default(),
            ))
            .add_systems(Startup, spawn)
            .add_observer(tile_in_layer);
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            // After the surface view's main pass has drawn the tiles' depth.
            render_app.add_systems(
                Core3d,
                copy_depth
                    .after(Core3dSystems::MainPass)
                    .before(Core3dSystems::PostProcess),
            );
        }
    }
}

/// The surface view's colour, which nothing reads: on the GPU alone.
fn target_image() -> Image {
    let mut image = Image::new_target_texture(1, 1, TextureFormat::Rgba8UnormSrgb, None);
    image.data = None;
    image.copy_on_resize = false;
    image
}

/// A depth texture ground shapes sample and the copy writes, `width` by `height`.
fn depth_image(width: u32, height: u32) -> Image {
    Image {
        texture_descriptor: TextureDescriptor {
            label: Some("earth_surface_depth"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Depth32Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        },
        sampler: ImageSampler::Default,
        data: None,
        ..default()
    }
}

fn spawn(mut commands: Commands, surface: Res<SurfaceDepth>) {
    commands.spawn((
        Camera3d {
            // The copy reads the depth this camera's main pass writes.
            depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC)
                .into(),
            ..default()
        },
        Camera {
            // Before the globe's camera, whose ground shapes read what it leaves.
            order: -1,
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            ..default()
        },
        RenderTarget::Image(surface.target.clone().into()),
        Projection::Perspective(PerspectiveProjection::default()),
        Tonemapping::None,
        DebandDither::Disabled,
        Msaa::Off,
        RenderLayers::layer(SURFACE_LAYER),
        Transform::IDENTITY,
        SurfaceView,
    ));
}

/// Every tile is drawn by both cameras, from the frame it arrives in.
fn tile_in_layer(tile: On<Add<TilePickMesh>>, mut commands: Commands) {
    commands
        .entity(tile.entity)
        .try_insert(RenderLayers::from_layers(&[0, SURFACE_LAYER]));
}

/// The surface view placed as the globe's camera was this frame, drawing only while a ground
/// shape reads it, and its textures the window's size. Runs after the globe's camera is placed.
#[allow(clippy::type_complexity)]
pub(crate) fn follow(
    globe: Single<
        (&Transform, &GlobalTransform, &Frustum, &Projection),
        (With<EarthCamera>, Without<SurfaceView>),
    >,
    surface_view: Single<
        (
            &mut Camera,
            &mut Transform,
            &mut GlobalTransform,
            &mut Frustum,
            &mut Projection,
        ),
        With<SurfaceView>,
    >,
    shapes: Query<(), With<MeshMaterial3d<GroundMaterial>>>,
    window: Single<&Window, With<PrimaryWindow>>,
    surface: Res<SurfaceDepth>,
    mut images: ResMut<Assets<Image>>,
    mut grounds: ResMut<Assets<GroundMaterial>>,
) {
    let (transform, global, frustum, projection) = globe.into_inner();
    let (mut camera, mut own_transform, mut own_global, mut own_frustum, mut own_projection) =
        surface_view.into_inner();
    let drawn = !shapes.is_empty();
    if camera.is_active != drawn {
        camera.is_active = drawn;
    }
    *own_transform = *transform;
    *own_global = *global;
    *own_frustum = *frustum;
    *own_projection = projection.clone();
    let size = Extent3d {
        width: window.physical_width().max(1),
        height: window.physical_height().max(1),
        depth_or_array_layers: 1,
    };
    let Some(depth) = images.get(&surface.depth) else {
        return;
    };
    if depth.texture_descriptor.size == size {
        return;
    }
    if let Some(mut depth) = images.get_mut(&surface.depth) {
        *depth = depth_image(size.width, size.height);
    }
    if let Some(mut target) = images.get_mut(&surface.target) {
        target.resize(size);
    }
    // A material's bind group holds the texture it was made with: make them again.
    let ids: Vec<_> = grounds.ids().collect();
    for id in ids {
        let _ = grounds.get_mut(id);
    }
}

/// The surface view's depth, copied for ground shapes to read. A frame in which the window
/// was resized has the old size on one side, and copies nothing.
fn copy_depth(
    view: ViewQuery<&ViewDepthStencilTexture, With<SurfaceView>>,
    surface: Option<Res<SurfaceDepth>>,
    images: Res<RenderAssets<GpuImage>>,
    mut ctx: RenderContext,
) {
    let depth = view.into_inner();
    let Some(target) = surface.and_then(|surface| images.get(&surface.depth)) else {
        return;
    };
    let source = depth.texture();
    if source.size() != target.texture.size() {
        return;
    }
    ctx.command_encoder().copy_texture_to_texture(
        source.as_image_copy(),
        target.texture.as_image_copy(),
        source.size(),
    );
}
