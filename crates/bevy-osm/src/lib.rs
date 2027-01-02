pub mod assets;
pub mod building;
pub mod cache;
pub mod chunk;
pub mod config;
pub mod elevation;
mod ground;
mod lighting;
pub mod load_data;
pub mod location;
pub mod material;
pub mod mesh;
pub mod osm_types;
pub mod performance;
pub mod schema;
pub mod tag;
mod texture;
pub mod theme;
pub mod traffic;
pub mod ui;
pub mod vector;
pub mod water;

use crate::{
    assets::mvt::{MVTAsset, MVTAssetLoader},
    cache::ensure_session_is_valid,
    chunk::{get_chunk_for_coord, get_root_chunk_for_location_at_zoom},
    config::OSMConfig,
    load_data::{
        OSMBuilding, OSMBuildingLight, OSMLight, OSMStroke, handle_vector_tasks,
        insert_chunks_from_quadtree, load_unloaded_chunks,
    },
    material::{MapMaterialHandle, MapMeshHandle},
    performance::{OSMPerformance, update_performance},
    ui::setup_osm_ui,
};
use bevy::{diagnostic::FrameTimeDiagnosticsPlugin, prelude::*};
use bevy_egui::EguiPrimaryContextPass;
use bevy_terrain::{
    WaterMaterialPlugin,
    mesh::build_mesh_cache,
    quadtree::{QuadTree, QuadTreeConfig},
    system::update_terrain_quadtree,
};

pub struct OSMPlugin;

/// Number of neighboring zoom-9 root tiles to load in each direction.
#[derive(Resource, Default)]
pub struct RootTileRadius(pub i32);

#[derive(Resource)]
pub struct RootTileZoom(pub u8);

impl Default for RootTileZoom {
    fn default() -> Self {
        Self(9)
    }
}

impl Plugin for OSMPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<WaterMaterialPlugin>() {
            app.add_plugins(WaterMaterialPlugin);
        }
        app.add_plugins(traffic::TrafficPlugin);
        app.init_resource::<MapMaterialHandle>()
            .init_resource::<water::MapWaterMaterial>()
            .init_resource::<MapMeshHandle>()
            .init_resource::<OSMConfig>()
            .init_resource::<RootTileZoom>()
            .init_resource::<OSMPerformance>()
            .init_asset::<MVTAsset>()
            .init_asset_loader::<MVTAssetLoader>()
            .add_plugins(FrameTimeDiagnosticsPlugin::default())
            .add_systems(EguiPrimaryContextPass, setup_osm_ui)
            .add_systems(Startup, (build_terrain_tile, build_mesh_cache))
            .add_systems(
                PostUpdate,
                lighting::update_light_disc_sizes.after(TransformSystems::Propagate),
            )
            .add_systems(
                Update,
                (
                    update_terrain_quadtree,
                    handle_vector_tasks.before(update_terrain_quadtree),
                    load_unloaded_chunks.before(update_terrain_quadtree),
                    texture::prepare_map_textures.before(load_unloaded_chunks),
                    insert_chunks_from_quadtree.before(update_terrain_quadtree),
                    update_osm_visibility,
                    update_facade_glow,
                    update_performance,
                ),
            );
    }
}

fn update_facade_glow(
    config: Res<OSMConfig>,
    map_materials: Res<MapMaterialHandle>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if config.is_changed() {
        for handle in &map_materials.glowing_facades {
            if let Some(mut material) = materials.get_mut(handle) {
                material.emissive = if config.lights_visible {
                    bevy::color::LinearRgba::rgb(0.7, 0.4, 0.15)
                } else {
                    bevy::color::LinearRgba::BLACK
                };
            }
        }
    }
}

#[allow(clippy::type_complexity)]
pub fn update_osm_visibility(
    config: Res<OSMConfig>,
    mut visibility_queries: ParamSet<(
        Query<&mut Visibility, With<OSMStroke>>,
        Query<&mut Visibility, With<OSMBuilding>>,
        Query<&mut Visibility, With<OSMLight>>,
        Query<&mut Visibility, With<OSMBuildingLight>>,
    )>,
) {
    if !config.is_changed() {
        return;
    }

    for mut visibility in visibility_queries.p0().iter_mut() {
        *visibility = if config.strokes_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    for mut visibility in visibility_queries.p1().iter_mut() {
        *visibility = if config.buildings_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    for mut visibility in visibility_queries.p2().iter_mut() {
        *visibility = if config.lights_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    for mut visibility in visibility_queries.p3().iter_mut() {
        *visibility = if config.lights_visible && config.buildings_visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }
}

pub fn build_terrain_tile(
    mut commands: Commands,
    osm_config: Res<OSMConfig>,
    radius: Option<Res<RootTileRadius>>,
    root_zoom: Res<RootTileZoom>,
) {
    let origin = osm_config.location.get_world_center();
    let root_chunk = get_chunk_for_coord(origin.x as f64, origin.y as f64, root_zoom.0 as i8);

    let config = QuadTreeConfig {
        k: 1.1,
        min_lod: 0,
        max_lod: 13,
        size: root_chunk.get_size_in_meters().x,
    };

    ensure_session_is_valid(&osm_config.raster_tile_source);

    let root = get_root_chunk_for_location_at_zoom(&osm_config.location, root_zoom.0 as i8);
    let radius = radius.map_or(0, |radius| radius.0);
    for dx in -radius..=radius {
        for dy in -radius..=radius {
            let mut chunk = root_chunk.clone();
            chunk.x += dx;
            chunk.y += dy;
            let area = chunk.get_area_in_meters(origin);
            commands.spawn((
                Transform::IDENTITY,
                QuadTree {
                    root: bevy_terrain::quadtree::QuadTreeNode::new(
                        area.center(),
                        area.size(),
                        root.x + dx,
                        root.y + dy,
                    ),
                },
                config.clone(),
                Visibility::Inherited,
            ));
        }
    }
}
