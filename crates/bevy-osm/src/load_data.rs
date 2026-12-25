use crate::{
    assets::mvt::MVTAsset,
    building::{build_building_mesh, build_facade_mesh, build_roof_mesh, polygon_building},
    cache::{
        MAX_VECTOR_TILE_ZOOM, load_elevation_for_chunk, load_raster_tile_for_chunk,
        load_vector_tile_for_chunk,
    },
    chunk::Chunk,
    config::OSMConfig,
    elevation::{
        TILE_VERTEX_COUNT, get_elevation_local, get_elevation_local_for_chunk,
        spawn_elevation_meshes,
    },
    lighting::{LightMeshes, redundant_airport_polygon},
    material::{MapMaterialHandle, MapMeshHandle},
    mesh::{BuildInstruction, Shape, spawn_stroke_mesh},
    theme::get_way_build_instruction_openfreemap_for_chunk,
};
use bevy::{
    camera::primitives::MeshAabb,
    ecs::{system::SystemState, world::CommandQueue},
    mesh::VertexAttributeValues,
    prelude::*,
    tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future},
};
use bevy_terrain::quadtree::{ChunkLoaded, QuadTreeNodeComponent};
use lyon::math::Point;

#[derive(Component)]
pub struct ComputeTransform(pub Task<CommandQueue>);

#[derive(Component)]
pub struct ComputeVectorTile(pub Task<CommandQueue>);

#[derive(Resource, Default)]
pub struct FlatElevation;

#[derive(Component)]
pub struct OSMStroke;

#[derive(Component)]
pub struct OSMBuilding;

#[derive(Component)]
pub struct OSMLight;

#[derive(Component)]
pub struct OSMBuildingLight;

#[derive(Debug, PartialEq, Eq)]
enum BuildingSurface {
    Default,
    Facade,
}

fn merge_building_meshes(buildings: Vec<Mesh>, facades: Vec<Mesh>) -> Vec<(Mesh, BuildingSurface)> {
    let mut merged = Vec::new();
    for (meshes, surface) in [
        (buildings, BuildingSurface::Default),
        (facades, BuildingSurface::Facade),
    ] {
        let mut meshes = meshes.into_iter();
        if let Some(mut first) = meshes.next() {
            for other in meshes {
                first
                    .merge(&other)
                    .expect("could not merge building meshes");
            }
            merged.push((first, surface));
        }
    }
    merged
}

pub fn insert_chunks_from_quadtree(
    mut commands: Commands,
    nodes_to_load: Query<(Entity, &QuadTreeNodeComponent), Without<Chunk>>,
    asset_server: Res<AssetServer>,
    config: Res<OSMConfig>,
    flat_elevation: Option<Res<FlatElevation>>,
) {
    nodes_to_load.iter().for_each(|(entity, node)| {
        let zxy = (node.lod + 9, node.x, node.y);
        let (z, x, y) = zxy;

        commands.entity(entity).insert(Chunk {
            z: z as i8,
            x,
            y,
            elevation: if flat_elevation.is_some() {
                asset_server.load("osm/empty-tile.webp")
            } else {
                load_elevation_for_chunk(zxy, &asset_server)
            },
            raster: load_raster_tile_for_chunk(zxy, &config, &asset_server),
            vector: load_vector_tile_for_chunk(zxy, &asset_server),
        });
    });
}

#[expect(clippy::too_many_arguments)]
pub fn load_unloaded_chunks(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    map_materials: Res<MapMaterialHandle>,
    map_meshes: Res<MapMeshHandle>,
    mut chunks_to_load: Query<(Entity, &Chunk), Without<ChunkLoaded>>,
    asset_server: Res<AssetServer>,
    images: Res<Assets<Image>>,
    mvt_assets: Res<Assets<MVTAsset>>,
    config: Res<OSMConfig>,
) {
    chunks_to_load.iter_mut().for_each(|(entity, chunk)| {
        if asset_server.is_loaded(chunk.elevation.id())
            && asset_server.is_loaded(chunk.raster.id())
            && asset_server.is_loaded(chunk.vector.id())
        {
            load_chunk(
                &mut commands,
                &mut meshes,
                &mut materials,
                &map_materials,
                &map_meshes,
                &images,
                &mvt_assets,
                &config,
                entity,
                chunk.clone(),
            );
        }
    });
}
pub fn get_elevation(translation: Vec3, heightmap: &Image) -> Option<f32> {
    if !Rect::from_center_size(Vec2::ZERO, Vec2::ONE).contains(translation.xz()) {
        return None;
    }
    let local_coords =
        ((Vec2::new(0.5, 0.5) + translation.xz()) * TILE_VERTEX_COUNT as f32).as_ivec2();
    Some(get_elevation_local(heightmap, local_coords))
}

pub fn get_elevation_for_chunk(translation: Vec3, heightmap: &Image, chunk: &Chunk) -> Option<f32> {
    if !Rect::from_center_size(Vec2::ZERO, Vec2::ONE).contains(translation.xz()) {
        return None;
    }
    let local_coords =
        ((Vec2::new(0.5, 0.5) + translation.xz()) * TILE_VERTEX_COUNT as f32).as_ivec2();
    Some(get_elevation_local_for_chunk(
        heightmap,
        local_coords,
        chunk,
    ))
}

fn overzoom_polygon(polygon: &mut [Point], chunk: &Chunk) -> bool {
    let overzoom = (chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
    if overzoom == 0 {
        return true;
    }

    let factor = 1 << overzoom;
    let x = chunk.x.rem_euclid(factor);
    let y = chunk.y.rem_euclid(factor);
    let Some(anchor) = polygon.first() else {
        return false;
    };
    let local = |value: f32, index: i32| (value + 0.5) * factor as f32 - index as f32;
    // Assign an entire feature to one child, even when it crosses a child edge.
    if !(0.0..1.0).contains(&local(anchor.x, x)) || !(0.0..1.0).contains(&local(anchor.y, y)) {
        return false;
    }
    remap_to_chunk(polygon, chunk);
    true
}

fn remap_to_chunk(polygon: &mut [Point], chunk: &Chunk) {
    let overzoom = (chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
    let factor = 1 << overzoom;
    let x = chunk.x.rem_euclid(factor);
    let y = chunk.y.rem_euclid(factor);
    for point in polygon {
        point.x = (point.x + 0.5) * factor as f32 - x as f32 - 0.5;
        point.y = (point.y + 0.5) * factor as f32 - y as f32 - 0.5;
    }
}

#[expect(clippy::too_many_arguments)]
pub fn load_chunk(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    map_materials: &Res<MapMaterialHandle>,
    _map_meshes: &Res<MapMeshHandle>,
    images: &Res<Assets<Image>>,
    mvt_assets: &Res<Assets<MVTAsset>>,
    config: &Res<OSMConfig>,
    chunk_entity: Entity,
    chunk: Chunk,
) {
    let elevation = chunk.elevation.id();
    let heightmap = images
        .get(elevation)
        .expect("Image should have loaded by now")
        .clone();

    let vector = chunk.vector.id();
    let mvt = mvt_assets
        .get(vector)
        .expect("MVT should have loaded by now")
        .instructions
        .clone();

    let thread_pool = AsyncComputeTaskPool::get();
    let building_material = map_materials.unknown_building.clone();
    let facade_material = map_materials.textured_building.clone();
    let light_materials = map_materials.lights.clone();
    let window_material = map_materials.windows.clone();
    let strokes_visible = config.strokes_visible;
    let buildings_visible = config.buildings_visible;
    let lights_visible = config.lights_visible;
    let textured_buildings = config.textured_buildings;
    let vector_entity = commands.spawn_empty().id();
    let vector_chunk = chunk.clone();

    let vector_task = thread_pool.spawn(async move {
        let mut computed_strokes: Vec<Mesh> = Vec::new();
        let mut computed_buildings: Vec<Mesh> = Vec::new();
        let mut computed_facades: Vec<Mesh> = Vec::new();
        let mut lights = LightMeshes::default();

        for (tags, layer, source_polygon) in &mvt {
            let mut light_polygon = source_polygon.clone();
            remap_to_chunk(&mut light_polygon, &vector_chunk);
            let overzoom = (vector_chunk.z as u8).saturating_sub(MAX_VECTOR_TILE_ZOOM);
            let source_size = vector_chunk.get_size_in_meters() * (1 << overzoom) as f32;
            if !redundant_airport_polygon(tags, layer, source_polygon, &mvt, source_size) {
                lights.path(tags, layer, &light_polygon, &vector_chunk, &heightmap);
            }
            if *layer == crate::schema::layer::OMTLayer::Aeroway
                && tags
                    .iter()
                    .any(|tag| tag.key == "class" && tag.val == "apron")
            {
                lights.apron(tags, &light_polygon, &vector_chunk, &heightmap);
            }
            let mut polygon = source_polygon.clone();
            if !overzoom_polygon(&mut polygon, &vector_chunk) {
                continue;
            }
            for a in get_way_build_instruction_openfreemap_for_chunk(
                tags.clone(),
                layer.clone(),
                polygon,
                &heightmap,
                &vector_chunk,
            ) {
                match a {
                    BuildInstruction::Light(_) => {}
                    BuildInstruction::Stroke(stroke) if stroke.polygon.len() >= 2 => {
                        let mut mesh = spawn_stroke_mesh(stroke.polygon.clone(), stroke);
                        if let Some(VertexAttributeValues::Float32x3(positions)) =
                            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
                        {
                            for position in positions {
                                position[1] = get_elevation_for_chunk(
                                    Vec3::new(position[0], 0.0, position[2]),
                                    &heightmap,
                                    &vector_chunk,
                                )
                                .unwrap_or(0.0)
                                    + 1.0;
                            }
                        }
                        computed_strokes.push(mesh);
                    }
                    BuildInstruction::Building(building) => {
                        let building_polygon =
                            polygon_building(&building, building.polygon.clone());
                        let base = get_elevation_for_chunk(
                            building_polygon.get_translation(),
                            &heightmap,
                            &vector_chunk,
                        )
                        .unwrap_or(0.0)
                            + building.offset_above_ground_level;
                        lights.building(&building.polygon, building.height, base, &vector_chunk);
                        let mesh = if textured_buildings {
                            computed_facades.push(
                                build_facade_mesh(
                                    &building_polygon,
                                    vector_chunk.get_size_in_meters(),
                                )
                                .translated_by(Vec3::Y * base),
                            );
                            build_roof_mesh(&building_polygon)
                        } else {
                            build_building_mesh(&building_polygon)
                        };
                        computed_buildings.push(mesh.translated_by(Vec3::Y * base));
                    }
                    _ => {}
                }
            }
        }
        let (lights, windows, floods) = lights.into_meshes();

        let merged_buildings = merge_building_meshes(computed_buildings, computed_facades);

        let mut command_queue = CommandQueue::default();
        command_queue.push(move |world: &mut World| {
            // If the chunk was despawned while the async task was running, discard
            // the results and clean up the task entity to avoid a panic.
            if world.get_entity(chunk_entity).is_err() {
                if let Ok(ve) = world.get_entity_mut(vector_entity) {
                    ve.despawn();
                }
                return;
            }

            let mut meshes = SystemState::<ResMut<Assets<Mesh>>>::new(world)
                .get_mut(world)
                .unwrap();

            let stroke_handles: Vec<Handle<Mesh>> = computed_strokes
                .into_iter()
                .map(|m| meshes.add(m))
                .collect();

            let building_handles: Vec<_> = merged_buildings
                .into_iter()
                .filter_map(|(mesh, surface)| {
                    // Attach bounds before the renderer extracts the mesh.
                    let Some(bounds) = mesh.compute_aabb() else {
                        warn!("Ignoring OSM building mesh without bounds");
                        return None;
                    };
                    let material = if surface == BuildingSurface::Facade {
                        facade_material.clone()
                    } else {
                        building_material.clone()
                    };
                    Some((Mesh3d(meshes.add(mesh)), bounds, material))
                })
                .collect();

            for handle in stroke_handles {
                let stroke = world
                    .spawn((
                        Mesh3d(handle),
                        MeshMaterial3d(building_material.clone()),
                        if strokes_visible {
                            Visibility::Visible
                        } else {
                            Visibility::Hidden
                        },
                        Shape,
                        OSMStroke,
                    ))
                    .id();
                world.entity_mut(chunk_entity).add_child(stroke);
            }

            for (mesh3d, bounds, material) in building_handles {
                let bm = world
                    .spawn((
                        mesh3d,
                        bounds,
                        MeshMaterial3d(material),
                        Transform::IDENTITY,
                        if buildings_visible {
                            Visibility::Visible
                        } else {
                            Visibility::Hidden
                        },
                        OSMBuilding,
                    ))
                    .id();
                world.entity_mut(chunk_entity).add_child(bm);
            }

            for (color, mesh) in lights {
                let Some(VertexAttributeValues::Float32x3(vertices)) =
                    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    warn!("Ignoring OSM light mesh without positions");
                    continue;
                };
                let disc_vertices = crate::lighting::LightDiscVertices(vertices.clone());
                let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
                let l = world
                    .spawn((
                        Mesh3d(handle),
                        MeshMaterial3d(light_materials[&color].clone()),
                        disc_vertices,
                        bevy::camera::visibility::NoFrustumCulling,
                        if lights_visible {
                            Visibility::Visible
                        } else {
                            Visibility::Hidden
                        },
                        OSMLight,
                    ))
                    .id();

                world.entity_mut(chunk_entity).add_child(l);
            }
            for position in floods {
                let flood = world
                    .spawn((
                        PointLight {
                            color: Color::srgb(1.0, 0.91, 0.75),
                            intensity: 6_000_000.0,
                            range: 160.0,
                            shadow_maps_enabled: false,
                            ..default()
                        },
                        Transform::from_translation(position),
                        if lights_visible {
                            Visibility::Visible
                        } else {
                            Visibility::Hidden
                        },
                        OSMLight,
                    ))
                    .id();
                world.entity_mut(chunk_entity).add_child(flood);
            }
            if let Some(mesh) = windows {
                let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
                let window = world
                    .spawn((
                        Mesh3d(handle),
                        MeshMaterial3d(window_material),
                        if lights_visible && buildings_visible {
                            Visibility::Visible
                        } else {
                            Visibility::Hidden
                        },
                        OSMBuildingLight,
                    ))
                    .id();
                world.entity_mut(chunk_entity).add_child(window);
            }
            world
                .entity_mut(vector_entity)
                .remove::<ComputeVectorTile>();
        });
        command_queue
    });

    commands
        .entity(vector_entity)
        .insert(ComputeVectorTile(vector_task));

    spawn_elevation_meshes(
        commands,
        meshes,
        materials,
        &images
            .get(elevation)
            .expect("Image should have loaded by now")
            .clone(),
        chunk_entity,
        chunk.clone(),
        config,
    );
}

pub fn handle_vector_tasks(
    mut commands: Commands,
    mut vector_tasks: Query<&mut ComputeVectorTile>,
) {
    for mut task in &mut vector_tasks {
        if let Some(mut commands_queue) = block_on(future::poll_once(&mut task.0)) {
            commands.append(&mut commands_queue);
        }

        #[cfg(test)]
        mod tests {
            use super::*;
            use lyon::math::point;

            #[test]
            fn overzoom_keeps_a_building_whole_in_its_owning_child() {
                let mut chunk = Chunk {
                    x: 3,
                    y: 2,
                    z: 15,
                    elevation: Handle::default(),
                    raster: Handle::default(),
                    vector: Handle::default(),
                };
                let mut polygon = [point(0.25, -0.25), point(-0.25, -0.25)];
                assert!(overzoom_polygon(&mut polygon, &chunk));
                assert_eq!(polygon, [point(0.0, 0.0), point(-1.0, 0.0)]);

                chunk.x -= 1;
                assert!(!overzoom_polygon(
                    &mut [point(0.25, -0.25), point(-0.25, -0.25)],
                    &chunk
                ));
            }
        }
    }
}

#[cfg(test)]
mod material_tests {
    use super::*;

    #[test]
    fn building_meshes_keep_their_surface_materials() {
        let mesh = || Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default());
        let with_facades = merge_building_meshes(vec![mesh()], vec![mesh()]);
        assert_eq!(with_facades[0].1, BuildingSurface::Default);
        assert_eq!(with_facades[1].1, BuildingSurface::Facade);
        let untextured = merge_building_meshes(vec![mesh()], vec![]);
        assert_eq!(untextured.len(), 1);
        assert_eq!(untextured[0].1, BuildingSurface::Default);
    }
}
